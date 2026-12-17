#!/bin/sh
# Install Olo for the login screen.
#
#   tools/install-session.sh          (as yourself; asks for sudo once)
#
# Builds release binaries and installs them into $PREFIX/bin (default
# ~/.local/bin, so upgrades never need root), icons into
# $PREFIX/share/olo, and records this tree's target/release in
# $PREFIX/share/olo/build-dir: a running session watches it and offers
# newer builds in Deskbar's tray (or run `olo-session upgrade`). The
# login screen's entry goes into /usr/share/wayland-sessions, where GDM
# and SDDM always look (GDM reads /usr/local/share's only when its
# XDG_DATA_DIRS names it); on an atomic system, whose /usr can't be
# written, /usr/local/share/wayland-sessions. That needs root.
#
# Before installing, the layout lints (`cargo ui-lint`, then every app's
# windows live: tools/dev/ui-lint); OLO_SKIP_UI_LINT=1 leaves the live
# one out (tools/setup.sh does, on a machine being set up: the hooks run
# it on every commit and push).
#
# Re-running it upgrades in place; `olo-session reload` (or the tray)
# picks the new programs up without logging out.
#
# OLO_TOOLBOX=NAME builds in that toolbox (tools/setup.sh's, on an atomic
# Fedora) and installs on the computer itself: run it there, not in the
# toolbox. The name is kept in $PREFIX/share/olo/toolbox, so later runs
# build there again without being told.
set -eu
cd "$(dirname "$0")/.."
TREE=$(pwd -P)
# Whose session: the invoking user (also when run with sudo; SUDO_USER
# counts only then, not under `sudo -u someone`, where it names root).
USER_NAME=$(id -un)
[ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ] && USER_NAME=$SUDO_USER
USER_HOME=$(getent passwd "$USER_NAME" | cut -d: -f6)
PREFIX=${PREFIX:-$USER_HOME/.local}
if [ -e /run/ostree-booted ]; then
    SESSIONS=${SESSIONS:-/usr/local/share/wayland-sessions}
else
    SESSIONS=${SESSIONS:-/usr/share/wayland-sessions}
fi

# Under sudo, with the user's own toolchain first (~/.cargo/bin and ~/.local/bin:
# rustup's cargo, jato, and any rustc wrapper its config names), not sudo's
# secure_path, which finds the system's cargo or none.
as_user() {
    if [ "$(id -u)" = 0 ] && [ "$USER_NAME" != root ]; then
        sudo -H -u "$USER_NAME" env PATH="$USER_HOME/.cargo/bin:$USER_HOME/.local/bin:$PATH" "$@"
    else "$@"; fi
}
as_root() {
    if [ "$(id -u)" = 0 ]; then "$@"; else sudo "$@"; fi
}
# Where it's built: in the toolbox (with rustup's tools first), or here.
TOOLBOX=${OLO_TOOLBOX-}
if [ -z "${OLO_TOOLBOX+set}" ] && [ -f "$PREFIX/share/olo/toolbox" ]; then
    TOOLBOX=$(cat "$PREFIX/share/olo/toolbox")
fi
# Never in a container (a toolbox included): Olo is installed on the
# computer itself, which builds in its toolbox by itself.
if [ -e /run/.containerenv ]; then
    echo "This is a container: run tools/install-session.sh on the computer itself${TOOLBOX:+ (it builds in the toolbox $TOOLBOX)}." >&2
    exit 1
fi
as_build() {
    if [ -n "$TOOLBOX" ]; then
        as_user toolbox run -c "$TOOLBOX" env PATH="$USER_HOME/.cargo/bin:$USER_HOME/.local/bin:/usr/local/bin:/usr/bin:/bin" "$@"
    else
        as_user "$@"
    fi
}

# Every fixed-size window and panel must lay out in every look and scale
# first (docs/HACKING.md, "The layout lint"). Use jato when available so
# whole builds and cached tests are reused.
as_build sh "$TREE/tools/hooks/ui-lint"
if as_build sh -c 'command -v jato >/dev/null 2>&1'; then
    as_build jato build --release --workspace
else
    as_build cargo build --release --workspace
