# libghostty-vt

Vendored C headers and prebuilt static archive of Ghostty's `libghostty-vt`
library (MIT license; see `LICENSE`), used by `crates/rex-vt` (`olo-rex-vt`)
for lossless Ghostty `GHOSTSNP` incremental snapshot decoding, VT emulation,
Kitty graphics protocol, search, selection, and key/mouse encoding in Olo Rex.

- **Upstream:** https://github.com/ghostty-org/ghostty
- **Commit:** `6d244209978e599277904ff3ced7b8a2ebcc528d` (`libghostty-vt` `1.0.2-dev`)
- **Compiler:** Zig `0.17.1`
- **Build flags:** `-Dcpu=baseline -Demit-lib-vt=true -Doptimize=ReleaseFast -Dstrip=true` (SIMD enabled)
- **Runtime link dependencies:** `libc`, `libm` only (fully self-contained static archive).

To rebuild `lib/<arch>-linux-gnu/libghostty-vt.a` (or build for `aarch64`), run:

```bash
tools/build-ghostty-vt.sh
```

Keep `-Dcpu=baseline` even when building for the host. Otherwise Zig can
use the builder's AVX2 instructions in ordinary terminal code. Highway,
simdutf and Wuffs still select faster paths at runtime. For x86-64 Linux
the script uses `llvm-objcopy` to remove debug paths and `objdump` to
check the archive before installing it.
Set `OBJDUMP` to a compatible disassembler when cross-compiling.

`lib/x86_64-linux-musl` and `lib/aarch64-linux-musl` hold the same library
built for musl: what a program built static links (Olo Agent Armada's
daemon for hosts, `crates/armadad-carried`), which runs on any Linux of
its machine. Built from any Linux x86_64 computer:

```bash
tools/build-ghostty-vt.sh --target x86_64-linux-musl
tools/build-ghostty-vt.sh --target aarch64-linux-musl
```

(Zig fetches the library's own dependencies itself: behind a proxy that
refuses it, `env -u HTTPS_PROXY -u https_proxy tools/build-ghostty-vt.sh …`.)
