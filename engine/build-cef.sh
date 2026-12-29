#!/bin/bash
# Builds the CEF that SplashOS's cef package ships: CEF's minimal
# distribution (like Spotify's official builds) for the version pinned in
# versions.toml, with proprietary codecs (H.264, AAC: protected video and
# most streaming sites need them) and the Splash patches in patches/splash.
#
#   engine/build-cef.sh <work dir>
#
# Needs ~110 GB in <work dir> and hours (a 2026 run: ~5 h on 18 cores and
# 31 GB RAM; 12 GB RAM without swap also worked). Network breaks during the
# first download leave half-cloned dependencies: delete the one gclient names
# and run again. The archive ends up in
# <work dir>/src/chromium/src/cef/binary_distrib/; publish it as the
# SurfBrowser release cef-<version> (see the cef package in BuildScripts).
#
# Not (yet) the full engine stack of README.md (ungoogled, Brave): stock CEF.
set -euo pipefail

here=$(dirname "$(realpath "$0")")
work=$(realpath "${1:?usage: build-cef.sh <work dir>}")
mkdir -p "$work/tools"
cd "$work"

branch=$(sed -n '/^\[cef\]/,/^\[/s/^branch = "\(.*\)"/\1/p' "$here/versions.toml")
version=$(sed -n '/^\[cef\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$here/versions.toml")
# the CEF commit of that version (the g... in Spotify's archive names)
commit=${CEF_COMMIT:-8900448}

[ -f tools/automate-git.py ] ||
    curl -sfL "https://raw.githubusercontent.com/chromiumembedded/cef/$branch/tools/automate/automate-git.py" \
        -o tools/automate-git.py

export PATH="$work/src/depot_tools:$PATH"
export DEPOT_TOOLS_UPDATE=0
# A git-lfs filter in ~/.gitconfig without git-lfs installed breaks the
# litert checkout; its LFS files are prebuilt libraries Chromium doesn't use.
export GIT_CONFIG_COUNT=3 GIT_CONFIG_KEY_0=filter.lfs.required GIT_CONFIG_VALUE_0=false \
    GIT_CONFIG_KEY_1=filter.lfs.process GIT_CONFIG_VALUE_1= GIT_CONFIG_KEY_2=filter.lfs.smudge GIT_CONFIG_VALUE_2=cat
# Official build without ThinLTO/CFI (their links need far more RAM) or PGO.
export GN_DEFINES="is_official_build=true proprietary_codecs=true ffmpeg_branding=Chrome use_sysroot=true symbol_level=0 is_cfi=false use_thin_lto=false chrome_pgo_phase=0"
export CEF_ARCHIVE_FORMAT=tar.bz2

automate() {
    python3 tools/automate-git.py --download-dir="$work/src" --branch="$branch" --checkout="$commit" \
        --x64-build --no-debug-build --no-chromium-history --build-target=cefsimple \
        --minimal-distrib-only --no-distrib-docs --no-distrib-symbols "$@"
}

# 1. sources, hooks (sysroot, clang, LASTCHANGE)
automate --no-build --no-distrib
# (by its full path: with a relative one it cannot find its own files)
[ -f src/depot_tools/python3_bin_reldir.txt ] || "$work/src/depot_tools/ensure_bootstrap"
(cd src/chromium && gclient runhooks)

# 2. CEF's own Chromium patches and the ninja files (gclient_hook.py), then the
# Splash patches on top: Chromium files, and CEF's own in both copies
# (automate-git copies src/cef into the Chromium tree). Once per work dir:
# CEF's patcher on a tree with ours puts back what they take out (push).
patches=$(cat "$here"/patches/splash/*.patch | sha256sum)
if [ ! -f splash-patches ]; then
    (cd src/chromium/src/cef && python3 tools/gclient_hook.py)
    echo started > splash-patches
    for p in "$here"/patches/splash/*-chromium.patch; do
        (cd src/chromium/src && patch -p1 -N < "$p")
    done
    for p in "$here"/patches/splash/*-cef.patch; do
        (cd src/cef && patch -p1 -N < "$p")
        (cd src/chromium/src/cef && patch -p1 -N < "$p")
    done
    echo "$patches" > splash-patches
elif [ "$(cat splash-patches)" != "$patches" ]; then
    echo "$work has other Splash patches in it, or only some of them: put its sources back (git) and delete $work/splash-patches" >&2
    exit 1
fi

# 3. build and package, without automate-git: it runs CEF's patcher again
(cd src/chromium/src && autoninja -C out/Release_GN_x64 cefsimple chrome_sandbox)
mkdir -p src/chromium/src/cef/binary_distrib
(cd src/chromium/src/cef/tools && python3 make_distrib.py --output-dir=../binary_distrib \
    --allow-partial --ninja-build --x64-build --minimal --no-docs)

ls -l src/chromium/src/cef/binary_distrib/*"$version"*minimal.tar.bz2