fi
# ...and every app's windows, live (tools/dev/ui-lint).
[ "${OLO_SKIP_UI_LINT:-}" = 1 ] || as_build /usr/bin/python3 tools/dev/ui-lint
# Save the same list for the library check and the copy below. Cargo can
# leave a retired program in the build tree.
RETIRED="olo-suggestions olo-smart-tile"
set --
for b in target/release/olo-*; do
    [ -x "$b" ] && [ -f "$b" ] || continue
    name=${b##*/}
    case "$name" in *.*) continue ;; esac
    case " $RETIRED " in *" $name "*) continue ;; esac
    set -- "$@" "$b"
done

# Before installing, check that the host has the libraries the programs
# built in the toolbox need. Run ldd as the invoking user since it can
# run code from the file it inspects.
if [ -n "$TOOLBOX" ]; then
    unlinked=$(for b in "$@"; do
        [ "$(head -c 4 "$b" | tail -c 3)" = ELF ] || continue
        as_user ldd "$b" 2> /dev/null | awk -v f="${b##*/}" '/ => not found/ { print $1 " (" f ")" }'
    done | sort -u)
    if [ -n "$unlinked" ]; then
        echo "Olo's programs link libraries this computer doesn't have, so nothing was installed:" >&2
        printf '%s\n' "$unlinked" | sed 's/^/  /' >&2
        echo "  (the toolbox's dnf names their packages: toolbox run -c $TOOLBOX dnf provides <library>; layer them with rpm-ostree, restart, and run this again)" >&2
        exit 1
    fi
fi
# An install from before the rename (Tabula): its folders become Olo's,
# with links by the old names (as every Olo program does at start, but
# before this makes the new ones), so nothing is lost.
for base in "${XDG_CONFIG_HOME:-$USER_HOME/.config}" "${XDG_CACHE_HOME:-$USER_HOME/.cache}" \
    "${XDG_STATE_HOME:-$USER_HOME/.local/state}" "${XDG_DATA_HOME:-$USER_HOME/.local/share}" "$PREFIX/share"; do
    if [ -d "$base/tabula" ] && [ ! -L "$base/tabula" ] && [ ! -e "$base/olo" ]; then
        as_user mv "$base/tabula" "$base/olo" && as_user ln -s olo "$base/tabula"
    fi
done
as_user mkdir -p "$PREFIX/bin" "$PREFIX/share/olo"
# Remove retired programs from a previous installation.
for name in $RETIRED; do
    as_user rm -f "$PREFIX/bin/$name"
