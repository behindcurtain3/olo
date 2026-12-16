#!/bin/sh
# Make Olo's release: what the installer (apps/installer, olo-installer)
# downloads and installs on a stock Fedora, from this tree's release
# build.
#
#   tools/release.sh [OUT]     (default OUT: target/dist)
#
# Writes, for this machine's architecture (x86_64 or aarch64):
#   olo-VERSION-ARCH.tar.zst         Olo itself (zstd -19 --long=27)
#   olo-wallpapers-VERSION.tar.zst   the wallpapers for any architecture
#   olo-VERSION-ARCH.tar.zst.sha256  SHA-256 checksums of both archives
#   olo-VERSION-ARCH.tar.zst.sha512  SHA-512 checksums of both archives
#   olo-installer-ARCH               the installer (one program)
#   olo-installer-ARCH.sha256
#   olo-installer-ARCH.sha512
#
# Setup unpacks both archives together. Updates skip the wallpapers
# when the installed checksum matches, even if the filename changed.
#
# VERSION is the date and the commit (2026.11.07-60cbfff5). The bundle
# holds, under olo/:
#   bin/       every olo-* program, pam_olo_keyring.so and
#              libpam_olo_face.so, each with its symbol table and without
#              its line tables (below)
#   share/olo/ Olo's data: icons, brand, fonts, the models that read
#              text in pictures, the themes' icons (what an upgrade
#              installs: crates/session/src/upgrade.rs); the wallpapers'
#              archive holds olo/share/olo/wallpapers
#   system/    what goes outside the home folder: the login screen's
#              session entry, udev rules, PAM services, the login screen's
#              unit, user and folders (data/session, udev, pam, systemd,
#              sysusers, tmpfiles)
#   platform-fixes/ source patches and tests for distribution maintainers.
#              Setup leaves them in the archive.
#   VERSION, LICENSE
# Every program it ships, in the bundle and beside it, keeps its symbol
# table and loses its line tables (`strip --strip-debug`): a crash report
# names each frame's function (crates/crash). Plain `strip` left reports
# whose frames were all "<unknown>" (Ben's of v2026.12.10.2); measured on
# 2026-12-10, the symbols made the bundle 9.0% larger (725.8 MB to 790.9)
# and its programs 27% (2.4 GB to 3.1 installed); with the line tables
# too the bundle was 116% larger, which Ben chose not to ship (request 97).
# Run `jato build --release --workspace` first. This script packages
# the build. Publishing to GitHub is a separate step.
set -eu
cd "$(dirname "$0")/.."
OUT=${1:-target/dist}
ARCH=$(uname -m)
VERSION="${OLO_RELEASE_VERSION:-$(date -u +%Y.%m.%d)-$(git rev-parse --short=8 HEAD)}"
if [ -x target/release/olo-armada ]; then
    sh tools/verify-armada-elevation.sh target/release/olo-armada target/elevation/release
fi
STAGE="$OUT/stage"
rm -rf "$STAGE"
mkdir -p "$STAGE/olo/bin" "$STAGE/olo/share/olo/themes" "$STAGE/olo/system"
for b in target/release/olo-*; do
    [ -x "$b" ] && [ -f "$b" ] || continue
    name=$(basename "$b")
    # (Not the scheduler, scx_lavd as Olo carries it: a GPL program is
    # passed on with its source, which is the publisher's to arrange:
    # tools/build-scheduler.sh.)
    # (Nor Olo's helper for hosts: a workspace builds `olo-rex-link` without
    # its agents service, so it answers 126 for what Rex asks a local host.
    # Rex carries the agents-capable build itself and installs it on a host
    # — HACKING, "A helper on the host"; BUG-29.)
    case "$name" in *.*) continue ;; olo-installer | olo-scx-lavd | olo-rex-link) continue ;; esac
    strip --strip-debug -o "$STAGE/olo/bin/$name" "$b"
done
strip --strip-debug -o "$STAGE/olo/bin/pam_olo_keyring.so" target/release/libpam_olo_keyring.so
# Face unlock's PAM module, beside the programs, where Preferences ▸
# Security looks for it to install (with olo-faced and the models,
# share/olo/face): a released Olo had neither, and its Face Unlock
# said "isn't in this build".
strip --strip-debug -o "$STAGE/olo/bin/libpam_olo_face.so" target/release/libpam_olo_face.so
# Olo's data, as an upgrade installs it (crates/session/src/upgrade.rs,
# sync_data), never a folder whole: the tree also holds what the
# pictures are made from (data/icons/src, the wallpapers' src: 2.5 GB,
# not in the repository), which went into the bundle and made it 4.7 GB
# (2026-11-17; GitHub takes 2 GiB a file).
SHARE="$STAGE/olo/share/olo"
# An icon set's drawings (svg/), and a theme's colours for the classic
# set's (recolour.txt); not its sources.
drawings() {
    mkdir -p "$2"
    if [ -d "$1/svg" ]; then cp -r "$1/svg" "$2/"; fi
    if [ -f "$1/recolour.txt" ]; then cp "$1/recolour.txt" "$2/"; fi
}
drawings data/icons "$SHARE/icons"
for theme in data/themes/*/; do
    theme=${theme%/}
    if [ -d "$theme/icons" ]; then drawings "$theme/icons" "$SHARE/themes/${theme##*/}/icons"; fi
