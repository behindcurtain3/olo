# PipeWire and pasta fixes for system packages

These patches address three messages that can appear in a desktop journal.
PipeWire handles capture and network audio. The passt package supplies
pasta, which can forward connections for rootless containers. The Olo
installer leaves those packages alone. To use a fix on a desktop, the
system package needs to be rebuilt and updated by its maintainer.

## What the warnings mean

| Message | What the test reproduced | What the patch changes |
| --- | --- | --- |
| Pulse capture reports two underruns with the same read index and zero available bytes | Three buffers arrived before the first completion. It sent all 48 bytes. The next two callbacks saw an empty ring at index 162109440. | [Pulse capture](pipewire/0001-pulse-capture.patch) finishes accounting for a positive write that was already drained. An empty input buffer, negative availability and overrun recovery still report problems. |
| RAOP warns that 250 ms is not a multiple of 7.981859 ms | At 44.1 kHz the sink asked for 11,025 frames. RTP chose packets of 352 frames and rounded the request down to 31 packets. | [RAOP latency](pipewire/0002-raop-latency.patch) computes the default in whole packets after RTP selects their size. The effective buffer stays at 10,912 frames. Explicit user settings retain their diagnostics. |
| A spliced TCP connection reports a broken pipe or a disconnected endpoint | A reset and data or a half-close on the other socket arrived in one event batch. Removing the sockets from epoll left the second event in that batch. Its handler attempted another splice or shutdown. | [Splice close](passt/0001-splice-close.patch) skips a flow already closing. A reset confirmed during I/O follows the existing debug path for peer resets. Unexplained failures remain errors. |

A client name in a capture warning identifies the stream. It cannot
establish whether sound was lost. The TCP messages alone also cannot
identify which program disconnected or why. A peer reset still ends
that connection.

## Reproduce on Linux

Use the upstream source archives inside these Fedora 44 source RPMs.
Extract each RPM in its own empty directory with `rpm2cpio` and `cpio`.
Keep the tar files intact. The checks below verify their hashes before
extracting or building anything.

- [pipewire-1.6.11-1.fc44.src.rpm](https://kojipkgs.fedoraproject.org/packages/pipewire/1.6.11/1.fc44/src/pipewire-1.6.11-1.fc44.src.rpm)
- [passt-0^20261002.gcba3570-1.fc44.src.rpm](https://kojipkgs.fedoraproject.org/packages/passt/0%5E20261002.gcba3570/1.fc44/src/passt-0%5E20261002.gcba3570-1.fc44.src.rpm)

Run either command from this folder with a new work directory. The
build needs Bash, GCC, GNU binutils, Make, tar, patch, pkg-config,
Python 3, Meson, Ninja and OpenSSL development headers. The pasta
probe uses Linux epoll, splice and TCP sockets on loopback. The
PipeWire probes use in-memory substitutes for the graph, client and
RTSP receiver. Neither test starts a service or needs a device.

```sh
./verify /path/to/pipewire-1.6.11.tar.gz ./audio-check
./verify /path/to/passt-cba357068dc586e7540971eb40bb56c5e62c4de1.tar.xz ./tcp-check
```

Each work directory keeps the original and patched source, build
outputs and logs. The two PipeWire patches apply independently. The
patches use zero lines of context and target only the archives checked
by [verify](verify). For a different revision, port the changes and
repeat the comparisons against that revision.

The capture test checks the actual bytes, partial fragments, index
wrap, queued messages and catch-up after backpressure. The 30 RTP
comparisons cover UDP and TCP, overrides, rounding, SDP, receiver
negotiation and the latency published to the graph. The patched build
also checks that matching packet duration and frame count use the
integer count, and rejects a duration shorter than one sample. The
unmodified version left the count at zero when both settings agreed.

The TCP test builds pasta and, on x86-64, its AVX2 variant. It runs
the production handler with both event orders at both endpoints,
checks pending data arrives before FIN and verifies clean half-closes
in both directions. It also injects an invalid descriptor and two
unconfirmed failures. Those three error diagnostics are expected in
both runs.

## Sources and licenses

The PipeWire patches and tests use the MIT license. The original
files credit Wim Taymans. See [COPYING](pipewire/COPYING) and
[LICENSE](pipewire/LICENSE). The passt patch and its tests use
[GPL-2.0-or-later](passt/GPL-2.0-or-later.txt). The original
`tcp_splice.c` credits Stefano Brivio and Red Hat GmbH, 2020–2022.
These are independent changes supplied with Olo for package maintainers.
