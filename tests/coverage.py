#!/usr/bin/env python3
"""coverage.py <lcov> [missing]: lines covered per crate and per file. Test
code itself (what follows a file's `#[cfg(test)]` module) does not count, nor
do lines of closing brackets only: LLVM counts an `if` that was always true as
a line missed at its `}`. What no test can reach is between the comments
`// coverage: off, <why>` and `// coverage: on`; those lines are counted
apart."""

import collections
import os
import re
import sys

ROOT = os.path.realpath(os.path.join(os.path.dirname(__file__), ".."))


def left_out(path):
    """The line numbers without code, and those no test can reach."""
    brackets, off, inside = set(), set(), False
    with open(path) as f:
        for i, line in enumerate(f, 1):
            if "// coverage: off, " in line:
                inside = True
            if inside:
                off.add(i)
            if "// coverage: on" in line:
                inside = False
            if re.fullmatch(r"[\])};,?\s]*", line):
                brackets.add(i)
    return brackets, off


def test_lines(path):
    """The line numbers inside `#[cfg(test)] mod … { }` (rustfmt's layout)."""
    skip, inside = set(), False
    with open(path) as f:
        lines = f.read().splitlines()
    for i, line in enumerate(lines, 1):
        if line == "#[cfg(test)]" and i < len(lines) and "mod " in lines[i] and lines[i].endswith("{"):
            inside = True
        if inside:
            skip.add(i)
            inside = line != "}"
    return skip


files, path = collections.defaultdict(dict), None
for line in open(sys.argv[1]):
    if line.startswith("SF:"):
        path = os.path.relpath(line[3:].strip(), ROOT)
    elif line.startswith("DA:"):
        n, count = line[3:].split(",")[:2]
        files[path][int(n)] = max(files[path].get(int(n), 0), int(count))

unreachable = 0
crates, rows, missing = collections.defaultdict(lambda: [0, 0]), [], []
for path, lines in sorted(files.items()):
    if not path.startswith("crates/"):
        continue
    skip = test_lines(os.path.join(ROOT, path))
    brackets, off = left_out(os.path.join(ROOT, path))
    lines = {n: c for n, c in lines.items() if n not in skip | brackets}
    unreachable += len(off & set(lines))
    lines = {n: c for n, c in lines.items() if n not in off}
    hit = sum(c > 0 for c in lines.values())
    crate = crates[path.split("/")[1]]
    crate[0], crate[1] = crate[0] + hit, crate[1] + len(lines)
    rows.append((len(lines) - hit, len(lines), path))
    missing += [f"{path}:{n}" for n, c in sorted(lines.items()) if not c]
for lost, total, path in sorted(rows, reverse=True):
    print(f"{100 * (total - lost) / max(total, 1):6.1f}%  {lost:5} of {total:5} lines missing  {path}")
print()
for crate, (hit, total) in sorted(crates.items()):
    print(f"{100 * hit / total:6.1f}%  {hit:6} of {total:6}  {crate}")
hit, total = (sum(c[i] for c in crates.values()) for i in (0, 1))
print(f"{unreachable} lines no test can reach (`coverage: off`)")
print(f"{100 * hit / total:6.1f}%  {hit:6} of {total:6}  all")
if len(sys.argv) > 2:
    with open(sys.argv[2], "w") as f:
        f.write("\n".join(missing) + "\n")
