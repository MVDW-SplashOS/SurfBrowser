#!/bin/sh
# Packs Surf as an AppImage, for systems other than SplashOS.
#
#   build-appimage.sh [BINARY [CEF_DIR [OUTPUT [ADBLOCK_DIR]]]]
#
# With no arguments it packs this checkout: it runs `cargo build --release`
# and writes Surf-x86_64.AppImage at the top of the repository.
#
# BINARY: a release build of surf-browser (default: built now, in target/).
# CEF_DIR: SplashOS's CEF build (its runtime files: Release and Resources
# of the cef-<version> release of this repository, or /usr/lib/cef). Default:
# the release CI packs (CEF_RELEASE in .github/workflows/package.yml),
# downloaded once into ~/.cache/surf-appimage and checked against its
# .sha256. Not .cef/, the development tree: that is Spotify's stock CEF,
# without our patches (one volume mixer entry, extensions, Tor, codecs).
# The runtime files go next to the binary, as in the distro package. OUTPUT: the AppImage (default
# Surf-x86_64.AppImage in the repository). ADBLOCK_DIR: resources.json and
# lists/ (the release tarball's adblock/; default: adblock/ in the
# repository when there is one), so content blocking works from the first
# start; without it Surf downloads the lists when it starts.
# appimagetool: APPIMAGETOOL=, or the one on PATH, or downloaded once into
# ~/.cache/surf-appimage.
#
# splash-report (it offers to send a report when Surf crashes):
# SPLASH_REPORT_BIN=, or built once from SplashReport's repository into
# ~/.cache/surf-appimage.
#
# Bundled: the libraries the browser and CEF need, except the ones every
# system has (excludelist, plus gdk-pixbuf, whose loaders are the system's,
# and systemd's); GTK's settings schemas; the Adwaita icons; GLib's
# gio-launch-desktop. The binary's
# RPATH ($ORIGIN) finds them, so nothing leaks into the programs Surf opens
# (no LD_LIBRARY_PATH). glibc is the system's: the AppImage runs where glibc
# is at least as new as the build machine's.
set -eu

case "${1:-}" in -h|--help)
    sed -n '2,/^set -eu/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
