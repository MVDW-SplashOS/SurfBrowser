#!/usr/bin/env python3
"""Are there newer crates, and does Surf still pass its checks with them?

  crate_update.py [--channel compatible|breaking] [--report FILE]

compatible: `cargo update`, the versions Cargo.toml already allows (only
Cargo.lock changes). breaking: new major versions of the crates the
manifests name (their newest release on crates.io, as `cargo update
--breaking` did before nightly cargo dropped it): the manifests' version
requirements are raised, then `cargo update --workspace` locks them.
Crates pinned with `=` stay as they are: `cef` must match the engine
(engine-update.yml), `adblock` changes its filter matching between versions.
Then clippy and the tests, as ci.yml runs them. The updates are left in the
tree, to commit. Exit status: 0 up to date, 10 updates that pass the checks,
11 updates that fail them, 1 the check itself failed. The report's first line
is the issue's title, the rest its text.
"""
import argparse
import json
import os
import pathlib
import re
import subprocess
import sys
import tomllib
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
# cargo's lines about the lock file and Cargo.toml
CHANGE = re.compile(r"^\s*(Updating|Adding|Removing|Downgrading|Upgrading)\s+(\S+)\s+(.+?)\s*$")
CHECKS = [
    ("Clippy", ["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]),
    ("Tests", ["tests/headless.py", "cargo", "test", "--workspace"]),
]
TAIL = 80
INDEX = "https://index.crates.io/"
# a manifest line naming a dependency, and the sections they are in
DEPENDENCY = re.compile(r"^([A-Za-z0-9_-]+)\s*=\s*(.+?)\s*$")
SECTION = re.compile(r"^\[([^\]]+)\]")
# (no colours: the lines are read; the toolchain action sets them on)
ENV = dict(os.environ, CARGO_TERM_COLOR="never")


def run(cmd):
    print("$", " ".join(cmd), flush=True)
    p = subprocess.run(cmd, cwd=ROOT, env=ENV, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    print(p.stdout, flush=True)
    return p.returncode, p.stdout


def newest(name):
    """The newest release of a crate on crates.io (no pre-releases, not yanked)."""
    n = name.lower()
    path = {1: f"1/{n}", 2: f"2/{n}", 3: f"3/{n[0]}/{n}"}.get(len(n), f"{n[:2]}/{n[2:4]}/{n}")
    request = urllib.request.Request(INDEX + path, headers={"User-Agent": "surf-crate-update"})
    with urllib.request.urlopen(request, timeout=30) as r:
        releases = [json.loads(line) for line in r.read().decode().splitlines() if line.strip()]
    found = [version(r["vers"]) for r in releases if not r.get("yanked") and "-" not in r["vers"]]
    return max(found, default=None)


def version(text):
    return tuple(int(x) for x in text.split("+")[0].split("."))


def allows(requirement, v):
    """Whether a caret requirement ("0.9", "^1.2.3") allows version v."""
    want = version(requirement.lstrip("^"))
    # the leftmost non-zero part must stay; all zero: up to the last given
    first = next((i for i, x in enumerate(want) if x), len(want) - 1)
    return v[: first + 1] == want[: first + 1]


def new_majors():
    """The manifests' requirements a new major version is past:
    (manifest, line number, line with the new one, crate, old, new)."""
    raised = []
    for manifest in [ROOT / "Cargo.toml", *sorted(ROOT.glob("crates/*/Cargo.toml"))]:
        lines, section = manifest.read_text().splitlines(keepends=True), ""
        for i, line in enumerate(lines):
            if m := SECTION.match(line):
                section = m.group(1)
                continue
            m = DEPENDENCY.match(line)
            if not m or not section.endswith("dependencies"):
                continue
            key, value = m.groups()
            spec = tomllib.loads(f"x = {value}")["x"]
            spec = {"version": spec} if isinstance(spec, str) else spec
            requirement = spec.get("version")
            # (pinned with =, ranges, or not from crates.io: as they are)
            if not requirement or "path" in spec or "git" in spec or not re.fullmatch(r"\^?[0-9.]+", requirement):
                continue
            name = spec.get("package", key)
            latest = newest(name)
            if latest is None or allows(requirement, latest):
                continue
            new = ".".join(map(str, latest[: len(version(requirement.lstrip("^")))]))
            raised.append((manifest, i, line.replace(f'"{requirement}"', f'"{new}"', 1), name, requirement, new))
    return raised


def set_line(manifest, i, line):
    lines = manifest.read_text().splitlines(keepends=True)
    lines[i] = line
    manifest.write_text("".join(lines))


def raise_requirements():
    """Raises the requirements one by one, each kept if cargo can lock it:
    (raised, refused), as (what, crate, versions) and (crate, versions, why).
    Crates that share a native library (gtk4, libadwaita: GTK) only lock
    together: those are tried again as one."""
    raised, refused = [], []
    for manifest, i, line, name, old, new in new_majors():
        before = manifest.read_text().splitlines(keepends=True)[i]
        set_line(manifest, i, line)
        code, why = lock()
        if code == 0:
            raised.append(("Upgrading", name, f"{old} -> {new} (Cargo.toml)"))
        else:
            set_line(manifest, i, before)
            refused.append(((manifest, i, line, before), name, f"{old} -> {new}", why))
    linked = [r for r in refused if "native library" in r[3]]
    if len(linked) > 1:
        for (manifest, i, line, _), *_ in linked:
            set_line(manifest, i, line)
        if lock()[0] == 0:
            raised += [("Upgrading", name, f"{versions} (Cargo.toml, together)") for _, name, versions, _ in linked]
            refused = [r for r in refused if r not in linked]
        else:
            for (manifest, i, _, before), *_ in linked:
                set_line(manifest, i, before)
            lock()
    return raised, [r[1:] for r in refused]


def lock():
    """cargo update --workspace: its exit status, and why it failed."""
    code, out = run(["cargo", "update", "--workspace"])
    why = [l.strip() for l in out.splitlines() if l.startswith(("package ", "help:"))]
    return code, " ".join(why) or next((l.strip() for l in out.splitlines() if l.startswith("error")), "")


def update(channel):
    """The changes made: (what, crate, versions), and the new major versions
    cargo cannot lock: (crate, versions, why)."""
    if channel == "breaking":
        return raise_requirements()
    code, out = run(["cargo", "update"])
    if code != 0:
        raise SystemExit("cargo update failed")
    found = [m.groups() for m in map(CHANGE.match, out.splitlines()) if m]
    # ("Updating crates.io index", "Updating git repository `...`": where
    # they come from, not crates)
    return [c for c in found if c[2] != "index" and not c[2].startswith("repository ")], []


def report(channel, changes, refused, results):
    updated = {c for what, c, _ in changes if what != "Removing"}
    ok = all(code == 0 for _, code, _ in results)
    verdict = "checks pass" if ok else "checks fail"
    lines = [f"Crate updates: {len(updated)} crates, {verdict}, {channel}", ""]
    if channel == "breaking":
        lines += ["New major versions (Cargo.toml and Cargo.lock): the newest releases on crates.io.", ""]
    else:
        lines += ["Versions Cargo.toml already allows (Cargo.lock only), from `cargo update`.", ""]
    lines += ["| | Crate | Version |", "|---|---|---|"]
    lines += [f"| {what} | `{crate}` | {versions} |" for what, crate, versions in changes]
    if refused:
        lines += ["", "## Not taken", "", "Cargo cannot lock these new major versions as the manifests use them:", ""]
        lines += [f"- `{crate}` {versions}: {why}" for crate, versions, why in refused]
    lines += ["", "## Checks", ""]
    for name, code, out in results:
        lines.append(f"- {name}: {'passed' if code == 0 else f'**failed** (exit {code})'}")
    for name, code, out in results:
        if code != 0:
            tail = "\n".join(out.rstrip().splitlines()[-TAIL:])
            lines += ["", f"<details><summary>{name}, last {TAIL} lines</summary>", "", "```", tail, "```", "", "</details>"]
    return "\n".join(lines) + "\n", ok


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--channel", choices=["compatible", "breaking"], default="compatible")
    ap.add_argument("--report", type=pathlib.Path)
    args = ap.parse_args()
    changes, refused = update(args.channel)
    if not changes:
        print(f"Crates up to date ({args.channel}).")
        return 0
    results = []
    for name, cmd in CHECKS:
        code, out = run(cmd)
        results.append((name, code, out))
    text, ok = report(args.channel, changes, refused, results)
    if args.report:
        args.report.write_text(text)
    print(text)
    return 10 if ok else 11


if __name__ == "__main__":
    # (SystemExit with a message: printed, exit status 1)
    sys.exit(main())
