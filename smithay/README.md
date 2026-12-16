# Olo's Smithay

The compositor library app_server is built on. It began as Smithay 0.7.0
at upstream's commit 24647fc8d00131eb7f388efed26e35ea316b0018 (Smithay's
authors, under the MIT licence, [smithay/LICENSE.txt](smithay/LICENSE.txt);
https://github.com/Smithay/smithay), and is Olo's own now: changed as
Olo needs, never synced with upstream.

- `smithay`: the library (`src/`, with its `build.rs` and the two C
  probes it compiles to see what the system's gbm can do).
- `smithay-drm-extras`: EDID and display-info helpers, as published.

Upstream's examples (anvil, smallvil), its test clients, benches and
docs aren't here: app_server (`crates/app_server`) is Olo's anvil.

What Olo changed, so far (see "Every frame on time" in
[docs/HACKING.md](../docs/HACKING.md)):

- No default features: Olo is Wayland only, and a workspace build
  unifies a package's features across members, so upstream's default
  (X11, Xwayland, winit with X11) reached app_server. It names what it
  uses. And winit itself is asked for Wayland alone (`Cargo.toml`:
  upstream's `winit` dependency had its "x11" feature too, so
  `backend_winit`, which app_server's nested development run uses,
  still built winit-x11, x11rb and x11-dl into app_server until
  2026-11-12). The X11 backend and Xwayland sources are upstream's,
  behind features nothing turns on: not built, kept so the tree stays
  upstream's to merge with (their optional `x11rb` is why that name is
  still in Cargo.lock, in no build).
- When a client destroys a window icon's buffer before the icon,
  upstream sends the fatal `no_buffer` error. Olo drops that buffer,
  keeps the icon's name and other sizes, and warns once per icon.
  This keeps gamescope connected. The Wayland client in app_server's
  `out_of_sight` test changes its window title after dropping the buffer.
- Where a frame's time goes is told to `backend::renderer::PHASE_HOOK`:
  the DRM compositor's "planes", "atomic test" and "render_output", the
  damage tracker's "draws" and "finish" (the flush to the GPU and its
  fence).
- An element refused an overlay plane without a test says why
  (`RenderingReason::Overlaps`, `Underlay`, `PlaneTaken`; upstream gave
  no reason), so a frame's record can say what was drawn and why.
- A window's own surfaces are `Kind::ScanoutCandidate` (upstream:
  `Unspecified`, which the compositor never tries on a plane), so a
  window whose buffer changes every frame can go straight to an overlay
  plane. Its popups stay as they were.
- The cursor plane is kept on the display: clipped at an edge (the
  destination the part of the pointer on the display, the source the
  same part of its buffer), tested when its size changes, no plane at
  all when the pointer is wholly off the display. apple-drm's overlay
  plane standing in for a cursor plane refused one hanging off the
  display with EINVAL.
- `DrmCompositor::cursor_plane`: the cursor plane and where it is in
  the newest frame (rendered, queued, flipping or shown), so
  app_server's input thread can move it while the loop is held.
- Locks in one order (found by lockbud and olo-sync's tracing-mutex in
  debug builds): the popup manager's tree lock is a leaf, nothing else
  locked under it and it never under a surface's (`PopupManager`
  locked a toplevel's surface then the tree to add a popup, and the
  tree then each popup's surface to find one: a submenu closed the
  cycle, and a test session's app_server stopped there); the DRM
  surfaces' `commit_pending` takes the state then the pending lock, as
  everything else does, and `vrr_supported` reads its lock once.
- Atomic DRM surfaces acquire `state`, `used_planes`, `pending` and
  `prop_mapping` in that order wherever they need more than one.
  Upstream's `page_flip` took `state` last, so Olo's dev app_server
  panicked on its first flip after a modeset. Upstream's `clear_plane`
  and `clear_state` also took `prop_mapping` too early.
- A GPU plugged in on another seat isn't this seat's: `UdevBackend`
  passes on a device added only when its `ID_SEAT` is the backend's, as
  it already chose the GPUs it starts with (upstream offered every new
  card, and logind refused app_server the other seat's, which it logged
  as an error: found loading vkms on a seat of its own for a test).
- On startup and after a failed display test, an atomic device's
  `reset_state` skips a CRTC only if both `ACTIVE` and `MODE_ID` read
  zero. A missing value or failed read still sends both reset writes.
  Upstream names every CRTC. The contributor reports that on an M1 Pro
  running Asahi, apple-drm rejected a reset that named the idle CRTC
  after an HDMI disconnect. That ended the session on restart.
- The damage tracker warns of a step of a frame over 4 ms: beginning
  it, an element's draw (naming the element, its place and kind), or
  finishing it (`slow frame: …`), so a slow frame says where it went.
- The GLES renderer keeps the last read-back's buffer (`GlesCleanup`'s
  spare) for the next read-back of its size, a screenshot's 33 MB at 4K,
  rather than making and freeing one each time; let go 10 s after its
  last use.
- Its doctests build in `cargo test --workspace`: it's its own
  dev-dependency with `renderer_test`, the dummy renderer they use
  (`cfg(doctest)` doesn't reach the library, rust-lang/rust#67295).
  Only test builds get it.
- The seat is version 10, and the compositor can make a held key's
  repeats (`KeyboardHandle::make_repeats`, `repeatable`, `send_repeat`;
  `SeatHandler::repeatable_key_changed`): a keyboard of that version is
  told a repeat rate of 0 and sent key events in the "repeated" state;
  what would repeat is kept where every key reaches a client
  (`KeyboardTarget for WlSurface`). app_server's `key_repeat.rs` is the
  timer (HACKING, "Key repeat").
- A popup's pointer grab, replaced, ends the keyboard's grab only once
  the popups have gone (`PopupPointerGrab::unset`). Upstream ends it
  whenever the keyboard's grab has the replaced grab's serial, which a
  nested popup opened without a press has (a submenu opened by the
  pointer resting on its item asks with its menu's serial): the
  keyboard went back to the window under the menus, and keys to it
  (HACKING, "Menus"; `tools/dev/menu-keys-check`).
- The text-input that is turned on keeps what its client last
  committed: its content type, its cursor rectangle and the text round
  its caret (`TextInputHandle::active_state`, `ActiveTextInput`).
  Upstream passes these to an input method and keeps none of them, so
  a compositor acting as the input method itself
  (`set_compositor_input_method`) couldn't tell a password field from
  another, nor say where the caret is. app_server's `accents.rs` reads
  them (HACKING, "Accents for a held letter"). What it keeps starts
  again at each enable and after `leave`, a field turned off keeps
  nothing, and the text round the caret of a password, a PIN or a
  field hinted sensitive or hidden is never kept.
- A text-input is entered while an input method serves its client:
  one bound on input-method-v2, or the compositor acting as one
  (`TextInput::served`). Its client hears `enter` and `leave` only when
  that changes, so the compositor can turn its own role on and off
  while IBus is bound without taking the field from IBus. Upstream
  enters on either and leaves on either, so a field heard `enter`
  twice, or `leave` while IBus still served it. When an input method
  binds or goes while the compositor serves, the client hears `leave`
  and `enter` (`set_input_method_bound`), so it turns its field on
  afresh for the one that serves it now. A text-input made after its
  client has the keyboard is entered at once if served
  (`add_instance`).
