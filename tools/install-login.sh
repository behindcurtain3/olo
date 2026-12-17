#!/bin/sh
# Install Olo's own login screen (olo-login, in GDM's place).
#
#   tools/install-login.sh            install it beside GDM (asks for sudo)
#   tools/install-login.sh --switch   ...and make it the login screen from
#                                     the next start (GDM stays installed)
#   tools/install-login.sh --revert   GDM (or SDDM) the login screen again
#   tools/install-login.sh --plymouth          Olo's boot splash too
#   tools/install-login.sh --revert-plymouth   the system's boot splash again
#
# On Fedora and on Arch (and the systems made from it, such as CachyOS):
# Arch gets its own PAM services (data/pam/arch, on its
# system-local-login) and its own tool for the start-up image.
#
# Installs, as root, what a login screen's user (olo-greeter, not the
# person) can run and read: the programs its session and the person's
# need first (olo-login, olo-session, olo-app-server, olo-wlproxy,
# olo-greeter) into /usr/local/libexec/olo, Olo's data (icons, fonts,
# themes, wallpapers) into /usr/local/share/olo, its PAM services
# (data/pam: the password's, and its own session's) and the
# PAM module the password one names (pam_olo_keyring: the password
# unlocks Olo's keyring), its
# user and folders (data/sysusers, data/tmpfiles) and its unit
# (data/systemd/olo-login.service, display-manager.service when
# switched). The person's session still runs their own programs (the
# login screen's entry names ~/.local/bin/olo-session).
#
# Switching changes what the computer starts into: it's for the person
# to choose, and --revert undoes it. Nothing is switched without
# --switch.
#
# --plymouth makes Olo's boot splash (crates/app_server/src/plymouth.rs)
# at the scale the computer's own screen is at in Olo, as the person
# running this (their settings), installs it as Plymouth's theme, tells
# Plymouth to draw device pixels (DeviceScale=1: the theme's pictures
# are made for the screen, never stretched) and makes the start-up image
# (initramfs) again, the splash being in it. Run it again after changing
# that screen's scale. --revert-plymouth puts plymouthd.conf back as it
# was and makes the start-up image again.
set -eu
cd "$(dirname "$0")/.."
as_root() {
    if [ "$(id -u)" = 0 ]; then "$@"; else sudo "$@"; fi
}
BUILD=cargo
command -v jato >/dev/null 2>&1 && BUILD=jato

# Arch, or a system made from it (os-release's ID or ID_LIKE), as Olo
# Doctor tells them apart (apps/doctor/src/distro.rs).
ARCH=0
DEBIAN=0
if [ -r /etc/os-release ]; then
    case " $(. /etc/os-release && echo "${ID:-} ${ID_LIKE:-}") " in
    *" arch "*) ARCH=1 ;;
    *" debian "*) DEBIAN=1 ;;
    esac
fi
PAM_DIR=data/pam
[ $ARCH = 1 ] && PAM_DIR=data/pam/arch
[ $DEBIAN = 1 ] && PAM_DIR=data/pam/debian
# Where PAM loads a module named without a path: Debian's multiarch
# directory (login_screen.rs, pam_module_path).
PAM_LIB=/usr/lib64/security
[ $DEBIAN = 1 ] && PAM_LIB="/usr/lib/$(uname -m)-linux-gnu/security"
# The start-up images made again, by the tool the system has, in the
# order Olo Doctor's fix looks for them (apps/doctor/src/fix.rs,
# rebuild_initramfs): dracut, then Limine's mkinitcpio, then mkinitcpio, then Debian's update-initramfs.
remake_initramfs() {
    if command -v dracut >/dev/null 2>&1; then
        as_root dracut --force --regenerate-all
    elif command -v limine-mkinitcpio >/dev/null 2>&1; then
        as_root limine-mkinitcpio
    elif command -v mkinitcpio >/dev/null 2>&1; then
        as_root mkinitcpio -P
    elif command -v update-initramfs >/dev/null 2>&1; then
        as_root update-initramfs -u -k all
    else
        echo "Neither dracut, mkinitcpio nor update-initramfs is installed: the start-up image wasn't made again." >&2
        exit 1
    fi
}
# Like Doctor, prefer the saved manager, then a running one, then
# the first installed one. Only GDM and SDDM have a way back here.
REPLACED=/etc/olo/login-replaced
previous_dm() {
    kept=$(cat "$REPLACED" 2>/dev/null || :)
    fallback=
    running=
    for dm in gdm sddm; do
        systemctl cat "$dm.service" >/dev/null 2>&1 || continue
        if [ "$kept" = "$dm.service" ]; then
            echo "$dm"
            return
        fi
        if [ -z "$running" ] && systemctl is-active --quiet "$dm.service"; then
            running=$dm
        fi
        if [ -z "$fallback" ]; then fallback=$dm; fi
    done
    echo "${running:-$fallback}"
}

PLYMOUTH_CONF=/etc/plymouth/plymouthd.conf
PLYMOUTH_THEME=/usr/share/plymouth/themes/olo

case "${1:-}" in
--revert)
    dm=$(previous_dm)
    [ -n "$dm" ] || { echo "Neither GDM nor SDDM is installed: Olo's login screen stays." >&2; exit 1; }
    as_root systemctl disable olo-login.service
    as_root systemctl enable "$dm.service"
    echo "$(echo "$dm" | tr a-z A-Z) is the login screen again from the next start."
    exit 0
    ;;