esac
[ $# -le 4 ] || { echo "usage: $0 [BINARY [CEF_DIR [OUTPUT [ADBLOCK_DIR]]]]" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)

bin=${1:-}
if [ -z "$bin" ]; then
    (cd "$repo" && cargo build --release -p surf-browser)
    bin=$repo/target/release/surf-browser
fi
cef=${2:-}
if [ -z "$cef" ]; then
    ver=$(sed -n 's/^ *CEF_RELEASE: *"\([^"]*\)".*/\1/p' "$repo/.github/workflows/package.yml")
    [ -n "$ver" ] || { echo "$0: no CEF_RELEASE in package.yml" >&2; exit 1; }
    cache=${XDG_CACHE_HOME:-$HOME/.cache}/surf-appimage
    cef=$cache/cef-$ver
    if [ ! -f "$cef/libcef.so" ]; then
        name=cef_binary_${ver}_codecs_linux64_minimal.tar.bz2
        url=https://github.com/MVDW-SplashOS/SurfBrowser/releases/download/cef-$ver/$name
        echo "downloading SplashOS's CEF $ver to $cef"
        mkdir -p "$cache"
        rm -rf "$cef" "$cef.part" "$cache/$name"
        curl -fL --retry 3 -o "$cache/$name" "$url"
        sum=$(curl -fsL --retry 3 "$url.sha256" | cut -d' ' -f1)
        echo "$sum  $cache/$name" | sha256sum -c - > /dev/null \
            || { echo "$0: $name does not match its .sha256" >&2; rm -f "$cache/$name"; exit 1; }
        mkdir -p "$cef.part/dist"
        tar -xjf "$cache/$name" -C "$cef.part/dist"
        top=$(dirname "$(find "$cef.part/dist" -maxdepth 2 -type d -name Release | head -n1)")
        mkdir "$cef.part/runtime"
        cp -a "$top/Release/." "$top/Resources/." "$cef.part/runtime/"
        mv "$cef.part/runtime" "$cef"
        rm -rf "$cef.part" "$cache/$name"
    fi
fi
out=${3:-$repo/Surf-x86_64.AppImage}
adblock=${4:-}
if [ $# -lt 4 ] && [ -f "$repo/adblock/resources.json" ]; then
    adblock=$repo/adblock
fi
for f in "$bin" "$cef/libcef.so"; do
    [ -e "$f" ] || { echo "$0: missing $f" >&2; exit 1; }
done
case $out in /*) ;; *) out=$PWD/$out ;; esac

tool=${APPIMAGETOOL:-}
if [ -z "$tool" ]; then
    if command -v appimagetool > /dev/null; then
        tool=appimagetool
    else
        tool=${XDG_CACHE_HOME:-$HOME/.cache}/surf-appimage/appimagetool
        if [ ! -x "$tool" ]; then
            echo "downloading appimagetool to $tool"
            mkdir -p "$(dirname "$tool")"
            curl -fL --retry 3 -o "$tool.part" \
                https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
            chmod +x "$tool.part" && mv "$tool.part" "$tool"
        fi
    fi
fi
report=${SPLASH_REPORT_BIN:-}
if [ -z "$report" ]; then
    rev=55db702273e63c469bb2edab9488aad7609980e4
    root=${XDG_CACHE_HOME:-$HOME/.cache}/surf-appimage/splash-report-$rev
    report=$root/bin/splash-report
    if [ ! -x "$report" ]; then
        echo "building splash-report $rev"
        mkdir -p "$root"
        # (not from here: this checkout's cargo settings are for Surf)
        (cd "$root" && cargo install --quiet --locked --root "$root" \
            --git https://github.com/MVDW-SplashOS/SplashReport --rev "$rev" splash-report)
    fi
fi
# appimagetool is an AppImage too: without FUSE it unpacks itself
command -v fusermount > /dev/null || command -v fusermount3 > /dev/null || export APPIMAGE_EXTRACT_AND_RUN=1
echo "binary $bin"
echo "CEF    $cef"
echo "output $out"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app=$work/Surf.AppDir
lib=$app/usr/lib/surf-browser
share=$app/usr/share
mkdir -p "$lib" "$share/applications" "$share/icons/hicolor/scalable/apps" "$share/icons/hicolor/256x256/apps" \
    "$share/glib-2.0/schemas"

install -m755 "$bin" "$lib/surf-browser"
install -m755 "$report" "$lib/splash-report"
# CEF's runtime files; not chrome-sandbox: an AppImage cannot keep it setuid
# (AppRun turns to user namespaces, or no sandbox where there are none)
for f in "$cef"/*; do
    case "$(basename "$f")" in
        include|libcef_dll|cmake|CMakeLists.txt|archive.json|CREDITS.html|chrome-sandbox|*-backup) ;;
        *) cp -a "$f" "$lib/" ;;
    esac
done

# the libraries, by name, that stay the system's. Besides the excludelist:
# what the system's graphics drivers (loaded into Chromium's GPU process and
# GTK) are built against. The AppImage needs a glibc at least as new as the
# build machine's, so the system's copies are at least as new as ours; ours
# would stop a newer driver from loading (no GPU buffers, black pages).
# And p11-kit: the system's certificate store (NSS loads it as a module) is
# the same library, and with ours beside it Surf crashed when it ended.
skip=$work/skip
grep -v '^#' "$here/excludelist" | sed 's/[[:space:]]*#.*//; /^$/d' > "$skip"
cat >> "$skip" << 'EOF2'
libgdk_pixbuf-2.0.so.0
libsystemd.so.0
libudev.so.1
libvulkan.so.1
libstdc++.so.6
libgcc_s.so.1
libwayland-client.so.0
libwayland-cursor.so.0
libwayland-egl.so.1
libwayland-server.so.0
libexpat.so.1
libz.so.1
libzstd.so.1
libdbus-1.so.3
libxkbcommon.so.0
libp11-kit.so.0
EOF2
for f in "$lib/surf-browser" "$lib/libcef.so"; do
    ldd "$f" | awk '/=> \// {print $1, $3}'
done | sort -u | while read -r name path; do
    grep -qxF "$name" "$skip" && continue
    [ -e "$lib/$name" ] && continue
    cp -L "$path" "$lib/$name"
done
echo "bundled $(ls "$lib" | grep -c '\.so') libraries"

# GLib starts every app (of a link, a download) through this program, which it
# looks for where the build machine has it, then on PATH (see AppRun)
mkdir -p "$app/usr/bin"
for f in /usr/lib/*-linux-gnu/glib-2.0/gio-launch-desktop /usr/libexec/gio-launch-desktop \
    /usr/lib/gio-launch-desktop; do
    if [ -x "$f" ]; then
        install -m755 "$f" "$app/usr/bin/"
        break
    fi
done
"$app/usr/bin/gio-launch-desktop" true \
    || { echo "$0: no working gio-launch-desktop: Surf could not open links in other apps" >&2; exit 1; }

# GTK's settings (the file chooser keeps its own)
for s in /usr/share/glib-2.0/schemas/org.gtk.gtk4.*.gschema.xml; do
    cp "$s" "$share/glib-2.0/schemas/"
done
glib-compile-schemas "$share/glib-2.0/schemas"
# the interface's icons, whatever the system's theme has
mkdir -p "$share/icons/Adwaita"
cp -a /usr/share/icons/Adwaita/index.theme /usr/share/icons/Adwaita/symbolic "$share/icons/Adwaita/"
cp /usr/share/icons/hicolor/index.theme "$share/icons/hicolor/"

install -m644 "$repo/data/com.splashos.Surf.svg" "$share/icons/hicolor/scalable/apps/"
install -m644 "$repo/data/com.splashos.Surf.png" "$share/icons/hicolor/256x256/apps/"
install -m644 "$repo/data/com.splashos.Surf.desktop" "$share/applications/"
if [ -n "$adblock" ]; then
    mkdir -p "$share/surf-browser/adblock/lists"
    cp "$adblock/resources.json" "$share/surf-browser/adblock/"
    cp "$adblock"/lists/*.txt "$share/surf-browser/adblock/lists/"
fi

# what appimagetool and desktops look for at the top; .DirIcon must be a
# PNG (file managers and thumbnailers do not read SVG there)
cp "$repo/data/com.splashos.Surf.desktop" "$repo/data/com.splashos.Surf.png" "$app/"
ln -s com.splashos.Surf.png "$app/.DirIcon"
version=$(sed -n 's/^version *= *"\(.*\)".*$/\1/p' "$repo/Cargo.toml" | head -n1)
sed "s/@VERSION@/$version/" "$here/AppRun" > "$app/AppRun"
chmod 755 "$app/AppRun"

# built next to OUTPUT and renamed over it: an AppImage that is running
# from OUTPUT cannot be overwritten ("Text file busy"), but replaced
part=$out.part
rm -f "$part"
ARCH=x86_64 "$tool" --no-appstream "$app" "$part"
mv -f "$part" "$out"
echo "made $out"