done
for b in "$@"; do
    name=${b##*/}
    # Under a temporary name, then renamed: running programs keep their
    # old file and notice the new one (in-place reload). A clone where
    # the file system can (btrfs), else a copy.
    as_user cp --reflink=auto "$b" "$PREFIX/bin/.$name.new"
    as_user chmod 755 "$PREFIX/bin/.$name.new"
    as_user mv -f "$PREFIX/bin/.$name.new" "$PREFIX/bin/$name"
done
# pbcopy and pbpaste, as macOS has them (never over the person's own).
for name in pbcopy pbpaste; do
    [ -e "$PREFIX/bin/olo-$name" ] && [ ! -e "$PREFIX/bin/$name" ] && [ ! -L "$PREFIX/bin/$name" ] && as_user ln -s "olo-$name" "$PREFIX/bin/$name"
done
# The programs' old names (Tabula) become links to the new ones: the old
# login screen entry runs tabula-session, and programs still running
# re-execute themselves by the names they were started by.
for old in "$PREFIX"/bin/tabula-*; do
    [ -e "$old" ] || [ -L "$old" ] || continue
    new=olo-${old##*/tabula-}
    [ -f "$PREFIX/bin/$new" ] || continue
    as_user ln -sfn "$new" "$PREFIX/bin/.${old##*/}.link"
    as_user mv -f "$PREFIX/bin/.${old##*/}.link" "$old"
done
# `op` answers 1Password's command from Passwords (Preferences ▸
# Security turns it off, which removes the link). Never over another op;
# ours from before the rename is made new.
[ "$(readlink "$PREFIX/bin/op" 2>/dev/null)" = tabula-op ] && as_user ln -sfn olo-op "$PREFIX/bin/op"
[ -e "$PREFIX/bin/op" ] || [ -L "$PREFIX/bin/op" ] || as_user ln -s olo-op "$PREFIX/bin/op"
as_user cp -r data/accents data/brand data/fonts data/ocr data/words "$PREFIX/share/olo/"
# The icons: their drawings (not what a tree may hold beside them).
as_user mkdir -p "$PREFIX/share/olo/icons"
as_user cp -r data/icons/svg "$PREFIX/share/olo/icons/"
# The themes (Preferences ▸ Themes): each one's icons and wordmark, not
# its sources.
for theme in data/themes/*/; do
    theme=${theme%/}
    as_user mkdir -p "$PREFIX/share/olo/themes/${theme##*/}"
    as_user cp -r --reflink=auto "$theme/icons" "$PREFIX/share/olo/themes/${theme##*/}/"
done
# The wallpaper pack (a reflink copy where the file system can).
as_user cp -r --reflink=auto data/wallpapers "$PREFIX/share/olo/"
if [ -n "$TOOLBOX" ]; then
    echo "$TOOLBOX" | as_user tee "$PREFIX/share/olo/toolbox" > /dev/null
else
    as_user rm -f "$PREFIX/share/olo/toolbox"
fi

# The login screen runs the session from where it was installed (no
# TryExec: the greeter can't look inside a private home).
BIN=$(cd "$PREFIX/bin" && pwd -P)
ENTRY=$(mktemp)
sed -e "s|^Exec=.*|Exec=$BIN/olo-session|" -e '/^TryExec=/d' data/session/olo.desktop > "$ENTRY"
as_root install -D -m 644 "$ENTRY" "$SESSIONS/olo.desktop"
rm -f "$ENTRY"
# The entry from before the rename (the new one replaces it), and one in
# the other place (the menu would list it twice).
as_root rm -f "$SESSIONS/tabula.desktop"
for other in /usr/local/share/wayland-sessions /usr/share/wayland-sessions; do
    if [ "$other" != "$SESSIONS" ] && [ -e "$other/olo.desktop" ]; then
        as_root rm -f "$other/olo.desktop"
    fi
done
# On Debian, web pages and links open in Firefox ESR unless the person
# chose another browser. An existing list is left alone, in case the
# administrator edited it.
if [ -r /etc/os-release ] && case " $(. /etc/os-release && echo "${ID:-} ${ID_LIKE:-}") " in *" debian "*) true ;; *) false ;; esac; then
    [ -e /etc/xdg/olo-mimeapps.list ] || as_root install -D -m 644 data/debian/olo-mimeapps.list /etc/xdg/olo-mimeapps.list
fi
# Brightness of USB-controlled monitors (Studio Display and the like).
as_root install -D -m 644 data/udev/70-olo-displays.rules /etc/udev/rules.d/70-olo-displays.rules
as_root install -D -m 644 data/udev/95-olo-input.rules /etc/udev/rules.d/95-olo-input.rules
# (Its name before 2026-11-12, when it came before the smart-card rule
# that undid it for security keys.)
as_root rm -f /etc/udev/rules.d/71-olo-input.rules
# A human presence sensor's buffer for the session (Preferences ▸ Power).
as_root install -D -m 644 data/udev/73-olo-presence.rules /etc/udev/rules.d/73-olo-presence.rules
as_root rm -f /etc/udev/rules.d/70-tabula-displays.rules
as_root udevadm control --reload 2>/dev/null || true
as_root udevadm trigger --subsystem-match=hidraw --action=change 2>/dev/null || true
# (The input rule applies to receivers already plugged in.)
as_root udevadm trigger --subsystem-match=usb --action=change 2>/dev/null || true
as_root udevadm trigger --subsystem-match=iio --action=change 2>/dev/null || true
# Record this build only after the installation succeeded.
share="$PREFIX/share/olo"
build=$(as_user mktemp "$share/build-dir.XXXXXXXX")
receipt=$(as_user mktemp "$share/release.json.XXXXXXXX")
printf '%s\n' "$TREE/target/release" | as_user tee "$build" > /dev/null
printf '%s\n' '{"recorded":true}' | as_user tee "$receipt" > /dev/null
as_user mv -T "$build" "$share/build-dir"
as_user rm -f "$share/version" "$share/release.sha256"
as_user mv -T "$receipt" "$share/release.json"
echo "Installed to $PREFIX; Olo Desktop is on the login screen's session menu ($SESSIONS/olo.desktop)."
