#!/bin/bash
# Set up Olo on a Fedora machine (Fedora 44 or 45, x86_64 or aarch64;
# Workstation, or an atomic desktop such as Silverblue or Aurora), or on
# Arch Linux and the systems made from it (CachyOS, EndeavourOS), from a
# fresh clone:
#
#   git clone https://github.com/benmyles/olo && cd olo && tools/setup.sh
#
# Run it as yourself; it asks for sudo when it needs root. It says what
# machine it's on (Fedora's version, the processor, memory, graphics and
# login screen), installs what Olo needs (the compilers and libraries it
# builds with, a recent Rust through rustup, Git LFS and the files it
# keeps, the drivers and services a session uses, the dev tools' Python
# imaging), builds it, puts it on the login screen's session menu (GDM's
# or SDDM's) and installs its udev rules (tools/install-session.sh), then
# says what's left. Safe to run again: each step only does what isn't
# done yet. `--check` only reports.
#
# On an atomic Fedora (with `toolbox`), Olo is built in a toolbox of its
# own (olo-fedora-<release>), which gets the compilers, the libraries'
# headers and the dev tools: the computer itself only has layered what
# Olo needs to run (apps/doctor/src/needs.rs and tools/needs.txt's `run`
# section). `--toolbox[=NAME]` builds in one elsewhere too; `--no-toolbox`
# layers everything with rpm-ostree instead, as before.
#
# On Arch, what tools/needs.txt lists is installed with pacman by Arch's
# names (tools/needs-arch.txt), and Olo is built on the computer itself.
#
# On Debian (13 "trixie" and newer) and the systems made from it, it is
# installed with apt by Debian's names (tools/needs-debian.txt); rustup
# is Debian's package, and zig, which Debian doesn't have, is the pinned
# release tools/build-ghostty-vt.sh builds with, in ~/.local.
set -euo pipefail
cd "$(dirname "$0")/.."
CHECK=0
MISSING_ONLY=0
TOOLBOX_WANTED=auto
TOOLBOX_NAME=""
MISSING_SECTIONS=()
for arg in "$@"; do
    case $arg in
        --check) CHECK=1 ;;
        --toolbox) TOOLBOX_WANTED=yes ;;
        --toolbox=*) TOOLBOX_WANTED=yes TOOLBOX_NAME=${arg#--toolbox=} ;;
        --no-toolbox) TOOLBOX_WANTED=no ;;
        # (Inside the toolbox, for the computer's setup.sh: what of
        # tools/needs.txt (its sections named after it, or all) is
        # missing there, one package a line.)
        --missing) MISSING_ONLY=1 ;;
        build | run | session | dev) [ $MISSING_ONLY = 1 ] && MISSING_SECTIONS+=("$arg") || { echo "usage: tools/setup.sh [--check] [--toolbox[=NAME] | --no-toolbox]" >&2; exit 2; } ;;
        *) echo "usage: tools/setup.sh [--check] [--toolbox[=NAME] | --no-toolbox]" >&2; exit 2 ;;
    esac
done

STEPS=7
step=0
bold=$(tput bold 2>/dev/null || true)
plain=$(tput sgr0 2>/dev/null || true)
say() { step=$((step + 1)); echo; echo "${bold}[$step/$STEPS] $*${plain}"; }
ok() { echo "  ✓ $*"; }
todo() { echo "  • $*"; }
fail() { echo "  ✗ $*" >&2; exit 1; }