--plymouth)
    "$BUILD" build --release -p app_server
    made=$(mktemp -d /var/tmp/olo-plymouth.XXXXXX)
    trap 'rm -rf "$made"' EXIT
    target/release/olo-app-server --plymouth-theme "$made"
    as_root rm -rf "$PLYMOUTH_THEME"
    as_root install -d -m 755 "$PLYMOUTH_THEME"
    as_root install -m 644 "$made"/* "$PLYMOUTH_THEME/"
    # (The first time, what was there kept for --revert-plymouth.)
    if [ -e "$PLYMOUTH_CONF" ] && [ ! -e "$PLYMOUTH_CONF.before-olo" ]; then
        as_root cp -p "$PLYMOUTH_CONF" "$PLYMOUTH_CONF.before-olo"
    fi
    printf '%s\n' "# Olo's boot splash (tools/install-login.sh --plymouth;" \
        "# --revert-plymouth puts back what was here)." \
        "[Daemon]" "Theme=olo" "DeviceScale=1" | as_root tee "$PLYMOUTH_CONF" >/dev/null
    remake_initramfs
    echo "Olo's boot splash shows from the next start; tools/install-login.sh --revert-plymouth goes back."
    exit 0
    ;;
--revert-plymouth)
    if [ -e "$PLYMOUTH_CONF.before-olo" ]; then
        as_root mv -f "$PLYMOUTH_CONF.before-olo" "$PLYMOUTH_CONF"
    else
        as_root rm -f "$PLYMOUTH_CONF"
    fi
    as_root rm -rf "$PLYMOUTH_THEME"
    remake_initramfs
    echo "The system's boot splash shows again from the next start."
    exit 0
    ;;
esac

"$BUILD" build --release -p olo-login -p olo-greeter -p olo-session -p app_server -p olo-wlproxy -p olo-pam-keyring
LIBEXEC=/usr/local/libexec/olo
SHARE=/usr/local/share/olo
as_root install -d -m 755 "$LIBEXEC" "$SHARE"
for name in olo-login olo-greeter olo-session olo-app-server olo-wlproxy; do
    [ -x "target/release/$name" ] || continue
    # Under a temporary name, then renamed (a running one keeps its file).
    as_root install -m 755 "target/release/$name" "$LIBEXEC/.$name.new"
    as_root mv -f "$LIBEXEC/.$name.new" "$LIBEXEC/$name"
done
as_root cp -r data/brand data/fonts data/wallpapers "$SHARE/"
as_root mkdir -p "$SHARE/icons"
as_root cp -r data/icons/svg "$SHARE/icons/"
for theme in data/themes/*/; do
    theme=${theme%/}
    as_root mkdir -p "$SHARE/themes/${theme##*/}"
    as_root cp -r "$theme/icons" "$SHARE/themes/${theme##*/}/"
done
# The login password unlocks Olo's keyring (olo-login's PAM service names it).
as_root install -D -m 755 target/release/libpam_olo_keyring.so "$PAM_LIB/pam_olo_keyring.so"
for service in olo-login olo-login-greeter; do
    as_root install -D -m 644 "$PAM_DIR/$service" "/etc/pam.d/$service"
done
# (Only the password logs in now: it opens the keyring.)
as_root rm -f /etc/pam.d/olo-login-face /etc/pam.d/olo-login-fingerprint
as_root install -D -m 644 data/sysusers/olo-greeter.conf /etc/sysusers.d/olo-greeter.conf
as_root install -D -m 644 data/tmpfiles/olo-greeter.conf /etc/tmpfiles.d/olo-greeter.conf
as_root systemd-sysusers /etc/sysusers.d/olo-greeter.conf
as_root systemd-tmpfiles --create /etc/tmpfiles.d/olo-greeter.conf
# A display manager to SELinux, as GDM is: olo-login runs as xdm_t (from
# which the person's session may start, through the system's olo-session),
# its folders the display manager's (Olo Setup's plan.rs has the same).
if [ -e /sys/fs/selinux/enforce ] && command -v semanage >/dev/null; then
    for rule in "xdm_exec_t /usr/local/libexec/olo/olo-login" "xdm_var_run_t /run/olo-login(/.*)?" "xdm_var_lib_t /var/lib/olo-greeter(/.*)?"; do
        kind=${rule%% *}; path=${rule#* }
        as_root semanage fcontext -a -t "$kind" "$path" 2>/dev/null || as_root semanage fcontext -m -t "$kind" "$path"
    done
    as_root restorecon -R "$LIBEXEC" /run/olo-login /var/lib/olo-greeter
fi
as_root install -D -m 644 data/systemd/olo-login.service /etc/systemd/system/olo-login.service
as_root systemctl daemon-reload
echo "Olo's login screen is installed (not switched to)."

if [ "${1:-}" = --switch ]; then
    current=$(readlink /etc/systemd/system/display-manager.service 2>/dev/null || :)
    case "${current##*/}" in
    gdm.service|sddm.service)
        echo "${current##*/}" | as_root install -D -m 644 /dev/stdin "$REPLACED"
        as_root systemctl disable "${current##*/}"
        ;;
    ""|olo-login.service) ;;
    *)
        echo "Olo can only switch back to GDM or SDDM. The current login screen stays enabled." >&2
        exit 1
        ;;
    esac
    as_root systemctl enable olo-login.service
    echo "Olo's login screen starts from the next start; tools/install-login.sh --revert goes back."
fi
