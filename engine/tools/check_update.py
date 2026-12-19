#!/usr/bin/env python3
"""Is there a newer CEF, and do our patches still fit it?

  check_update.py [--channel stable|beta] [--report FILE] [--work DIR]

Compares versions.toml with Spotify's CEF builds. For a newer one it fetches
the Chromium and CEF files patches/splash touches (a few dozen, not the
~100 GB checkout), applies CEF's own patches to them and then ours, as
build-cef.sh does, and reports every patch that fails or only fits with
fuzz. Exit status: 0 up to date, 10 an update our patches fit, 11 an update
they do not fit, 1 the check itself failed.
"""
import argparse
import base64
import json
import pathlib
import re
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.error
import urllib.request

ENGINE = pathlib.Path(__file__).resolve().parent.parent
INDEX = "https://cef-builds.spotifycdn.com/index.json"
CHROMIUM = "https://chromium.googlesource.com/chromium/src/+/refs/tags/{version}/{path}?format=TEXT"


def fetch(url, tries=5):
    for attempt in range(tries):
        try:
            with urllib.request.urlopen(url, timeout=60) as r:
                return r.read()
        except urllib.error.HTTPError as e:
            if e.code == 404:
                return None
            if attempt == tries - 1:
                raise
        except OSError:
            if attempt == tries - 1:
                raise
        time.sleep(2 ** (attempt + 1))


def numbers(version):
    return [int(n) for n in version.split(".")]


def sections(text):
    """A patch's parts, one per file: (path, text)."""
    parts = re.split(r"^(?=diff --git |--- (?!.*\n--- ))", text, flags=re.M)
    out = []
    for part in parts:
        new = re.search(r"^\+\+\+ (\S+)", part, flags=re.M)
        old = re.search(r"^--- (\S+)", part, flags=re.M)
        if not new or not old:
            continue
        path = new[1] if new[1] != "/dev/null" else old[1]
        out.append((re.sub(r"^[ab]/", "", path), old[1] == "/dev/null", part))
    return out


def apply(root, path, text):
    """Applies one file's part; "ok", "offset or fuzz: ..." or "FAILED: ..."."""
    strip = "1" if re.search(r"^\+\+\+ b/", text, flags=re.M) else "0"
    r = subprocess.run(["patch", f"-p{strip}", "-N", "-f", "--no-backup-if-mismatch", "-r", "-"],
                       cwd=root, input=text, text=True, capture_output=True)
    if r.returncode:
        failed = [l.strip() for l in r.stdout.splitlines() if "FAILED" in l or "can't find" in l]
        return "FAILED: " + ("; ".join(failed) or r.stdout.strip()[-200:])
    return "fuzz" if "with fuzz" in r.stdout else "ok"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--channel", default="stable", choices=["stable", "beta"])
    ap.add_argument("--report")
    ap.add_argument("--work")
    args = ap.parse_args()

    pins = tomllib.loads((ENGINE / "versions.toml").read_text())
    have, have_chromium = pins["cef"]["version"], pins["chromium"]["version"]
    builds = json.loads(fetch(INDEX))["linux64"]["versions"]
    builds = [b for b in builds if b["channel"] == args.channel]
    newest = max(builds, key=lambda b: numbers(b["chromium_version"]))
    cef, commit = re.match(r"([\d.]+)\+g([0-9a-f]+)", newest["cef_version"]).groups()
    chromium = newest["chromium_version"]
    if (numbers(chromium), numbers(cef)) <= (numbers(have_chromium), numbers(have)):
        print(f"up to date: CEF {have} (Chromium {have_chromium}) is the newest {args.channel}")
        return 0

    work = pathlib.Path(args.work or tempfile.mkdtemp(prefix="cef-update-"))
    src, cefdir = work / "src", work / "cef"
    if not cefdir.exists():
        git = lambda *a: subprocess.run(["git", "-C", str(cefdir), *a], check=True, capture_output=True)
        cefdir.mkdir(parents=True)
        git("init", "-q")
        branch = chromium.split(".")[2]
        git("fetch", "-q", "--depth", "40", "https://github.com/chromiumembedded/cef.git", branch)
        git("checkout", "-q", commit)

    ours = {p: sections(p.read_text()) for p in sorted((ENGINE / "patches/splash").glob("*.patch"))}
    touched = {f for p, parts in ours.items() if p.name.endswith("-chromium.patch") for f, new, _ in parts if not new}
    results = []
    for f in sorted(touched):
        data = fetch(CHROMIUM.format(version=chromium, path=f))
        if data is None:
            results.append(("Chromium", f, "FAILED: the file is gone"))
            continue
        (src / f).parent.mkdir(parents=True, exist_ok=True)
        (src / f).write_bytes(base64.b64decode(data))
    for p in sorted((cefdir / "patch/patches").glob("*.patch")):
        for f, _, text in sections(p.read_text(errors="replace")):
            if f in touched and (src / f).exists():
                result = apply(src, f, text)
                if result.startswith("FAILED"):
                    raise SystemExit(f"CEF's own {p.name} does not apply to {f}: {result}")
    for p, parts in ours.items():
        root = cefdir if p.name.endswith("-cef.patch") else src
        for f, new, text in parts:
            if new or (root / f).exists():
                results.append((p.name, f, apply(root, f, text)))
            elif f not in touched:
                results.append((p.name, f, "FAILED: the file is gone"))

    bad = [r for r in results if r[2].startswith("FAILED")]
    fuzzy = [r for r in results if r[2] == "fuzz"]
    lines = [
        f"CEF **{cef}** (Chromium {chromium}, {args.channel}) is out; Surf ships {have} (Chromium {have_chromium}).",
        "",
        "Chromium updates carry security fixes: build it soon." if args.channel == "stable"
        else "A beta: nothing to ship yet, but the patches can be made ready for it.",
        "",
        f"Our patches: {len(results) - len(bad) - len(fuzzy)} of {len(results)} files fit, "
        f"{len(fuzzy)} with fuzz (look at them), **{len(bad)} do not fit**.",
        "",
        *[f"- `{f}` ({p}): {r}" for p, f, r in bad + fuzzy],
        "",
        "This checks that the patches apply, not that they compile. Next: set the versions in "
        f"`engine/versions.toml` (branch {chromium.split('.')[2]}), the `cef` crate and `.cargo/config.toml`, run "
        f"`CEF_COMMIT={commit} engine/build-cef.sh <work dir>`, and publish it as `cef-{cef}`.",
    ]
    report = "\n".join(lines) + "\n"
    print(report)
    if args.report:
        title = f"Engine update: CEF {cef} (Chromium {chromium.split('.')[0]}, {args.channel})"
        pathlib.Path(args.report).write_text(title + "\n" + report)
    return 11 if bad else 10


if __name__ == "__main__":
    sys.exit(main())