# What Olo needs, each as a check and the package that provides it: the
# one list, tools/needs.txt (what each is for is said there; the dev
# server's skill and a release made in a machine read it too).
# Each one's section (`#@ build`, `#@ run`, `#@ dev`) beside it.
NEEDS=()
SECTIONS=()
section=build
while IFS= read -r line; do
    case $line in
        "#@ "*) section=${line#"#@ "}; continue ;;
    esac
    [[ $line =~ ^[[:space:]]*(#|$) ]] && continue
    NEEDS+=("$line")
    SECTIONS+=("$section")
done < tools/needs.txt
[ ${#NEEDS[@]} -gt 0 ] || { echo "tools/needs.txt lists nothing" >&2; exit 1; }
# The toolbox query below also needs the host distribution's names.
. /etc/os-release
case " ${ID:-} ${ID_LIKE:-} " in
    *" arch "*) FAMILY=arch ;;
    *" debian "*) FAMILY=debian ;;
    *) FAMILY=fedora ;;
esac
# Off Fedora, the family's package for each check, and its own check where
# it keeps the file elsewhere (tools/needs-arch.txt, tools/needs-debian.txt).
declare -A DISTRO_PACKAGE DISTRO_CHECK
if [ $FAMILY != fedora ]; then
    while read -r check package distro_check; do
        DISTRO_PACKAGE[$check]=$package
        DISTRO_CHECK[$check]=${distro_check:-$check}
    done < <(grep -Ev '^[[:space:]]*(#|$)' "tools/needs-$FAMILY.txt")
fi
have_it() {
    local what=${1#*:}
    case $1 in
        cmd:*) command -v "$what" > /dev/null 2>&1 ;;
        file:*) [ -e "$what" ] ;;
        lib:*) compgen -G "/usr/lib64/$what*" > /dev/null || compgen -G "/usr/lib/$what*" > /dev/null || compgen -G "/usr/lib/*-linux-gnu/$what*" > /dev/null ;;
        pc:*) command -v pkg-config > /dev/null 2>&1 && pkg-config --exists "$what" ;;
        glob:*) compgen -G "$what" > /dev/null ;;
        py:*) /usr/bin/python3 -c "import $what" > /dev/null 2>&1 ;;
        font:*) fc-list "${what//_/ }" family 2>/dev/null | grep -q . ;;
    esac
}
# The packages missing here for what tools/needs.txt lists in the
# sections named (all when none are).
missing_here() {
    local i check package
    for i in "${!NEEDS[@]}"; do
        [ $# = 0 ] || [[ " $* " == *" ${SECTIONS[$i]} "* ]] || continue
        read -r check package <<< "${NEEDS[$i]}"
        if [ $FAMILY != fedora ]; then
            package=${DISTRO_PACKAGE[$check]}
            check=${DISTRO_CHECK[$check]}
        fi
        have_it "$check" && continue
        # (`-`: none of the family's; setup.sh installs it its own way.)
        [ "$package" = - ] && continue
        echo "${package:-pkgconfig(${check#pc:})}"
    done | awk '!seen[$0]++'
    # (Off Fedora one package can answer several checks: each asked for once.)
}
if [ $MISSING_ONLY = 1 ]; then
    missing_here ${MISSING_SECTIONS[@]+"${MISSING_SECTIONS[@]}"}
    exit 0
fi
# Never in a container (a toolbox included), whatever the flags: Olo is
# installed on the computer itself, which builds in its toolbox by itself.
if [ -e /run/.containerenv ]; then
    echo "tools/setup.sh: this is a container: run it on the computer itself (it builds in a toolbox there by itself)" >&2
    exit 1
fi

say "This machine"
[ "$(id -u)" = 0 ] && fail "run this as yourself, not root (it uses sudo when it must)"
case " ${ID:-} ${ID_LIKE:-} " in
    *" fedora "*) ok "${PRETTY_NAME:-Fedora} on $(uname -m)" ;;
    *" arch "*) ok "${PRETTY_NAME:-Arch Linux} on $(uname -m)" ;;
    *" debian "*) ok "${PRETTY_NAME:-Debian} on $(uname -m)" ;;
    *) fail "Olo is set up for Fedora, Arch Linux and Debian; this is ${PRETTY_NAME:-unknown}" ;;
esac
if [ $FAMILY != fedora ]; then
    for need in "${NEEDS[@]}"; do
        read -r check _ <<< "$need"
        [ -n "${DISTRO_PACKAGE[$check]:-}" ] || fail "tools/needs-$FAMILY.txt has no package for $check (tools/needs.txt's): add it there"
    done