done
# The word catalogs, the accent lists, the brand's pictures, the
# fonts, the models that read the text in pictures and that know a face
# (both were left out: a released Olo read no text and had no face
# unlock).
cp -r data/accents data/brand data/fonts data/ocr data/face data/words "$SHARE/"
# The wallpaper pack has its own archive to stay under GitHub's 2 GiB
# limit. Use the last wallpaper commit time for the whole pack. For an
# exported tree, set OLO_RELEASE_VERSION and SOURCE_DATE_EPOCH.
WALLS="$OUT/stage-wallpapers/olo/share/olo/wallpapers"
rm -rf "$OUT/stage-wallpapers"
mkdir -p "$WALLS"
cp data/wallpapers/pack.txt "$WALLS/"
for sub in 4k ultrawide thumbs tiles; do
    cp -r --reflink=auto "data/wallpapers/$sub" "$WALLS/"
done
for d in session udev pam systemd sysusers tmpfiles; do
    cp -r "data/$d" "$STAGE/olo/system/"
done
echo "$VERSION" > "$STAGE/olo/VERSION"
# (MIT: the notice goes with every copy.)
cp LICENSE "$STAGE/olo/LICENSE"
# Keep the system package fixes outside the trees that Setup installs.
# Copy only the sources, even if someone ran a replay in this folder.
(
    mkdir "$STAGE/olo/platform-fixes"
    patches=$(cd "$STAGE/olo/platform-fixes" && pwd)
    cd tools/dev/platform-fixes
    cp --parents README.md verify \
        pipewire/0001-pulse-capture.patch pipewire/0002-raop-latency.patch \
        pipewire/COPYING pipewire/LICENSE pipewire/pulse.c pipewire/raop.c \
        pipewire/rtp.c pipewire/matrix.py pipewire/replay \
        passt/0001-splice-close.patch passt/GPL-2.0-or-later.txt passt/splice.c passt/replay \
        "$patches"
)
BUNDLE="olo-$VERSION-$ARCH.tar.zst"
tar -C "$STAGE" --owner=0 --group=0 --numeric-owner --sort=name -cf - olo | zstd -q -19 --long=27 -T0 -o "$OUT/$BUNDLE" -f
# (The pictures are compressed already: packed fast.)
WALLPAPERS="olo-wallpapers-$VERSION.tar.zst"
bash tools/pack-wallpapers.sh "$OUT/stage-wallpapers" "$OUT/$WALLPAPERS"
rm -rf "$OUT/stage-wallpapers"
(cd "$OUT" && sha256sum "$BUNDLE" "$WALLPAPERS" > "$BUNDLE.sha256")
(cd "$OUT" && sha512sum "$BUNDLE" "$WALLPAPERS" > "$BUNDLE.sha512")
# (A GitHub release takes files under 2 GiB.)
for f in "$BUNDLE" "$WALLPAPERS"; do
    SIZE=$(stat -c %s "$OUT/$f")
    if [ "$SIZE" -ge 2147483648 ]; then
        echo "release.sh: $f is $SIZE bytes: 2 GiB or more, which GitHub won't take" >&2
        exit 1
    fi
done
strip --strip-debug -o "$OUT/olo-installer-$ARCH" target/release/olo-installer
(cd "$OUT" && sha256sum "olo-installer-$ARCH" > "olo-installer-$ARCH.sha256")
(cd "$OUT" && sha512sum "olo-installer-$ARCH" > "olo-installer-$ARCH.sha512")
# Standalone Olo Agent Armada desktop AppImage (for non-Olo Linux Wayland desktops)
# plus host daemon (`olo-armadad`) and `oa` CLI binaries.
if [ -x target/release/olo-armada ] && [ -f target/release/olo-armada ]; then
    APPIMG="Olo-Agent-Armada-$ARCH.AppImage"
    rc=0
    bash tools/package-armada-appimage.sh target/release/olo-armada "$OUT/$APPIMG" || rc=$?
    if [ "$rc" -eq 0 ]; then
        (cd "$OUT" && sha256sum "$APPIMG" > "$APPIMG.sha256" && sha512sum "$APPIMG" > "$APPIMG.sha512")
    elif [ "$rc" -eq 3 ] || [ "$rc" -eq 4 ]; then
        exit 1
    fi
fi
# The daemon and `oa` for hosts, for each kind of host: the builds the app
# carries (crates/armadad-carried: static, musl, their symbols kept), which run on any
# Linux of their machine whatever its C library; this computer's own build
# for its own machine where those weren't made (it runs only where the C
# library is as new as this one's).
for host in x86_64 aarch64; do
    carried="target/armadad/$host-unknown-linux-musl/$host-unknown-linux-musl/release"
    for pair in "olo-armadad:olo-armadad-linux-$host" "oa:oa-linux-$host"; do
        name="${pair%%:*}"
        dst="${pair#*:}"
        if [ -x "$carried/$name" ] && [ -f "$carried/$name" ]; then
            cp "$carried/$name" "$OUT/$dst"
        elif [ "$host" = "$ARCH" ] && [ -x "target/release/$name" ] && [ -f "target/release/$name" ]; then
            echo "release: no static $name for $host hosts (crates/armadad-carried: is zig installed?); publishing this computer's own" >&2
            strip --strip-debug -o "$OUT/$dst" "target/release/$name"
        else
            continue
        fi
        chmod 0755 "$OUT/$dst"
        (cd "$OUT" && sha256sum "$dst" > "$dst.sha256" && sha512sum "$dst" > "$dst.sha512")
    done
done
rm -rf "$STAGE"
ls -l "$OUT/$BUNDLE" "$OUT/$WALLPAPERS" "$OUT/olo-installer-$ARCH"
echo "Olo $VERSION for $ARCH in $OUT."
