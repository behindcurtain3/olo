#!/bin/bash
# Rebuild vendor/ghostty-vt/lib/<target>/libghostty-vt.a and headers
# from the pinned upstream Ghostty commit using the pinned Zig toolchain.
# Supports optional `--target x86_64-linux-gnu|aarch64-linux-gnu|aarch64-macos`,
# and `x86_64-linux-musl|aarch64-linux-musl`: what a program built static for
# any Linux of its machine links (Olo Agent Armada's daemon for hosts).
set -euo pipefail
cd "$(dirname "$0")/.."

ZIG_VERSION="0.17.1"
GHOSTTY_COMMIT="6d244209978e599277904ff3ced7b8a2ebcc528d"

HOST_OS="$(uname -s)"
HOST_ARCH="$(uname -m)"
TARGET_DIR=""
if [ "${1:-}" = "--target" ] && [ -n "${2:-}" ]; then
    TARGET_DIR="$2"
fi

case "${HOST_OS}:${HOST_ARCH}" in
    Linux:x86_64)
        ZIG_HOST="x86_64-linux"
        ZIG_SHA256="3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a"
        : "${TARGET_DIR:=x86_64-linux-gnu}"
        ;;
    Linux:aarch64)
        ZIG_HOST="aarch64-linux"
        ZIG_SHA256="a1546d5646eb184437918d6635ca6b762a0e889eac09cef720ee7a1ed3fe7795"
        : "${TARGET_DIR:=aarch64-linux-gnu}"
        ;;
    Darwin:arm64)
        ZIG_HOST="aarch64-macos"
        ZIG_SHA256=""
        : "${TARGET_DIR:=aarch64-macos}"
        ;;
    *)
        echo "Unsupported host: ${HOST_OS}:${HOST_ARCH}" >&2
        exit 1
        ;;
esac

case "$TARGET_DIR" in
    x86_64-linux-gnu) ZIG_TARGET="x86_64-linux-gnu" ;;
    aarch64-linux-gnu) ZIG_TARGET="aarch64-linux-gnu" ;;
    x86_64-linux-musl) ZIG_TARGET="x86_64-linux-musl" ;;
    aarch64-linux-musl) ZIG_TARGET="aarch64-linux-musl" ;;
    aarch64-macos) ZIG_TARGET="aarch64-macos" ;;
    x86_64-macos) ZIG_TARGET="x86_64-macos" ;;
    *)
        echo "Unsupported target: $TARGET_DIR" >&2
        exit 1
        ;;
esac

WORK="$(mktemp -d "${TMPDIR:-/var/tmp}/olo-build-ghostty-vt.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

echo "Downloading Zig ${ZIG_VERSION} (${ZIG_HOST})..."
ZIG_TAR="$WORK/zig.tar.xz"
curl -fsSL "https://ziglang.org/download/${ZIG_VERSION}/zig-${ZIG_HOST}-${ZIG_VERSION}.tar.xz" -o "$ZIG_TAR"
if [ -n "$ZIG_SHA256" ] && command -v sha256sum >/dev/null 2>&1; then
    echo "${ZIG_SHA256}  ${ZIG_TAR}" | sha256sum -c -
fi
mkdir -p "$WORK/zig"
tar -xf "$ZIG_TAR" -C "$WORK/zig" --strip-components=1
ZIG="$WORK/zig/zig"

echo "Fetching Ghostty ${GHOSTTY_COMMIT}..."
mkdir -p "$WORK/ghostty"
git -C "$WORK/ghostty" init -q
git -C "$WORK/ghostty" remote add origin https://github.com/ghostty-org/ghostty.git
git -C "$WORK/ghostty" fetch -q --depth 1 origin "$GHOSTTY_COMMIT"
git -C "$WORK/ghostty" checkout -q FETCH_HEAD

echo "Building libghostty-vt.a for ${ZIG_TARGET} (ReleaseFast, SIMD, stripped)..."
(
    cd "$WORK/ghostty"
    # Zig records the path to compiler_rt.o in the archive.
    export ZIG_GLOBAL_CACHE_DIR=.zig-cache/global
    # Even with an explicit target, Zig can use the build machine's CPU.
    # Leave faster instructions to libraries that select them at runtime.
    "$ZIG" build \
        -Dtarget="$ZIG_TARGET" \
        -Dcpu=baseline \
        -Demit-lib-vt=true \
        -Doptimize=ReleaseFast \
        -Dstrip=true \
        --prefix "$WORK/out"
)

if [[ "$ZIG_TARGET" == x86_64-linux-* ]]; then
    # Ghostty's strip option leaves build paths in its dependencies' debug sections.
    llvm-objcopy --strip-debug "$WORK/out/lib/libghostty-vt.a"
    # Check the archive before replacing the vendored copy. Highway needs
    # both versions even if this machine can run the faster one (#117).
    LC_ALL=C "${OBJDUMP:-objdump}" -d -C --no-show-raw-insn "$WORK/out/lib/libghostty-vt.a" | awk '
        /^[[:xdigit:]]+ <.*>:/ {
            symbol = $0
            if (/ghostty::N_SSE2::IndexOf\(/) baseline = 1
            if (/ghostty::N_AVX2::IndexOf\(/) fast = 1
            dispatched = /::N_AVX[23]|simdutf::(icelake|haswell)::|wuffs_.*_(x86_avx2|bmi2)>/
        }
        # objdump also calls the backwards-compatible REP BSF encoding tzcnt.
        /^[[:space:]]*[[:xdigit:]]+:/ && !dispatched && $2 ~ /^(v[a-z0-9]+|andn|bextr|blsi|blsmsk|blsr|bzhi|mulx|pdep|pext|rorx|sarx|shlx|shrx|lzcnt)[lq]?$/ {
            if (++bad <= 5) print symbol, $0
        }
        END {
            if (!baseline || !fast) print "Missing SSE2 or AVX2 IndexOf implementation"
            if (bad) print bad, "instructions outside runtime-selected functions"
            if (bad || !baseline || !fast) exit 1
        }
    ' >&2
fi

mkdir -p "vendor/ghostty-vt/include" "vendor/ghostty-vt/lib/${TARGET_DIR}"
rm -rf vendor/ghostty-vt/include/ghostty
cp -r "$WORK/out/include/ghostty" vendor/ghostty-vt/include/
cp "$WORK/out/lib/libghostty-vt.a" "vendor/ghostty-vt/lib/${TARGET_DIR}/libghostty-vt.a"
cp "$WORK/ghostty/LICENSE" vendor/ghostty-vt/LICENSE

echo "Installed vendor/ghostty-vt/lib/${TARGET_DIR}/libghostty-vt.a ($(du -h "vendor/ghostty-vt/lib/${TARGET_DIR}/libghostty-vt.a" | cut -f1))"