fi
case $(uname -m) in
    x86_64 | aarch64) ;;
    *) fail "Olo builds for x86_64 and aarch64; this is $(uname -m)" ;;
esac
# (A remix numbers its releases as Fedora does; Arch has none, as it
# updates continuously.)
release=${VERSION_ID:-}
release=${release%%.*}
if [ $FAMILY = fedora ] && [[ $release =~ ^[0-9]+$ ]] && [ "$release" -lt 44 ]; then
    todo "Fedora $release is older than Olo is set up for (44 and 45): its libraries may be too old to build it"
fi
if [ $FAMILY = debian ] && [ "${ID:-}" = debian ] && [[ $release =~ ^[0-9]+$ ]] && [ "$release" -lt 13 ]; then
    todo "Debian $release is older than Olo is set up for (13 and newer): its libraries may be too old to build it"
fi
cpu=$(grep -m1 '^model name' /proc/cpuinfo 2> /dev/null | cut -d: -f2- | sed 's/^ *//' || true)
memory=$(awk '/^MemTotal:/ { printf "%.0f", $2 / 1048576 }' /proc/meminfo)
ok "$(nproc) cores${cpu:+ ($cpu)}, $memory GB of memory, $(df -h --output=avail . | tail -1 | tr -d ' ') free for the build"
# The login screen Olo's entry goes on.
greeter=$(basename "$(readlink -f /etc/systemd/system/display-manager.service 2> /dev/null)" .service)
case $greeter in
    gdm | sddm) ok "login screen: ${greeter^^}" ;;
    "" | display-manager) todo "no login screen is enabled: Olo is started from GDM's or SDDM's session menu" ;;
    *) todo "login screen: $greeter (Olo's entry is for GDM and SDDM, in /usr/share/wayland-sessions)" ;;
esac
ATOMIC=0
if [ -e /run/ostree-booted ]; then
    ATOMIC=1
fi
# Where Olo is built: here, or in a toolbox (the computer then layers
# only what Olo needs to run).
TOOLBOX=""
# (A toolbox is Fedora's: on Arch and Debian, Olo is built on the computer.)
[ $FAMILY != fedora ] && [ "$TOOLBOX_WANTED" = yes ] && fail "--toolbox builds in a Fedora toolbox, on Fedora only"
if [ "$TOOLBOX_WANTED" = yes ] || { [ "$TOOLBOX_WANTED" = auto ] && [ $ATOMIC = 1 ] && command -v toolbox > /dev/null 2>&1; }; then
    command -v toolbox > /dev/null 2>&1 || fail "--toolbox needs toolbox (dnf install toolbox)"
    [[ $release =~ ^[0-9]+$ ]] || fail "Fedora's release isn't known here (VERSION_ID: ${VERSION_ID:-}), so neither is the toolbox's"
    TOOLBOX=${TOOLBOX_NAME:-olo-fedora-$release}
fi
if [ -n "$TOOLBOX" ]; then
    ok "built in the toolbox $TOOLBOX (the compilers and dev tools there; this computer gets what Olo runs with)"
elif [ $ATOMIC = 1 ] && [ "$TOOLBOX_WANTED" = no ]; then
    ok "an atomic system: everything is layered with rpm-ostree (--no-toolbox)"
elif [ $ATOMIC = 1 ]; then
    todo "an atomic system without toolbox: everything Olo builds with is layered with rpm-ostree too (with toolbox, it would go in a toolbox)"
