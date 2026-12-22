#!/usr/bin/env bash
# Line coverage of the unit tests and the end-to-end tests together.
#
#   tests/coverage.sh [--cef DIR] [--html DIR] [--missing FILE] [--unit | --e2e]
#
# --cef: Surf's own CEF for the end-to-end tests (tests/e2e/run.py).
# --missing: writes the lines no test runs, as file:line.
# --unit, --e2e: run only those again; the counts of the others are kept.
#
# The browser writes its counts to a mapped file as it runs (LLVM's
# continuous mode), so Chromium's processes, which are killed or start in a
# sandbox, count too. Needs cargo-llvm-cov and the llvm-tools component.
set -euo pipefail
cd "$(dirname "$(realpath "$0")")/.."
cef=() html='' missing='' unit=1 e2e=1
while [ $# -gt 0 ]; do
    case $1 in
        --cef) cef=(--cef "$2"); shift ;;
        --html) html=$2; shift ;;
        --missing) missing=$(realpath -m "$2"); shift ;;
        --unit) e2e='' ;;
        --e2e) unit='' ;;
        *) sed -n '2,13s/^# \{0,1\}//p' "$0"; exit 2 ;;
    esac
    shift
done
target=${SURF_COVERAGE_TARGET:-$PWD/target/coverage}
profiles=$target/profiles
export CARGO_TARGET_DIR=$target CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only
# (only our own crates are counted: the wrapper cargo-llvm-cov brings)
eval "$(cargo llvm-cov show-env --sh 2>/dev/null)"
export __CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS="$__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS"$'\x1f'"-Cllvm-args=-runtime-counter-relocation"
mkdir -p "$profiles/unit" "$profiles/e2e"
failed=0
export LLVM_PROFILE_FILE=$target/build-%p.profraw # (build scripts)
cargo build --workspace --locked
if [ -n "$unit" ]; then
    rm -f "$profiles"/unit/*
    tests=$(cargo test --workspace --locked --no-run --message-format=json 2>/dev/null |
        python3 -c 'import json,sys
for l in sys.stdin:
    m = json.loads(l)
    if m.get("executable") and m["profile"]["test"]: print(m["executable"])')
    printf '%s\n' "$tests" > "$profiles/tests"
    # (off the desktop: no display, a session bus of their own)
    for t in $tests; do
        env -u WAYLAND_DISPLAY -u DISPLAY LD_LIBRARY_PATH="$target/debug" LLVM_PROFILE_FILE="$profiles/unit/%p-%m.profraw" \
            PULSE_SERVER=unix:/nonexistent dbus-run-session -- "$t" -q || failed=1
    done
fi
if [ -n "$e2e" ]; then
    rm -f "$profiles"/e2e/*
    # %c: counts are in the file at once; %8m: eight files that the processes
    # share (with a file for each, those of the pages lost theirs)
    SURF_E2E_BINARY=$target/debug/surf-browser LLVM_PROFILE_FILE="$profiles/e2e/%8m%c.profraw" \
        tests/e2e/run.py "${cef[@]}" || failed=1
fi
rm -f "$target"/build-*.profraw
tools=$(dirname "$(find "$(rustc --print sysroot)" -name llvm-profdata | head -n1)")
find "$profiles/unit" "$profiles/e2e" -name '*.profraw' > "$profiles/list"
"$tools/llvm-profdata" merge -sparse --failure-mode=all -f "$profiles/list" -o "$profiles/all.profdata"
objects=("$target/debug/surf-browser")
while read -r t; do objects+=(-object "$t"); done < "$profiles/tests"
objects+=(-object "$target/debug/surf-adblock-lists" -object "$target/debug/surf-adblock-resources")
common=("${objects[@]}" "-instr-profile=$profiles/all.profdata" "-ignore-filename-regex=/(\.cargo|rustc|target)/|/registry/")
"$tools/llvm-cov" export "${common[@]}" -format=lcov > "$profiles/all.lcov"
[ -n "$html" ] && "$tools/llvm-cov" show "${common[@]}" -format=html -output-dir="$html"
python3 tests/coverage.py "$profiles/all.lcov" ${missing:+"$missing"}
exit $failed
