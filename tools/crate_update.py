#!/usr/bin/env python3
"""Are there newer crates, and does Surf still pass its checks with them?

  crate_update.py [--channel compatible|breaking] [--report FILE]

compatible: `cargo update`, the versions Cargo.toml already allows (only
Cargo.lock changes). breaking: `cargo update --breaking` (nightly cargo's
`-Z unstable-options`), new major versions too (Cargo.toml changes as well).
Crates pinned with `=` stay as they are: `cef` must match the engine
(engine-update.yml), `adblock` changes its filter matching between versions.
Then clippy and the tests, as ci.yml runs them. The updates are left in the
tree, to commit. Exit status: 0 up to date, 10 updates that pass the checks,
11 updates that fail them, 1 the check itself failed. The report's first line
is the issue's title, the rest its text.
"""
import argparse
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
# cargo's lines about the lock file and Cargo.toml
CHANGE = re.compile(r"^\s*(Updating|Adding|Removing|Downgrading|Upgrading)\s+(\S+)\s+(.+?)\s*$")
CHECKS = [
    ("Clippy", ["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]),
    ("Tests", ["cargo", "test", "--workspace"]),
]
TAIL = 80


def run(cmd):
    print("$", " ".join(cmd), flush=True)
    p = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    print(p.stdout, flush=True)
    return p.returncode, p.stdout


def update(channel):
    """The changes cargo made: (what, crate, versions)."""
    if channel == "breaking":
        cmd = ["cargo", "+nightly", "-Z", "unstable-options", "update", "--breaking"]
    else:
        cmd = ["cargo", "update"]
    code, out = run(cmd)
    if code != 0:
        raise SystemExit(f"{' '.join(cmd)} failed")
    found = [m.groups() for m in map(CHANGE.match, out.splitlines()) if m]
    # ("Updating crates.io index": the registry, not a crate)
    return [c for c in found if c[2] != "index"]


def report(channel, changes, results):
    updated = {c for what, c, _ in changes if what != "Removing"}
    ok = all(code == 0 for _, code, _ in results)
    verdict = "checks pass" if ok else "checks fail"
    lines = [f"Crate updates: {len(updated)} crates, {verdict}, {channel}", ""]
    if channel == "breaking":
        lines += ["New major versions (Cargo.toml and Cargo.lock), from `cargo update --breaking`.", ""]
    else:
        lines += ["Versions Cargo.toml already allows (Cargo.lock only), from `cargo update`.", ""]
    lines += ["| | Crate | Version |", "|---|---|---|"]
    lines += [f"| {what} | `{crate}` | {versions} |" for what, crate, versions in changes]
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
    changes = update(args.channel)
    if not changes:
        print(f"Crates up to date ({args.channel}).")
        return 0
    results = []
    for name, cmd in CHECKS:
        code, out = run(cmd)
        results.append((name, code, out))
    text, ok = report(args.channel, changes, results)
    if args.report:
        args.report.write_text(text)
    print(text)
    return 10 if ok else 11


if __name__ == "__main__":
    # (SystemExit with a message: printed, exit status 1)
    sys.exit(main())