fi
# A command where Olo is built: in the toolbox, with rustup's tools
# first, or here.
in_build() {
    if [ -n "$TOOLBOX" ]; then
        toolbox run -c "$TOOLBOX" env PATH="$HOME/.cargo/bin:$HOME/.local/bin:/usr/local/bin:/usr/bin:/bin" "$@"
    else
        "$@"
    fi
}
toolbox_there() { podman container exists "$TOOLBOX" 2> /dev/null; }
toolbox_running() { [ "$(podman container inspect -f '{{.State.Running}}' "$TOOLBOX" 2> /dev/null)" = true ]; }
# Whether in_build may run now: always without a toolbox; with one, once
# it's there, and under --check only while it runs (--check only reports:
# it never starts a stopped toolbox, nor makes one).
build_ready() {
    [ -z "$TOOLBOX" ] && return 0
    toolbox_there || return 1
    [ $CHECK = 0 ] || toolbox_running
}
# What --check says of a toolbox it didn't look into.
not_looked() {
    if ! toolbox_there; then
        todo "$1: not looked at (no toolbox $TOOLBOX yet)"
    else
        todo "$1: not looked at (the toolbox $TOOLBOX is stopped, and --check leaves it so)"
    fi
}
if [ -d /sys/class/drm ]; then
    for card in /sys/class/drm/card[0-9]*; do
        [ -e "$card/device/driver" ] || continue
        case "$card" in *-*) continue ;; esac
        driver=$(basename "$(readlink -f "$card/device/driver")")
        boot=""
        [ "$(cat "$card/device/boot_vga" 2>/dev/null)" = 1 ] && boot=" (boot GPU: Olo draws with it)"
        ok "graphics: $(basename "$card") $driver$boot"
        if [ "$driver" = nvidia ] && [ "$(cat /sys/module/nvidia_drm/parameters/modeset 2>/dev/null)" != Y ]; then
            todo "NVIDIA's driver needs kernel mode setting: add nvidia-drm.modeset=1 to the kernel command line"
        fi
    done
fi

say "Packages"
if [ -n "$TOOLBOX" ]; then
    # The toolbox: everything tools/needs.txt lists.
    if ! toolbox_there; then
        if [ $CHECK = 1 ]; then
            todo "no toolbox $TOOLBOX yet (toolbox create --release $release $TOOLBOX)"
        else
            echo "  making the toolbox $TOOLBOX (Fedora $release)"
            toolbox create -y --release "$release" "$TOOLBOX"
        fi
    fi
    if ! build_ready; then
        toolbox_there && not_looked "what the toolbox has"
    elif ! probe=$(in_build bash tools/setup.sh --missing build run dev); then
        if [ $CHECK = 1 ]; then
            todo "couldn't look into the toolbox $TOOLBOX (toolbox run failed, above)"
        else
            fail "couldn't look into the toolbox $TOOLBOX (toolbox run failed, above): try toolbox enter $TOOLBOX"
        fi
    else
        missing=()
        [ -z "$probe" ] || mapfile -t missing <<< "$probe"
        if [ ${#missing[@]} = 0 ]; then
            ok "the toolbox $TOOLBOX has all ${#NEEDS[@]} things it needs to build"
        elif [ $CHECK = 1 ]; then
            todo "missing in the toolbox $TOOLBOX: ${missing[*]}"
        else
            echo "  installing ${#missing[@]} packages in the toolbox $TOOLBOX: ${missing[*]}"
            in_build sudo dnf install -y "${missing[@]}"
            ok "installed in the toolbox"
        fi
    fi
    # The computer: what Olo runs with (the Installer's list, Olo
    # Doctor's: apps/doctor/src/needs.rs) and tools/needs.txt's `run`.
    mapfile -t runtime < <(sed -n '/^pub const PACKAGES/,/^];/s/^[[:space:]]*"\([^"]*\)",.*/\1/p' apps/doctor/src/needs.rs)
    [ ${#runtime[@]} -gt 0 ] || fail "apps/doctor/src/needs.rs's PACKAGES couldn't be read"
    missing=()
    for package in "${runtime[@]}"; do
        rpm -q --whatprovides "$package" > /dev/null 2>&1 || missing+=("$package")
    done
    mapfile -t -O ${#missing[@]} missing < <(missing_here run session)
    # Git LFS here too: the clone's .git/config names its filter (Git
    # LFS's step, below), so without it git fails in the clone on this
    # computer, where it is used outside the toolbox.
    command -v git-lfs > /dev/null 2>&1 || missing+=(git-lfs)
    if [ ${#missing[@]} = 0 ]; then
        ok "this computer has all Olo runs with (and Git LFS, for the clone)"
    elif [ $CHECK = 1 ]; then
        todo "missing on this computer, to run Olo: ${missing[*]}"
    elif [ $ATOMIC = 1 ]; then
        echo "  layering ${#missing[@]} packages Olo runs with: ${missing[*]}"
        sudo rpm-ostree install --idempotent --allow-inactive "${missing[@]}"
        echo
        echo "Restart into the new deployment, then run tools/setup.sh again."
        exit 0
    else
        echo "  installing ${#missing[@]} packages Olo runs with: ${missing[*]}"
        sudo dnf install -y "${missing[@]}"
        ok "installed"
    fi
else
    mapfile -t missing < <(missing_here)
    if [ ${#missing[@]} = 0 ]; then
        ok "all ${#NEEDS[@]} things it needs to build and run are there"
    elif [ $CHECK = 1 ]; then
        todo "missing: ${missing[*]}"
    elif [ $ATOMIC = 1 ]; then
        echo "  layering ${#missing[@]} packages: ${missing[*]}"
        sudo rpm-ostree install --idempotent --allow-inactive "${missing[@]}"
        echo
        echo "Restart into the new deployment, then run tools/setup.sh again."
        exit 0
    elif [ $FAMILY = arch ]; then
        echo "  installing ${#missing[@]} packages: ${missing[*]}"
        sudo pacman -S --needed --noconfirm "${missing[@]}"
        ok "installed"
    elif [ $FAMILY = debian ]; then
        echo "  installing ${#missing[@]} packages: ${missing[*]}"
        sudo apt-get update -q
        sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "${missing[@]}"
        ok "installed"
    else
        echo "  installing ${#missing[@]} packages: ${missing[*]}"
        sudo dnf install -y "${missing[@]}"
        ok "installed"
    fi
fi
# Zig, which Debian doesn't package (tools/needs-debian.txt's `-`): the
# release tools/build-ghostty-vt.sh pins, checked against its SHA-256, in
# ~/.local/lib/zig-VERSION with ~/.local/bin/zig beside Olo's programs.
if [ $FAMILY = debian ] && ! command -v zig > /dev/null 2>&1 && [ ! -x "$HOME/.local/bin/zig" ]; then
    ZIG_VERSION=$(sed -n 's/^ZIG_VERSION="\(.*\)"$/\1/p' tools/build-ghostty-vt.sh)
    ZIG_HOST=$(uname -m)-linux
    ZIG_SHA256=$(grep -A1 "ZIG_HOST=\"$ZIG_HOST\"" tools/build-ghostty-vt.sh | sed -n 's/.*ZIG_SHA256="\(.*\)"$/\1/p')
    if [ $CHECK = 1 ]; then
        todo "no zig yet (Zig $ZIG_VERSION from ziglang.org, in ~/.local)"
    else
        zig_dir=$HOME/.local/lib/zig-$ZIG_VERSION
        zig_tar=$(mktemp /var/tmp/olo-zig.XXXXXX.tar.xz)
        curl -fsSL "https://ziglang.org/download/$ZIG_VERSION/zig-$ZIG_HOST-$ZIG_VERSION.tar.xz" -o "$zig_tar"
        echo "$ZIG_SHA256  $zig_tar" | sha256sum -c --quiet - || fail "Zig $ZIG_VERSION's download didn't match its SHA-256"
        mkdir -p "$zig_dir" "$HOME/.local/bin"
        tar -xf "$zig_tar" -C "$zig_dir" --strip-components=1
        rm -f "$zig_tar"
        ln -sf "$zig_dir/zig" "$HOME/.local/bin/zig"
        ok "zig $ZIG_VERSION (ziglang.org, in ~/.local)"
    fi
fi
case :$PATH: in *:"$HOME/.local/bin":*) ;; *) export PATH=$HOME/.local/bin:$PATH ;; esac

say "Git LFS's files"
# A clone made without Git LFS has its pointers where the voice model,
# the themes' icons and the wallpapers go; the build would take them in.
lfs_pointer() { head -c 40 "$1" 2> /dev/null | grep -q '^version https://git-lfs'; }
MODEL=vendor/deep_filter/models/DeepFilterNet3_onnx.tar.gz
lfs_missing() {
    if build_ready && in_build sh -c 'command -v git-lfs' > /dev/null 2>&1; then
        # (Counted, not `grep -q`: with pipefail, grep leaving early
        # kills git-lfs with SIGPIPE, and the pipe says nothing's missing.)
        [ "$(in_build git lfs ls-files 2> /dev/null | grep -c '^[0-9a-f]* - ' || true)" != 0 ]
    else
        lfs_pointer "$MODEL"
    fi
}
if [ -s "$MODEL" ] && ! lfs_pointer "$MODEL" && ! lfs_missing; then
    if build_ready; then
        ok "all here ($(in_build git lfs ls-files 2> /dev/null | wc -l) files)"
    else
        ok "here (the voice model, at least)"
    fi
elif [ $CHECK = 1 ]; then
    todo "not fetched yet (git lfs install --local && git lfs pull)"
else
    in_build git lfs install --local > /dev/null
    in_build git lfs pull
    lfs_pointer "$MODEL" && fail "Git LFS's files didn't come: try git lfs pull"
    ok "fetched ($(in_build git lfs ls-files | wc -l) files)"
fi
# Ghostty's terminal library comes built in Git LFS for the targets
# vendor/ghostty-vt/lib has (Git LFS brings those, above); for another
# (aarch64 Fedora's, so far), tools/build-ghostty-vt.sh builds it from
# the pinned commit, which needs ziglang.org and GitHub.
VT_LIB=vendor/ghostty-vt/lib/$(uname -m)-linux-gnu/libghostty-vt.a
if [ -s "$VT_LIB" ] && ! lfs_pointer "$VT_LIB"; then
    :
elif git ls-files --error-unmatch "$VT_LIB" > /dev/null 2>&1; then
    [ $CHECK = 1 ] || fail "$VT_LIB didn't come from Git LFS: try git lfs pull"
elif [ $CHECK = 1 ]; then
    todo "no $VT_LIB yet (tools/build-ghostty-vt.sh builds it)"
else
    vt_log=$(mktemp /var/tmp/olo-ghostty-vt.XXXXXX.log)
    todo "building $VT_LIB with Zig (a few minutes; $vt_log)"
    in_build tools/build-ghostty-vt.sh > "$vt_log" 2>&1 ||
        fail "building $VT_LIB stopped (see $vt_log)"
    ok "built $VT_LIB (tools/build-ghostty-vt.sh)"
fi

say "Rust"
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
# The toolchain is rust-toolchain.toml's, a pinned nightly (for cargo's
# workspace-wide feature unification): rustup installs it, and runs it
# for every build in this tree. (A distribution's own rustc can't build
# Olo: it ignores the file.)
PINNED=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
# (Each looked for where Olo is built: in the toolbox, when there's one.)
build_has() { in_build sh -c "command -v $1" > /dev/null 2>&1; }
if ! build_ready; then
    not_looked "Rust $PINNED and jato"
elif build_has rustup && in_build rustup toolchain list | grep -q "^$PINNED"; then
    ok "rustc $(in_build rustc --version | awk '{print $2}') ($PINNED)"
elif [ $CHECK = 1 ]; then
    todo "needs Rust $PINNED through rustup (rust-toolchain.toml)"
else
    if ! build_has rustup && [ $FAMILY = arch ]; then
        # (Arch's rustup package is rustup itself, no rustup-init.)
        sudo pacman -S --needed --noconfirm rustup
    elif ! build_has rustup && [ $FAMILY = debian ]; then
        # (Debian's rustup package is rustup itself, as Arch's.)
        sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends rustup
    elif ! build_has rustup; then
        build_has rustup-init || in_build sudo dnf install -y rustup
        in_build rustup-init -y --profile minimal --default-toolchain none --no-modify-path
        [ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
    fi
    # (No toolchain named: the one rust-toolchain.toml pins, with its
    # components. rustup lives in ~/.cargo, which a toolbox shares.)
    # (Before rustup 1.28, Debian 13's, `toolchain install` takes no file:
    # there `rustup show` installs the file's toolchain by itself.)
    in_build rustup toolchain install 2> /dev/null || in_build rustup show > /dev/null
    ok "rustc $(in_build rustc --version | awk '{print $2}') ($PINNED, rustup, in ~/.cargo)"
fi
# Jato caches whole Cargo builds, scripts and tests (and shares rust-analyzer
# across worktrees). Check/bootstrap it before the first build below so the
# installer uses it when present, then verify both shim and backend.
shim_ready() {
    local out
    out=$(in_build jato rust-analyzer shim status 2>/dev/null || true)
    printf '%s\n' "$out" | grep -qE '^Shim[[:space:]]+active at ' && ! printf '%s\n' "$out" | grep -qE '^Backend[[:space:]]+unavailable'
}
if ! build_ready; then
    :
elif ! build_has jato && [ $CHECK = 0 ] && [ -f "$HOME/src/jato/Cargo.toml" ]; then
    in_build cargo install --locked --path "$HOME/src/jato" > /dev/null || todo "jato install from ~/src/jato failed; building with cargo"
fi
if ! build_ready; then
    :
elif build_has jato; then
    ok "$(in_build jato --version) (build & test cache)"
    if shim_ready; then
        ok "jato rust-analyzer shim active"
    elif [ $CHECK = 1 ]; then
        ra_status=$(in_build jato rust-analyzer shim status 2>/dev/null || true)
        if printf '%s\n' "$ra_status" | grep -qE '^Backend[[:space:]]+unavailable'; then
            todo "jato rust-analyzer backend unavailable (run \`rustup component add rust-analyzer\` then \`jato rust-analyzer shim install\`)"
        else
            todo "jato rust-analyzer shim isn't installed yet (jato rust-analyzer shim install)"
        fi
    else
        ra_status=$(in_build jato rust-analyzer shim status 2>/dev/null || true)
        if printf '%s\n' "$ra_status" | grep -qE '^Backend[[:space:]]+unavailable'; then
            in_build rustup component add rust-analyzer > /dev/null 2>&1 || true
        fi
        ra_out=$(in_build jato rust-analyzer shim install 2>&1 || true)
        if shim_ready; then
            ok "jato rust-analyzer shim active"
        else
            ra_note=$(printf '%s\n' "$ra_out" | tail -n 1)
            todo "jato rust-analyzer shim isn't ready yet${ra_note:+ ($ra_note)}; run \`jato rust-analyzer shim install\` by hand"
        fi
    fi
else
    todo "jato isn't installed yet (install from ~/src/jato with \`cargo install --locked --path ~/src/jato\` for whole-build & test caching)"
fi

say "Building and installing"
if [ $CHECK = 1 ]; then
    if [ -x "$HOME/.local/bin/olo-session" ]; then ok "installed in ~/.local/bin"; else todo "not built and installed yet"; fi
else
    # (The live layout lint is left to the hooks, which run it on every
    # commit and push: on a machine being set up it's the login screen's
    # entry that matters, which comes last.)
    OLO_SKIP_UI_LINT=1 OLO_TOOLBOX=$TOOLBOX tools/install-session.sh ||
        fail "building or installing stopped (see above), so Olo isn't on the login screen yet: fix that and run tools/setup.sh again"
    ok "built, and installed in ~/.local/bin"
fi
# Builds leave the last build's artifacts behind under target/ (hundreds
# of GB in a week): a daily sweep keeps only what a recent build used.
if systemctl --user is-enabled olo-sweep.timer > /dev/null 2>&1; then
    ok "target/ swept daily (olo-sweep.timer)"
elif [ $CHECK = 1 ]; then
    todo "no daily sweep of target/ yet (tools/dev/sweep --install)"
else
    tools/dev/sweep --install > /dev/null
    ok "target/ swept daily (olo-sweep.timer)"
fi
# Every commit formats what it changes and lints the UI, every push lints
# the apps it changed live (tools/hooks).
if [ -L "$(git rev-parse --git-path hooks)/pre-commit" ]; then
    ok "commits formatted and their UI linted (tools/hooks)"
elif [ $CHECK = 1 ]; then
    todo "no formatting and layout lint on commits yet (tools/hooks/install)"
else
    tools/hooks/install > /dev/null
    ok "commits formatted and their UI linted (tools/hooks)"
fi
# kache caches rustc's outputs (~/.cargo/config.toml names it as the
# wrapper when configured); its login service keeps the cache under its size.
if command -v kache > /dev/null 2>&1; then
    if kache daemon --json 2>/dev/null | grep -q '"service": *"installed"' || systemctl --user is-enabled kache.service > /dev/null 2>&1; then
        ok "kache's daemon runs at login"
    elif [ $CHECK = 1 ]; then
        todo "kache's daemon isn't a login service yet (kache daemon install)"
    else
        kache daemon install > /dev/null 2>&1 && ok "kache's daemon runs at login" || todo "kache daemon install failed; run it by hand"
    fi
fi

say "Login screen"
# Where the entry is (tools/install-session.sh: /usr/share's, where GDM
# and SDDM always look; an atomic system's in /usr/local/share), and
# whether the login screen reads that place: GDM reads /usr/local/share's
# only when its XDG_DATA_DIRS names it (systemd's environment, as a
# Flatpak's generator makes it).
entry=""
for dir in /usr/share/wayland-sessions /usr/local/share/wayland-sessions; do
    [ -f "$dir/olo.desktop" ] && entry=$dir/olo.desktop && break
done
case $greeter in gdm | sddm) on="${greeter^^}'s" ;; *) on="the" ;; esac
data_dirs=$(systemctl show-environment 2> /dev/null | sed -n 's/^XDG_DATA_DIRS=//p')
data_dirs=${data_dirs:-/usr/local/share:/usr/share}
if [ -z "$entry" ]; then
    todo "not on the session menu yet (no olo.desktop in /usr/share/wayland-sessions or /usr/local/share/wayland-sessions)"
elif exec_of=$(grep -m1 '^Exec=' "$entry" | cut -d= -f2) && [ ! -x "$exec_of" ]; then
    todo "$entry starts $exec_of, which isn't there: run tools/install-session.sh"
elif [ "$greeter" = gdm ] && [ "${entry#/usr/local/}" != "$entry" ] && [[ ":$data_dirs:" != *":/usr/local/share:"* && ":$data_dirs:" != *":/usr/local/share/:"* ]]; then
    todo "$entry is where GDM doesn't look here (its XDG_DATA_DIRS: $data_dirs): run tools/install-session.sh, which puts it in /usr/share/wayland-sessions"
else
    ok "Olo is on $on session menu ($entry, starting $exec_of)"
fi
if [ -f /etc/udev/rules.d/70-olo-displays.rules ]; then
    ok "display brightness rules installed"
else
    todo "display brightness rules not installed"
fi

say "Sign-in and unlocking"
if command -v fprintd-list > /dev/null 2>&1 && fprintd-list "$(id -un)" 2>/dev/null | grep -q 'finger'; then
    ok "fingerprints enrolled: the lock screen takes them"
else
    todo "no fingerprints enrolled: Preferences ▸ Touch ID enrols them once you're in"
fi
echo
if [ $CHECK = 1 ]; then
    echo "Checked only; run without --check to set up."
else
    case $greeter in
        gdm) echo "${bold}Done.${plain} Log out; on the login screen pick yourself, choose Olo Desktop with the gear at the bottom right, and sign in." ;;
        sddm) echo "${bold}Done.${plain} Log out; on the login screen choose Olo Desktop from the session menu at the bottom left, and sign in." ;;
        *) echo "${bold}Done.${plain} Log out, choose Olo Desktop on the login screen, and sign in." ;;
    esac
    echo "Later builds: Deskbar's green arrow installs them (or tools/install-session.sh)."
fi
