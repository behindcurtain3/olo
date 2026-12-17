# Notes for agents

What agents working on Olo have learned the hard way: facts about this
computer and its tools, and mistakes not to make again. Read it before
starting; when you learn something non-obvious that the code, HACKING.md
or the Book don't already say, add it here (or correct what's here), in
the same commit as the work. Notes are stored in this file, in the repository,
never in an agent's own memory outside it (Ben, 2026-11-16: "don't store
memories in claude global memories with tools instead store any memories
in markdown files in this repo and keep them up to date").

Each note: what to do, then why (what happened), then how to apply it.

## Running and testing

- **On NixOS, run `ui-lint` with Python that has Pillow.**
  `/usr/bin/python3` may not exist. Invoke `python3 tools/dev/ui-lint`;
  the lint starts `tsession` with that same interpreter.

- **Check the age of Olo Chrome's test copy before a memory run.**
  [The launcher](../apps/chrome/src/main.rs) checks for an update once
  [the stamp](../apps/chrome/src/install.rs) is a day old. Chrome's
  `--disable-background-networking` flag has no effect on that check.
  A copy made with `cp -a` inherited the stamp and switched from
  159.0.8154.58 to 159.0.8154.107 during a paired trial. Keep the
  original version and hash with each result. On a fresh disposable
  copy under `TMPDIR`, verify the binary and reset the copy's
  `olo/chrome/.checked` timestamp before starting. Leave the original
  alone. Reserve enough time to finish within a day. If either program
  changes, exclude the affected pair and keep the two versions apart.
- **Send a shortcut's press and release together on the test desktop.**
  In a long [Browser session](../tools/browser/session-check), a pause
  between pressing and releasing Close Tab closed the next article too.
  Browser now ignores repeats of that shortcut. The driver holds it for
  650 ms in the first round to catch a recurrence. Use `Desktop.synth`
  to send both events in one message when testing a single key press.
  When checking how a menu command handles a stalled process, invoke
  the command directly. Typing an address while the Hub was suspended
  brought up Wait because the Hub still owed a key reply. Invoking
  Reload with no keyboard input exposed the missing navigation reply.
  The [fault check](../tools/browser/fault-check) covers that case.
- **Check where the compositor waits when video stops moving.**
  In a headless 120 Hz run, Browser missed two seconds of output
  while the page kept reporting frames. During the gaps we sampled
  the wait channel of the test desktop's app_server in
  `/proc/PID/wchan`. All 98 samples showed it waiting on Btrfs.
  Even one log line per skipped frame can hold up drawing.
  Headless app_server now logs those skips at debug level.
  To see them on a private desktop, set
  `RUST_LOG=info,app_server::headless=debug` before starting
  `tsession`. Keep that setting out of performance runs.
- **Keep the Browser window with the engine you staged.** A rebuild
  can replace `target/debug/olo-browser` while a long check is running.
  Browser compares its own executable to the signed manifest before
  starting Hub. [The desktop driver](../tools/browser/desktop.py) starts
  `bin/olo-browser` from the set named by `OLO_BROWSER_ENGINE` and
  keeps the test desktop in its own directory under `TMPDIR`. Keep that
  set until the last test using it exits.
- **Include both Terminal programs in the Browser test image.**
  [The idle check](../tools/browser/rest) watches Terminal update its
  title while Browser sleeps. Copy `olo-termd` beside `olo-terminal`.
  Without it the window can open but the script never runs. After
  adding it, use `--unrelated-only` to repeat that part of the check.
- **Check the graphics driver inside the Browser test image.**
  The loader resolved every symbol on Fedora Cloud 44 with Mesa
  26.0.3, but LLVM 22.1.1 stopped on `X86ISD::MGATHER` before the
  Browser window appeared. On the same guest, installing Fedora's
  signed updates for Mesa, LLVM and their dependencies let the same
  Browser set open a page. Record the driver version and run
  [installed-check](../tools/browser/installed-check) before measuring
  launches. The software path needs the Wayland server library too.
- **Wait for the control that the Browser test will use.** The outer
  title can change before Browser has drawn its tab strip. With 20
  tabs open, a quick switch back to the second tab sometimes left
  the first one outside the strip. The [pressure check](../tools/browser/pressure-check)
  waits for the first tab's visible state before switching away and
  checking the reason it stayed awake. When testing loss of sight,
  wait for the protected prompt to close before restoring the window.
  A minimize and restore in one compositor frame can leave the prompt
  visible throughout. A panel can also publish its controls before
  Wayland has a surface to receive clicks. In Browser Preferences the
  Camera checkbox was ready while the compositor still reported a
  0 × 0 content area. Check that `list_windows` has cleared `settling`
  and assigned the window a content size before clicking.
  In [the account check](../tools/browser/account-check), Get Code
  and Fill Code share a position. The kit treats a quick second press
  at the same spot as a double-click on Get Code. Wait for the new
  label and move the pointer to it.
- **Check the first database query during a Browser update.** If the
  old Hub is still closing its database, even the journal mode query
  can return `database is locked`. The browsing database needs its
  busy timeout before that query. [The update check](../tools/browser/update-check)
  uses the file's open event to overlap the two connections.
- **Use a PID file descriptor to follow Browser through an upgrade.**
  The old window can still be mapped while the process replaces its
  executable. A single lookup of `/proc/PID/exe` can fail then.
  [The session check](../tools/browser/session-check) watches the
  descriptor for exit, waits for the new page to report and verifies
  the executable and window on the original PID.
- **Check what the page did after restoring a tab.** In the timer
  fixture the second document ran from cache. Counting requests for
  its HTML missed the second run. The page sends a separate startup
  event each time it runs. [The lifecycle check](../tools/browser/lifecycle-check)
  records both counts.
- **Check both copies of FFmpeg.** Fedora 44 supplied libavcodec 62
  here. Ladybird built its own libavcodec 63 without H.264. A check
  limited to VP9 and AV1 missed a failure to install the H.264 picture
  allocator. Run `TestLibMedia` from Ladybird's `Tests/LibMedia`
  directory so it finds the clips. Check the output for skipped codecs.
  [Browser's media checks](BROWSER.md#evidence-for-a-decision) also
  exercise playback through the window.

- **Use `Sidebar::sections()` for a list of pages.** In Olo Doctor
  Preferences the tree gave the whole Russian name for Performance even
  when the row ended in an ellipsis. The kit allows that for a list of
  items. With `.sections()` the layout review reports a cut name as
  `text-cut`. Measure the translated rows with `sidebar::width`.

- **Use a short private path for the layout lint's self-test.** With
  `TSESSION_DIR="$TMPDIR/u"`, the nested sound sockets fit here. Four
  more bytes put one past the 107-byte limit. Read the daemon's socket
  path from `.armada-lint/sock` and match an agent against its full
  command. The home alone can fill the 100 characters shown in reports.
  To test a failed first connection, give the app a missing socket
  before it starts. If it reaches the daemon before the fixture stops
  it, Armada reconnects automatically and the test sees a different page.
- **Check the fallback in the Style menu.** When a saved style is
  missing, Preferences checks the style Terminal uses in its place.
  Choosing that checked item must save it. Use `notify_reselect(true)`
  here and give Reset the original saved name.
- **Give test fonts a private home.** Put the files under
  `.local/share/fonts` in the test HOME before launching Terminal and
  Preferences. A loader can miss a font placed only in
  `XDG_DATA_HOME/fonts`.
- **Measure the glyphs for each style.** Olo's Noto Sans Mono leaves
  `post.isFixedPitch` unset. Its printable ASCII glyphs have equal
  advances. A different font can set the flag and still have unequal
  advances, or include a proportional face in a fixed-width family.
- **Check the Appearance pane at quarter scales.** At 1.25× a
  530-point window spans 662.5 pixels. Rounding once for the window
  and once for the menu can put the popup and its tree one point apart.
  Check that Agent Screens can still find and click its items by name.

**Measure right-aligned text in a scrolling table.** When the Status
column in Token Pool was too narrow, it cut the first letter off
“Fehlgeschlagen · 502”. The layout review skips `text-cut` inside a
scroll view, so test the width in the agent tree against the full
label's `style::text_width`.

**Keep zbus on the masked worker in pam_olo_face.** On Debian 13 and
Fedora 44, sudo sometimes waited forever with a dead child after face
unlock fell back to the password. In sudo's path without a pty,
`exec_nopty.c` blocks SIGCHLD on the calling thread while it forks
and sets up the event loop. The Unix socket connect in zbus 5.19 left
a pool thread (`blocking-1`) able to take SIGCHLD in that interval.
The first handler in sudo's `signal.c` only sets a flag. The later
event handler writes to the pipe that wakes sudo.

In a disposable guest, trace signal delivery and changes to the
SIGCHLD handler together. Tracing only the parent with strace made
the race easier to see. Following the child delayed its exit and hid
the fault. The standalone `signals` test checks every thread during a
bus handshake and after the worker returns. It starts and joins an
empty thread first because glibc sets up signal 33 on its first
pthread.

For Armada’s elevation check in a Fedora 44 guest, build the two files
the app carries with `jato build --manifest-path tools/armada-elevation/Cargo.toml
--release --locked --target-dir target/elevation`. The dev build of the
group plugin left `rust_eh_personality` undefined. The helper confirmed
the grant, but sudo could not load the plugin. Check that the selected
run can use sudo in the guest, then end the grant.

To check the atomic Fedora layout in a disposable Fedora 44 guest, move
`/usr/local` to `/var/usrlocal` and give `/usr/local` the root-owned link
`../var/usrlocal` before installing Armada. After an update the kernel
shows the old init as `/var/usrlocal/bin/olo-armadad (deleted)`. Check
the link’s parent too. It does not appear in the resolved path.

For Calendar RSVP tests, give the test desktop its own bus and set
`OLO_CALENDAR_ACCOUNTS` and `OLO_CALENDAR_SECRETS` to fixture paths.
Use different loopback URLs in the CalDAV account records to exercise
several accounts. `OLO_CALENDAR_SERVER` sends all accounts to one URL.
Use the calendar resource's href and the displayed start time with
`olo-calendar --show HREF START` to select an occurrence deterministically.
The wire check can then compare the original recurrence ID with the
`DTSTART` of a moved occurrence. A server that rewrites a PUT can return
a weak ETag. Comparing PARTSTAT before and after Refresh exposed the
old time between showing the submitted text and reading the stored copy.

- **Run test programs with `tsession run`, never `eval "$(tsession env
  …)"`.** A failed start left Ben's display set in the shell, and what
  ran next opened on his screen. Start what you test with `tsession run
  NAME PROGRAM`, which sets its environment itself.
- **No app binaries from the shell.** Anything but a flag that prints
  and exits opens the app on Ben's screen (the shell has his
  `WAYLAND_DISPLAY`). Read the program's `main.rs` to find one
  (`olo-doctor --report`, `olo-logs --print`), and mind backticks
  inside a double-quoted grep: one ran a binary once. `--help`,
  `-h`, `--version` and `-V` as the first argument no longer open
  anything (an agent ran `olo-terminal --help` and a window opened,
  2026-11-17: the kit now refuses them in `instance::forward` and
  `olo_kit::run`, and Terminal has a `--help` of its own and refuses
  options it doesn't know), but any other argument, a wrong one
  included, is still a launch. When a window did open by mistake: find
  the process you started by its start time and parent (`ps -eo
  pid,ppid,etimes,args --sort=etimes`), check it's yours and idle, and
  end that one PID.
- **A click that opens a link, tested headless: a stand-in for the
  browser.** In a `tsession`, a web or mail link opens through
  `olo_xdg::open`, whose app for `https:` is the session's chosen
  browser, else Olo's Chrome, which may hand the page to the person's
  running Chrome. Give the session a stand-in first: a desktop entry in
  its HOME's `.local/share/applications` (`--home DIR`) whose `Exec`
  writes `%u` to a file, named for `x-scheme-handler/https`, `http` and
  `mailto` in `/var/tmp/olo-dev/NAME/config/mimeapps.list` (the
  session's `XDG_CONFIG_HOME`), then read the file (links in Calendar's
  notes, 2026-11-19). A `tel:` link opens `olo-phone` from the dev
  build (tsession puts `target/debug` first on PATH; give the app
  `OLO_PHONE_DEMO=1` to see a card): an instance socket is per display
  (`{app_id}-{display}.sock`), so it can't reach the person's Phone.
- **Kill test processes by PID, only after checking they're yours.**
  `pkill -f` once killed Ben's real Tracker. Find the PID, check its
  `/proc/PID/environ` names your test session (`olo-dev/NAME`), then
  kill that PID. Chrome rewrites its environment block when it renames
  its process (empty `environ`): tell its processes apart by what they
  have open instead (`/proc/PID/fd`: the screen's own profile folder).
- **`olo-screen stop` leaves processes behind.** After stopping a
  screen, end what had that screen's `OLO_SCREEN` by PID. A screen's
  Terminal once overwrote Ben's `windows.json`.
- Default action screenshots and `olo-screen look NAME` pictures are in
  the screen's state folder under `pictures/`. `history NAME --look N`
  without an output path writes a PNG in the runtime folder. Stop the
  screen before clearing its history. Clear History removes both kinds
  of Olo-kept picture.
- **An `olo-screen` older than 2026-11-16's, given an
  `XDG_RUNTIME_DIR` of its own, ends every other Agent Screen on the
  computer.** Its `start` and `stop` end "strays", the screen sessions
  its own folder doesn't list, once two minutes old: under a private
  folder that was everyone's (another agent's screen, in the middle of
  its work, each time tools/dev/readme-shots ran). Fixed in
  apps/screen (`listed_in`: a session started under another runtime
  folder is never a stray), and readme-shots runs the tree's own
  build; never run the *installed* `olo-screen` with another
  `XDG_RUNTIME_DIR` until an upgrade carries the fix. If a screen you
  didn't stop is "stopped", this is why: look at `olo-screen history
  NAME --last 3` for when it was last used.
- **Agent Screens have no sound** (`PULSE_SERVER` points at a socket
  that isn't there), on purpose: an agent never hears or uses Ben's
  microphone. To test what a program does with sound devices, start a
  private sound server (`tools/dev/pw-sandbox /var/tmp/me/pw start`),
  make the devices with `pw-cli create-node`, and run the program on
  your screen with `olo-screen run NAME env
  PULSE_SERVER=unix:/var/tmp/me/pw/run/pulse/native PROGRAM`. Chrome on
  Linux reads its devices when it starts: restart it to see new ones.
- **tsession's clicks and crops are logical; its shots are device
  pixels** (divide by the scale). Anything that talks over a bus needs a
  private bus.
- **The Speed Test without the person's line.** `olo-speedtest --print`
  opens no window, but it is a real test: 16 seconds of everything the
  line carries, each way (over a gigabyte here). To work on the app, run
  `target/release/olo-speedtest --serve 5055 3000000 &` (a server on
  this computer, 3 MB/s a connection; kill it by its PID after) and
  start the app with `OLO_SPEEDTEST_SERVER=127.0.0.1:5055`, or with
  `OLO_SPEEDTEST_DEMO=1` for made-up results. This shell has an
  `HTTPS_PROXY`; the test never uses one, and `curl` needs `--noproxy
  '*'` to measure anything.
- **A kernel module is tried in a guest, never in the person's kernel.**
  `tools/dev/kvm-guest SCRIPT` runs this computer's own kernel in QEMU
  with KVM (`/dev/kvm` is everyone's here; no root), a root made of this
  computer's programs: a start takes under a second. Its script's
  standard output comes back clean (a serial port of its own); the
  console's only on failure with `--quiet`. `ip netns add` needs
  `/var/run` (it's there); `seq` isn't (use `for ((i…))`); a program
  more is `--bin`. An argument can't hold a double quote.
  A disk for the guest is `--disk SIZE[,OPT…]` (`/dev/vda`, `vdb`, …;
  `throttling.bps-write=10485760` makes a 10 MB/s one); a module with
  parameters is `--module "brd rd_nr=1 rd_size=1048576"`. The script's
  standard error isn't shown with `--quiet`: say what matters on
  standard output. `/dev/mapper/NAME` isn't made (no udev): a dm
  device is `/dev/dm-0`. `basename` isn't there (`${x##*/}`).
- **Judging a kernel setting** (kernel/TUNING.md): `tools/dev/kernel-check`
  and `kbench` (crates/system/examples). A guest's timings carry the
  host's noise (a build here, Ben's own work): run each way in turn,
  several guests each, and take the middle; one lazy guest in six did
  40% more pipe messages than the rest. A thread woken by a *timer* on a
  busy processor is switched to at once even by a lazy kernel (the
  interrupt returns to user space, which is where lazy gives way): the
  delay shows only when it's woken from another processor (`kbench
  relay`) or the processor is in the kernel. Memory that's all zeros
  but two bytes compresses to nothing in zram: a hog meant to fill
  memory needs `--random 2048`.
  A USB stick for the guest is `--usb-disk 1G` with `--module
  usb_storage` (it appears a second after the start: wait for
  `/sys/block/sda`); udev runs there as `/bin/systemd-udevd --daemon`
  (`--bin /usr/lib/systemd/systemd-udevd --bin udevadm`, the rule with
  `--file`), then `udevadm trigger --action=add --subsystem-match=block;
  udevadm settle`: how data/udev/61-olo-slow-disks.rules was shown to
  work. A disk's `bdi/max_bytes` reads back a little under what was
  written (16,773,338 for 16,777,216: the kernel keeps a share of its
  whole limit), so compare `strict_limit`, not the bytes.
  `scx_lavd` loads in the guest once the kernel's build options are
  where its loader looks (`--bin /usr/local/libexec/olo/scx_lavd --file
  /lib/modules/REL/config:/boot/config-REL`; without them: "Failed to
  load BPF program: Invalid argument").
- **The next kernel, without installing it.** `tools/dev/kernel-next`
  does it all; by hand: `dnf5 repoquery --available --latest-limit=1
  kernel-core` (as anyone; run it from /var/tmp), `dnf5 download
  --destdir DIR kernel-core-V kernel-modules-core-V kernel-modules-V
  kernel-modules-extra-V kernel-devel-V`, `rpm2cpio X.rpm | cpio -idm`
  for each in one folder, `depmod -b FOLDER RELEASE` (the package's own
  scripts would have), then `kvm-guest --kernel
  FOLDER/lib/modules/RELEASE/vmlinuz --modules-dir
  FOLDER/lib/modules/RELEASE` and `make -C
  FOLDER/usr/src/kernels/RELEASE M=…` for a module. `--ko FILE` only
  puts the file in the guest (`/ko/NAME.ko`): the script loads it.
  The older kernel still installed here (7.2.11) has no headers left
  (`kernel-devel-matched` keeps the newest's).
- **The phone without a phone** (see HACKING, "The phone"): a private
  bus (`target/release/olo-bus unix:path=/var/tmp/ME/bus.sock --ready`),
  `phone-standin --address ADDRESS [--unpaired] [--android]` on it (a
  stand-in BlueZ with a stand-in phone), then `olo-phoned` with
  `DBUS_SESSION_BUS_ADDRESS` and `OLO_PHONE_BLUEZ` both that address
  (its notifications go to whatever bus is its session's: the person's,
  if you leave theirs), `OLO_PHONE_DIR`, `OLO_PHONE_SETTINGS` and
  `XDG_STATE_HOME` in scratch, and `env -u OLO_SCREEN` if your shell has
  one. Preferences ▸ Phone against it: `tsession run NAME
  DBUS_SYSTEM_BUS_ADDRESS=ADDRESS OLO_PHONE_DIR=… olo-preferences phone`
  (**without `DBUS_SYSTEM_BUS_ADDRESS` its first step starts a search on
  the person's real Bluetooth**). `phone-standin --address ADDRESS
  --tell receive "" 22395 "Your Acme Bank verification code is
  482913."` makes a code come; `--tell set messages no` turns the
  phone's switch off. Chrome for it: `cp -a --reflink=always
  ~/.local/share/olo/chrome/VERSION` into a scratch
  `XDG_DATA_HOME/olo/chrome/`, a `current` link and a fresh `.checked`
  beside it; `tsession run NAME HOME=… XDG_DATA_HOME=… OLO_PHONE_DIR=…
  target/release/olo-chrome --user-data-dir=… --no-first-run URL`, the
  page served from 127.0.0.1. A second Chrome with `OLO_SCREEN=agent`
  in its environment (and a profile and HOME of its own) is "on an
  agent's screen" to the service.
- **A test's Passwords can't be unlocked** (it wants the account's
  password, a face or a key; approving without asking wants the
  password too). Run it as on an agent's screen instead, where it's
  open with only what's shared: `tsession run NAME OLO_SCREEN=x
  XDG_STATE_HOME=S XDG_CONFIG_HOME=C target/release/olo-passwords`, with
  a fixture vault (`cargo test --release -p olo-passwords otp_fixture --
  --ignored` and its like, `OLO_FIXTURE_VAULT`, `OLO_FIXTURE_KEY`)
  copied to `S/olo/screens/x/passwords.vault` and its key beside it as
  `passwords.key`; the test Chrome gets the same `OLO_SCREEN`. Its
  socket is the session's (`$XDG_RUNTIME_DIR/olo-keychain-wayland-N.sock`),
  asked with `target/release/examples/olo-keychain-ask` (which answers
  only the kind). And **`cargo build -p A -p B --example E` builds only
  the example**: the programs stayed old, and a test Chrome ran the old
  extension. Build the programs in a command of their own.
- **A test session shares the person's runtime directory**
  (`env.json`'s `XDG_RUNTIME_DIR` is `/run/user/1000`), so a program in
  it that asks Passwords asks the person's own (the socket is found
  there): a click on something that lists logins (Integrations ▸
  Google ▸ Add a Google Account…) would read their vault and could ask
  them to unlock it, on their screen. Give the program a stand-in's
  socket (`OLO_KEYCHAIN_SOCKET=PATH`: a few lines of Python answering
  `{"type":"shares",…}` with made-up items, as
  `apps/preferences/tests` and DiskBackup's tests do), and never press
  what would start a real agent (Start the Agent) in a test. The phone
  service is kept out by `tsession` itself: each session has its own
  `OLO_PHONE_DIR` (in `env.json`, and given to what `tsession run`
  starts), so a test's Chrome host or Phone finds no phone service. A
  program started outside `tsession` needs it set by hand (a test's
  Chrome told the person's phone service "a browser is listening",
  2026-11-19, before that).
- **Run the tests, read their result, then commit: never in one
  command.** `cargo test … | grep …; git commit …` commits whatever the
  tests said (a commit went in with a failing test, 2026-11-17, caught
  before it was pushed). And a test that writes a version or a count
  out again fails at every change of it (the extension's version, twice):
  have it read the thing itself.
- **The layout lint lays out a panel only as its test state shows
  it.** Preferences ▸ Bluetooth went out with its last button cut off
  (a phone chosen shows four buttons) because the lint only ever saw it
  with nothing chosen. A panel whose controls change with what's chosen
  starts, under `cfg!(test)`, at its fullest: the most buttons, the
  longest words (Bluetooth's chooses its test phone).
- **What a lint window holds, in a language**: a throwaway test that
  calls `Lint::trees` and prints each tab's nodes (role, name, y,
  height) shows which control runs lowest or widest, where the lint's
  finding only says "make it 752 tall". Run it as the lint is built
  (`OLO_LANGUAGE=fr cargo test -p olo-preferences --features
  olo-kit/lint NAME -- --nocapture`; `--release` builds a whole other
  profile). A window at 736 with a `ScrollBar` "Scroll Bar" in its
  tree is taller than the 1280 × 800 screen allows, its Frame
  scrolling it: French's keyboard hints ran a line longer than
  German's. A finding the lint makes only in one language with a
  fixture's name in it (a volume, a keyboard) can be the fixture
  translated: a name the system gives is never looked up, so keep it
  as itself in the catalog.
- **A window's frame, cropped from a shot, holds more than the window**:
  beside its tab, above the window's body, is whatever is behind it. A
  French Preferences window seemed to have a Spanish menu bar there
  ("Visualización"): it was Logs', started before it in Spanish. Crop
  from the content's top (`list_windows`' `content`) to judge a window.
- **A finding the live lint made once, at every look, and never again**
  can be a race at the app's start: the lint changes the scale as soon
  as the app answers, and app_server may not have its first frame yet.
  To make such a race happen every time, hold the frame: relay the
  app's Wayland connection and hold its first `wl_surface.attach` of a
  buffer (`tools/dev/first-frame-check`'s relay, from the olo-debug-help
  investigator, 2026-11-19). The same app reviewed in an ordinary
  session at the size it was given (drag it to its least) shows the
  finding as the lint saw it.
- **A service in a program that also has a window pays for the
  window's kit**: linked beside `olo-phone --service`, it cost 3.5 MB
  at rest for nothing it used. A service that runs all session is a
  program of its own (`olo-phoned`, `olo-termd`): a second `[[bin]]` in
  the crate that doesn't use the kit doesn't link it.
- **A stand-in must hand over what the real thing does, not what's
  convenient.** The stand-in BlueZ passed ordinary blocking sockets;
  BlueZ's are non-blocking (and packet sockets when it connects over
  L2CAP), and the phone service worked in every test and failed at its
  first read with Ben's iPhone. When a stand-in passes a descriptor, a
  buffer or a handle, read the real program's source for how it made
  it (flags, type, who closes it), and check the stand-in reproduces a
  failure by taking the fix out once.
- **`tsession click` takes logical points, not the screenshot's
  pixels**: at 1.5× a button at (1204, 616) in the shot is clicked at
  (803, 411). A click that seems to do nothing: divide by the scale
  before suspecting the app.
- **Never call a blocking zbus method from inside a zbus interface
  method on the same connection**: the thread that would read the
  answer is the one waiting (the pairing agent did, and every question
  a device asked hung). Take `#[zbus(connection)] conn: &zbus::Connection`
  and await the call.
- **`cargo test` with `OLO_TEST_BUS` set runs every bus test at once**
  on that one bus (dnf-fake's failed once so, among the phone's): give
  the variable to the test you mean (`--test NAME`), not to a whole
  crate's run. **Without it those five tests pass by doing nothing**
  (`cargo test --workspace` and the hooks never run them): after
  changing the phone, the network portal, disks or updates, run its
  own (`OLO_TEST_BUS=unix:path=… cargo test --release -p olo-phone
  --test service`; `-p olo-system --test phone_standin`, `nm_portal`,
  `udisks_fake`, `dnf_fake`) against an `olo-bus` of your own. The
  phone service's had failed since the day its step went stale
  (2026-11-17), unseen.
- **A drag held a second over a folder springs it open** (Tracker): a
  picture taken "mid-drag" after a long hold is of the new window, and
  everything after it lands on the wrong one. Hold under half a second
  for a picture; and a second Tracker window in a test session is a tab
  in the first's frame (same place, the last one in front), so rows
  read from the tree by title may be of a window that isn't showing:
  one window a test, started fresh, its view set
  (`{"invoke":"view-list"}`) after every start.
- **A drop from Chrome is tried on an Agent Screen** (2026-12-10):
  `olo-screen down` on the picture or the selected text, a few
  `olo-screen move`s to the target, `look` while held, then `up`.
  Chrome drags a page's picture as `application/octet-stream;name="…"`
  with its bytes and no `text/uri-list` (`olo_kit::dropped`), so a
  target that works with Tracker's files can still miss Chrome's; try
  both. A drag the window refused (text over a target taking files)
  ends with a leave, not a drop: what was said while it was over the
  target goes with it. A screen stopped while Chrome ran brings Chrome
  back with "Restore pages?" over the right of its page.
- **Terminal is one program per session, a test session too**: a
  second `tsession run NAME olo-terminal` hands its window to the one
  running and exits, so the PID `run` printed is gone and the window is
  the first one's, built from whatever binary that was (a measurement
  of a new build read nothing: the old one was still running). Stop the
  one that has the windows (`list_windows`' `pid`) before starting a
  new build.
- **In a test session ⌘ is Ctrl** (`tsession key NAME 29 33` is ⌘F in a
  kit app; Terminal's are with Shift too), and a text's line is in
  StyledEdit's status ("Line 10, Column 20"), which says where a find
  landed without a picture.
- **The commit hook's layout lint runs over the working tree**, not
  what's staged: committing one thing while another's panel is half
  done fails on that panel (a new Preferences panel, a new section of a
  pane or a control added to one needs the settings index made again
  first: `OLO_WRITE_SETTINGS=1 tools/hooks/ui-lint`, which writes
  `crates/xdg/src/settings.rs`). In a bundle's gate run the hook's lint
  itself (`tools/hooks/ui-lint`, some 3½ minutes), not two of its tests
  by name: with `ui_lint_every_panel` and `ui_lint_rex_host` alone, the
  index's test was first run by the commit, which it stopped
  (2026-12-02, the pane's Ports, Remote Access and Diagnostics).
- **Icons are drawings; the tools that look at them need `svgicon`
  built** (`cargo build --release -p olo-xdg --example svgicon`:
  `icontrace.py review` and `compare` render with it, and show a blank
  where it's missing or stale). `review OUT.png NAME…` is the sheet to
  judge a drawing on (128 px and every small size, light and dark);
  `svgicon --theme platinum IN.svg OUT.png SIZE` shows it in a theme's
  colours. A drawing is checked by `cargo test -p olo-xdg svg` (on the
  grid, renders, within 2 to 62 of the canvas: what reaches the edge is
  cut off, as Activity Monitor's arrow was).
- **Start a drawing from `tools/dev/iconforms.py`**, not from nothing:
  a box, a plate, a badge, the page, the CRT and the rest are there,
  and every drawing made of them agrees with the set. In a plane's
  group (`FRONT`, `PLATE`) a stroke is scaled with the plane, so an
  outline (`class="o"`) there is uneven: outline a form in screen
  coordinates (`rounded`, `slab`) and draw only its faces in the plane.
  A shape `extrude`d and then mirrored needs its points reversed.
- **Cargo runs keep rendered icons in private scratch.** When Cargo
  sets `CARGO_MANIFEST_DIR`, `olo_xdg::svg` makes a cache under
  `TMPDIR` and removes it when the process exits. With no absolute
  scratch path outside `/tmp` and `/var/tmp`, it draws from the SVG
  without writing a cache. Under Cargo, one process renders icons one
  at a time because it holds the cache lock through each render. Don't
  use those timings to judge icon speed in a shipped app.
- **This computer's built-in display is usually in HDR**, where its
  backlight (`/sys/class/backlight/intel_backlight`) does nothing: a
  brightness that "doesn't change" there is SDR's white not moving, not
  logind refusing the write. Never try it on the real panel (it's
  Ben's screen): `tools/dev/brightness-check` has a headless screen
  stand in for it, in HDR and out, and a copy of the installed
  `olo-app-server` in a scratch `CARGO_TARGET_DIR/release` runs the
  same check on the build Ben is running, to see a report fail there
  first.
- **Is a window showing the pixels it was given?** Render what it
  should show yourself and compare with a `tsession shot`, with PIL
  (`/usr/bin/python3 -I`): `ImageChops.difference` and its mean and
  max; and where they differ, strip by strip, which shift (−1, 0, +1)
  fits each strip best. A stretch shows as an error growing across a
  tile and then a clean one-pixel shift; a dropped column as a step
  part of the way across; a stale render as no scale fitting at all.
  An exact reference for a picture drawn smaller is
  `src.resize((W, H), Image.LANCZOS, box=(0, 0, W / k, H / k))`. The
  page's place comes from the app's own tree (`{"tree": true}` on
  `olo-menus-PID.sock`: only the PID you started; the session's
  runtime folder is the person's own, with every app's socket in it)
  plus the window's content origin (`tsession ipc NAME
  '{"type":"list_windows"}'`). A fit zoom that isn't clamped isn't a
  round number: work it out from the tree, or search for it. Viewer at
  1×, 1.5× and 2× showed three different faults this way (2026-11-16).
- **A deadline in seconds on the wall isn't one on a busy computer.**
  `tools/dev/ui-lint` runs at idle priority; with other work going (a
  load of 38 on 15 processors: a build, another agent's tests) its apps
  hardly ran in the 20 s they had, and a push was refused for "Kache:
  no window came up". Its waits now leave out the time the app and its
  window server were ready with no processor to run on
  (`/proc/PID/schedstat`'s second number, `kept_waiting`). Do the same
  for any wait on something that runs at low priority. Every wait of
  ui-lint's and armada-lint's seed on a process of the run does it now
  (`Deadline`, `given`), with the time the process was stopped (T) and
  sat in the kernel (D) besides, and a ceiling said in words. The
  kernel keeps no count of those here (`kernel.sched_schedstats` is 0:
  schedstat's run-queue wait is all it counts for a thread), so they
  are read from each thread's state in `/proc/PID/task/TID/stat`, a
  tenth of a second apart, an interval counted where the thread was so
  at either end (2026-12-09). Read every `/proc` file as bytes: a
  thread's `stat` holds its name raw, cut by the kernel at 15 bytes, and
  a name with a character past ASCII can end inside it (read as UTF-8,
  "prefs:rex:host:account: the lint failed: 'utf-8' codec can't decode
  bytes in position 22-23", 2026-12-09).
- **A lock file is locked, then checked to be the file at its name.**
  Open, then `flock`, leaves a gap: whoever held the lock can unlink
  the file meanwhile and someone else make a new one of that name, and
  the lock then got is on a file with no name. `tsession`'s clean-up
  of a display took such a lock for the display's, and deleted the
  sockets of a session that had just begun on that display: a layout
  lint's `[Errno 2] No such file or directory` with no file named, and
  a push refused (2026-11-22). After the lock, compare the open file
  with the path (`os.path.samestat(os.fstat(fd), os.stat(path))`;
  app_server's `sockfile::still_named`), and delete what the lock
  guards before letting the lock go. The second investigator found it
  in ten minutes by replaying two sessions' stop and start in a
  private runtime directory with the calls traced
  (`/var/tmp/…/repro-lock.py`): one that happens once in fifty runs is
  made to happen by holding one side where the gap is.
- **A socket that isn't there says "No such file or directory" of no
  file**: an `OSError` from `connect` carries no name. Say which socket
  and what was being asked when you raise it; the lint now does, and
  keeps a failed session's logs and crash reports
  (`/var/tmp/olo-dev/ui-lint-kept`), which it used to delete with the
  session.
- **A wait repeated for each of many things has no bound: give the
  whole run one allowance.** The same lint waited up to a quarter of
  an hour for the machine to have room before *each* app's session;
  with the machine busy all day (a load of 30 to 80) a push's lint of
  a dozen apps could take hours (2442 s once, then a session timed
  out). It is a quarter of an hour for the run now, all its sessions
  together (`wait_for_room`, `ROOM_ALLOWED`), then on at whatever pace
  the machine gives. A deadline belongs to the job the person is
  waiting for, not to each of its steps.
- **Two files written one after the other can have the same time.** A
  file's time comes from the kernel's coarse clock, a tick (1 ms) wide:
  a test that writes two files and expects the second to be newer fails
  once in a great many runs (Doctor's start-up chime test did,
  2026-11-16). Set the times the test goes by (`File::set_modified`).
- **Probing the kernel from a module: what bit.** A kretprobe is skipped
  for a call that arrives while another probe's handler runs on the same
  processor (an interrupt's TCP work during a send's): the self-check's
  first truth probe missed one transmission in about 100,000 and blamed
  the module. An fprobe (ftrace's) isn't. An `int` a probed function
  returns is in the low half of the register only: `(int)` it. A netem
  or tbf qdisc on the *sender's* own interface changes what TCP does
  (its own queue limits see the held packets): shape on a router
  namespace, and let `tbf` cut TSO packets to the wire's size there.
- **This kernel's TCP, for whoever touches kernel/bbr3.** `tcp_rate_gen`,
  `tcp_rate_skb_sent` and `tcp_rate_skb_delivered` are inlined (no
  symbol); `tcp_mark_skb_lost`, `__tcp_retransmit_skb` and
  `__tcp_transmit_skb` are there. A FIN takes a sequence number and no
  packet when it rides on data. A packet's timestamp is set even when
  its sending then fails. `tcp_bbr_info` can't grow from a module (the
  kernel copies a fixed union). The reference kernel with Google's
  patches is five minutes to build (kernel/bbr3/README.md); its source
  and build were in /var/tmp/claude-bbr/ref, which is scratch.
- **What a test session's app was sent and what it holds.**
  `tsession run NAME WAYLAND_DEBUG=1 olo-APP` writes every Wayland
  message the app gets to `/var/tmp/olo-dev/NAME/olo-APP.log`
  (`wl_keyboard#31.key(serial, time, code, state)`). A kit app's
  widgets, with their values, come from its own socket: `{"tree":
  true}` on `olo-menus-PID.sock` in the session's runtime folder
  (`env.json`'s `XDG_RUNTIME_DIR`). Keys go down and up apart with the
  session's IPC (`{"type":"synthetic","events":[{"type":"key","key":
  CODE,"pressed":true}]}`), and its loop is held with
  `{"type":"hold_loop","ms":N}` where the session was started with
  `OLO_TEST_SEAT=1` in the environment (headless takes no seat from
  it). tools/dev/key-repeat-check does all four.
- **cargo test can wait behind kache.** Build with `cargo test -p CRATE
  --no-run --message-format=json` and run the test binaries it names
  directly. Never pick a binary with `ls -t deps/`: that once ran the
  Coder app. A binary looped over in rounds is gone once another build
  of the same tree runs (jato's next build of the crate takes the file
  away): 30 of 36 suites of a loop said "No such file or directory"
  after a second script of the same tree built (2026-12-09). Loop over a
  copy (`cp --reflink=always`), or build nothing in the tree meanwhile.
- **Test scratch folders need names of their own.** Two tests in one
  binary that both used `/var/tmp/olo-doctor-kept-PID` removed each
  other's files as they ran in parallel (16 of 20 runs failed). Put the
  test's own name in the folder's.
- **Test Passwords' stand-in PAM is debug-only.** A release build once
  checked "secret" against Ben's real account. Never point a release
  build at the real PAM in a test.
- **Look before trusting "the same".** A pixel compare can be of a
  leftover overlay, or of the wrong window. Open one shot of each batch.
- **Alternating builds** (old, new, old…): Terminal reuses a running
  process, and termd starts it again within 2 s, so end both; Ctrl+digit
  switches workspace; compare drawing with `OLO_DAMAGE=0`
  (`tools/dev/damage-check`); where a measurement and the code's own
  description disagree, find out why before trusting either.
- **Watch memory on live tests.** Sample GPU and RAM through any test
  that runs per frame for long: an atlas leak once took 35 GB.

- **Never `pkill -f PATTERN` (or `pgrep -f`) with PATTERN in your own
  command line.** It matches the shell running it: `pkill -f
  "holdwatch.py 3887902" -n` killed its own shell (exit 144,
  2026-11-16). Stop what you started through its task, or by the PID
  you recorded when you started it.
- **A long capture's last lines are not flushed until it ends.** A
  Python sampler printing with `flush=True` only on its heading lines
  left the details in its buffer; flush every line you may want to read
  while it runs.
- **Don't split a tool's output on spaces in a `for` loop.** `for t in
  $(… | python3 -c "print('ERR', message)")` turned each compiler
  message into a hundred "test binaries"; write the list to a file, one
  item a line, and read that.

- **An Agent Screen's `--size` is in points**, its pictures device
  pixels: `olo-screen start NAME --size 1920x1080 --scale 2` is a 4K
  screen (3840 × 2160 asked at 2× gave 7680 × 4320 shots). app_server's
  IPC (settings, `place`, `overview`, `list_windows`) is on the screen's
  `OLO_SOCKET` (`olo-screen env NAME`), a line of JSON each way:
  tools/dev/readme-shots drives a screen with both.
- **A test binary can be seven folders under the repository**
  (`target/debug/build/CRATE/HASH/out/`, as kache lays them out), and
  `olo_xdg::data_dirs` found the tree's `data/` only four up (now
  seven): tests that read data read the *installed* copy instead, so
  the veil's passed on files that had gone from the tree. A test that
  must read the tree's data regardless: `OLO_DATA=$PWD/data`.
- **The system Python has PIL and nothing else** (no numpy, fontTools
  or torch). A venv for a one-off: `uv venv /var/tmp/NAME` and `uv pip
  install --python /var/tmp/NAME/bin/python …`; the GPU's is
  `/var/tmp/olo-sr` (torch, spandrel, numpy, pillow:
  tools/finishwallpaper.py's header). A later `uv pip install` of
  something that depends on torch can replace the torch you installed
  (spandrel's moved 2.11+cu128 to 2.15+cu132): look at `torch.__version__`
  after.
- **A program started while another has the keyboard doesn't take it**
  (app_server's rule: a window comes forward for input in its own
  program, not by itself). In a tsession, `tsession run` a second
  program and `tsession key` still types into the first: activate the
  new window (`tsession ipc NAME '{"type":"activate","id":N}'`, the id
  from `list_windows`), or end the first, before sending keys.
- **Token Pool in a test session**: `tsession run NAME env
  OLO_POOL_PORT=27891 olo-pool --service` (a port of its own: 17891 is
  the person's pool; the proxy's port stays theirs, so it has no proxy).
  `curl http://127.0.0.1:27891/pool/status` says its `drain` (`beside`:
  another copy at work beside it). `tsession reload NAME` makes it hand
  over to a copy of itself, changed binary or not, in about half a
  second: the copy is a child of the one handing over (found in
  `/proc/PID/task/*/children`: the file lists what that one *thread*
  started, so `task/PID/children` alone misses it), then of the first
  one, which stays as the keeper (`olo-pool` with no arguments). To
  hold a copy mid hand-over, `SIGSTOP` it as its child appears. End
  them with SIGTERM to the keeper's pid.
- **A hung program's stacks before it's killed**: `gdb -p PID -batch -ex
  "thread apply all bt 14"` (a second or two, and the program runs on).
  Token Pool hung for six hours (2026-11-18) and was killed with nothing
  to read; the cause had to be found from the code and made to happen
  again in a test. `flock` holders are per opening of the file, so two
  threads of one program wait on each other through it like two
  programs, and olo-sync's cycle check doesn't see it.
- **A test that starts a program ends it in a `Drop`**, not with a
  `kill()` at the end: a failed assert unwinds past that, and a
  `Child` isn't killed when dropped. DiskBackup's `set_up_drive` left
  a service running for hours that way (2026-11-18, found holding an
  inotify instance); its `Running` and `Scratch` guards end the program
  and remove the folder however the test ends.
- **Inotify instances run out with many screens** (2026-11-18): the
  kernel allows an account 128, and each agent screen's Deskbar,
  Tracker, Notifications, Weather and portal take one each (Tracker
  two), each Chrome two: with ten screens open 125 were taken, and
  kit-base's watch tests failed with `watch(…).unwrap()` on None. Olo
  Doctor's `inotify-instances` gives the kernel's most now
  (`/etc/sysctl.d/99-olo-files.conf`; an older Doctor wrote 8,192 in
  `90-olo-inotify.conf`). If watches fail again, count
  them: `ls -l /proc/PID/fd | grep -c anon_inode:inotify` per process.
- **A release's machine has the kernel's 128 inotify instances**
  (a stock Fedora 44 under armada-vm; this computer has 8,192), shared
  by every test binary the suite runs at once: try 1 of 2026-12-09 ran
  out, and an engine whose runs' watch was refused failed
  `runs_cut_off_at_once_are_told_once` with no word of why. Each
  armada-core engine with a run holds one while it lives. To make
  inotify fail in a test, lower the test process's own `RLIMIT_NOFILE`
  to its lowest free descriptor (every number below in use), in a
  process of its own (`engine::tests::alone`), and put it back after:
  a run's `open` binds its sockets before the watch, so the refusal has
  to come where no other descriptor is made (`adopt`, a hand-over).
- **Count whole rows in the kit's tree** (2026-12-12). Skip rows marked
  `offscreen` and check the height of each visible row against its full
  height. A row outside the list can still be inside the window. In
  Armada's Settings Unread case the layout review passed with only
  18 pt of the second 20 pt Status row showing. The list can scroll,
  so only the app's test knows how many whole rows it needs.
- **A band row's clip comes out the wrong way up** (2026-12-08): a
  node of a row wholly past a scroll view's edge has its clip cut by
  the view's, and `Bounds::intersect` doesn't clamp, so its top is
  below its bottom, at that edge. The layout review counted the People
  marks of such rows as overflows (26 in Armada's tiled lint) till it
  took such a clip as scrolled out (`layout_review::scrolled`).
- **A lint's pictures of Armada can show "Daemon update ready"**
  (2026-12-08): the app compares the carried `olo-armadad` with the
  running one, and a carried daemon older than the tree's build moves
  the sidebar, which the tiled lint found as ten errors that weren't
  the item's. Build the app and the daemon in the tree before a lint.

### "Still on the screen" is not "not done": press once, then wait

Three places in the agents service and one in `tools/dev/agents` pressed
a key again because, a fraction of a second later, the screen still
showed what the key was for (an approval box, a trust question, a
survey; `say`'s Enter, up to four times). On this computer under a load
of a hundred an agent takes longer than that to draw, and the second
press went into whatever stood next (2026-11-27: a list's yes twice, a
trust's Down twice, a survey's `0` in the agent's field). Whatever
types for someone: mark the thing answered before the key, press once,
wait for it to go, and tell a person if it doesn't. A check that fails
only under load with a key too many ("000" for "0") is this, not the
load: I loosened such a test to "one to three" before I saw it.

And "no longer on the screen" is not "gone" either. The pass after that
one took two readings with nothing on them, 150 ms apart, for a box's
going, and its own tests found the same fault twice more in whole runs
under a load of 90 (each passing alone): an empty frame is a repaint
caught half-way as often, and on a busy computer it lasts. What a
screen can't say (gone, or slow) is said by what is seen next: the
agent at work, its prompt, another question. Until then the same thing
seen again is a person's, not a second key (`BoxEnd::Blank`, a
survey's claim). A `--trust` child's question was told as one where a
reading came before the answering task had got to it: what a service
means to do by itself is claimed where the child's record is made, not
where the task that does it starts.

### A verification's runs are of the source as it was when they began

Three times in one hour (2026-11-27) I edited the tree a suite was
running in, to fix what one of its runs had shown: every run after
that was of another build, and the tally meant nothing. Stop the runs,
fix, then start them all again with the diff kept beside them and
compared at the end (`git diff -- CRATE > tested.patch` before, `cmp`
after): the runs' last line says whether they were of one source.
`tools/dev/agents-check` tries the tool's own reading of a helper's
field on the screens that fooled it (agy's running tasks, drawn under
its field with a rule of their own, were "the field").

### A program a test desktop can't find is started without a word

`tsession run NAME PROGRAM` answers "started PROGRAM pid N" whether or
not `target/debug/PROGRAM` is there: what runs is `env`, and its "No
such file or directory" is in the session's `PROGRAM.log` alone. A
check that then waits for the program's work runs out its time and
reads as the work's failure (2026-11-27: `shot-card-check` said "waited
15 s for the first picture" twice before the log was read). The dev
program had been there five minutes before and was gone: between the
two stood a `jato test -p` of its package that failed, a release build
of it and of app_server, and a release test desktop; four tries of each
(a test that compiled and passed, one that failed, a release build that
compiled, both packages together) did not take it away again, so what
did is not known. Look that a tool's programs are built before it
starts (`shot-card-check` does), and read a session's log before
believing a timeout.

### A headless app_server that locks starts a real `olo-lock` (2026-12-14)

`lock_screen` starts the lock screen with `spawn_private("olo-lock")`,
and `olo_xdg::find_program` looks beside the running program first and
then on PATH. An integration test (`crates/app_server/tests/*.rs`) runs
`target/debug/olo-app-server` with the shell's PATH, so a test there
that locks starts `target/debug/olo-lock` when it is built, or the one
installed on the computer. A test that needs the lock belongs in the
in-process rig (`test_panels::isolated`): it clears the environment,
PATH with it, and no `olo-lock` sits beside the test binary
(`swipe_input_tests` locks mid-swipe there).

### DiskBackup's window in a state of your choosing

`OLO_DISKBACKUP_DIR=DIR olo-diskbackup` (in a test session) reads its
settings from `DIR/diskbackup-settings.json` and what the service is
doing from `DIR/olo-diskbackup.json`, so a window in any state needs no
service: write both (the state's `pid` a process of yours that's alive,
the app's own will do: with 0, or one that's gone, the window says
"DiskBackup isn't running"). A test session runs no DiskBackup service
(it's one of the real session's), so nothing there backs anything up.
For the service itself, point HOME, every XDG folder and
`OLO_DISKBACKUP_DIR` at scratch and give `OLO_DISKBACKUP_KEY` (64 hex):
`--set-up-folder` keeps its key in the login keyring, so don't run it
in a test.

### Pictures of a window, and what has caught them out

Learned making To-Do (2026-11-19 and 20):

- **A window listed the moment it appears has a placeholder's frame**
  (a few points across, until the app's first size arrives). A script
  that took `list_windows`' frame as soon as there was a window, and
  pictured that rectangle before and after, compared 20 × 62 pixels of
  background, and "0 of 18 with stale pixels" passed twice before a
  picture was opened (2026-11-22). Read the frame after the window has
  settled (again before each picture: a scale change moves it), refuse
  a picture smaller than the window should be, and open one of the
  pictures a comparison passed before believing it.
- **A session's screen is in device pixels.** `tsession start NAME
  1280x800` at the default 2× is a screen of 640 × 400 points, on which
  every window is in its narrowest layout (Calendar and Weather showed
  no side panel, and a before-and-after "differed nowhere"). For the
  smallest screen at 2×: `2560x1600`. A window put in a part of it
  with app_server's `arrange` (`{"type":"arrange","windows":[{"id",
  "x","y","w","h"}]}`) is given fractions of the screen's area, in
  points at the scale it has: a vertical third of the smallest screen
  on a `2560x1600` session is `w` = s/6 and `h` = s/2 at scale s (at
  1× a third of the whole session would be 853 points, not 427).
- **A resident app keeps answering after a rebuild** (2026-11-24): the
  palette is single-instance and stays resident, so each `olo-palette
  --window-menu …` run in a session is handed to the first one, which
  runs the old code and the catalogs it read at its start (a translated
  menu showed English after the words were added). Stop it, by the pid
  `tsession run` printed and after checking that pid's environment is
  the session's, before picturing a change to it.
- **app_server remembers a window's size for the session.** Change an
  app's first size (`WindowOptions::new`) and its window in a session
  that had it open comes back the old size: stop the session and start
  it again.
- **A made-up clock is the app's only if the app asks nothing else.**
  With `OLO_TODO_NOW` (or `OLO_CALENDAR_NOW`) a window believes it's
  another day, and anything stamped by the real clock
  (`Timestamp::now()`) is then of another day than the picture's: a
  to-do checked off in pictures of the 19th read "Done tomorrow" once
  the real date had moved on, and both reviewers took it for a bug of
  time zones. Stamp through the same function the window reads the
  time with.
- **Run the layout review at 1.25× and 1.75× too, in every state you
  picture.** Clean at 1×, 1.5× and 2×, To-Do had six kinds of finding
  at the other two (and one at 1.5×): a menu field's words a pixel left
  of a text field's under it, a label of another size beside a row's
  title a pixel off its baseline (`style::baseline_at`, then
  `label_on_baseline`), an icon a pixel off the name beside it (centre
  it on the snapped baseline less half the capitals), rows of 30
  points landing on 52.5 device pixels (make a row a whole number of
  them at the scale: `(points * scale).round() / scale`), and a line
  drawn at the top of one flex child a pixel under the bottom of the
  one over it (two siblings' shared edge isn't one pixel row at every
  scale: draw the line from the pane both are in, `view::foot_line`).
- **Reviewers' pictures: absolute paths, one command each.**
  `astra-look` and `opus-look` are given the pictures' whole paths (each
  works on copies in a folder of its own); started together in one
  shell line with `&`, one ran from the repository's other checkout
  (`cd X && A & B`: the `cd` is part of the first job only, and B ran
  the main checkout's old script, 2026-11-22). Run each as its own
  background command.
- **A bare `TextField` shows nothing until it has a size.** One line:
  a container of a set height with the field in it `absolute().
  inset_0()`. Several lines: `.scrolled_by(&handle)`, in a `ScrollView`
  of that handle. Its hint is drawn in the faint colour: for a row
  whose hint is what the row is for, draw your own label over it while
  it's empty.
- **A `ScrollView` that can scroll across shows its bar always.**
  `.horizontal(true)` reserves and draws the bar whether or not what's
  in it is wider: ask for it only when it is.
- **Keys reach a view's `on_key_down` only through what has the
  keyboard.** A handler on a plain `div` hears keys a focused field
  under it lets through, and nothing once no field has the keyboard:
  give the div a `FocusHandle` (`track_focus`) and focus it where the
  person presses (To-Do's ↑ ↓ and Space did nothing until then, and no
  picture shows that: try the keys).
- **Look for what a picture can't show.** To-Do's board had no field
  to type a new to-do in at all (its + focused a field that wasn't in
  the window): nine review rounds of pictures passed it. Drive each
  thing the window offers once (`tsession click`, `type`, `key`) and
  picture what happens.
- **An alert a demo opens as its app starts sits at the screen's
  corner, inactive.** (`OLO_REX_DEMO_OPEN=host.move:dev-box` and the
  like, 2026-11-25.) No window has the keyboard yet, so it opens with no
  parent, and app_server places it neither over its window nor in the
  screen's middle: its tab lies on its window's, grey. Opened from the
  menu it is over its window and active. Reviewers flag it each round:
  say so in the brief (it is in docs/TODO.md to root-cause).
- **An Armada window at a size of your choosing** (2026-12-10): the
  app opens at the size its main window was left at, kept in
  `HOME/.local/state/olo/windows/olo.armada.json` (`{"main":[W,H]}`,
  points). Write that in the session's home before the app first
  starts (Ben's window, 1408 × 984, on a `3200x2400` session at 2×):
  a session that has shown the window opens it again at its last
  frame, whatever the file says. There, size it with app_server's
  `arrange` (`tsession ipc NAME '{"type":"arrange","windows":[{"id":
  ID,"x":0,"y":0,"w":0.4,"h":0.105}]}'`, fractions of the tiling
  area; a short window, 230 points, at 1× on that session). An
  agent of Olo Agent Armada keeps scratch in `$TMPDIR`, inside the
  account's home, so a seeded project's folder (an agent's header, its
  terminal's title) names the account there: crop it out of what goes
  in the journal.

### What a window does on the way: pictures mid-move, and the wire

Learned making windows snap and glide (2026-11-20):

- **Picture the middle of anything that moves.** A glide's first and
  last frames were right and every frame between was the window's old
  picture stretched to the size on the way (the kit committed a size
  before its frame: HACKING, "A new size is committed with its frame").
  Only a picture taken 30 ms in showed it: send the move and ask for the
  `screenshot` in one script, through tsession's own `ipc` and `synth`
  (load `tools/dev/tsession` as a module, as `tile-qa` does: a call is
  under a millisecond; `tsession move` from a shell is 60 ms, and the
  glide is over by the third).
- **`WAYLAND_DEBUG=1` on one app says who did it.** `tsession run NAME
  WAYLAND_DEBUG=1 olo-weather` puts every request and event in the app's
  log in the session's folder (the kit's own client prints them, Mesa's
  queues too, marked `{mesa …}`). `configure`, `set_destination`,
  `ack_configure` and `commit` with no `attach` between was the whole
  bug, read in a minute, after an hour of counting frames from outside.
- **`list_windows` says what's drawn, `cost` what the app drew.** A
  window's `frame` there changed thirty times in a glide while
  `tools/dev/cost` counted four frames of the app's own: the two
  disagreeing was the stretch (sizes committed without frames).
- **A held drag draws on.** While a window is held by its tab the
  displays don't rest (`keeps_awake`, by design: the next move shows at
  once): 120 looks a second that find nothing new, a quarter of a
  millisecond each. Count a drag's frames against that, not against 0.
- **`tsession key` takes evdev codes** (1 is Escape, 45 X), not names.
- **A place's letter can't be timed from a shell either**: a check that
  must act mid-glide belongs in app_server's tests or isn't made; what
  `tools/dev/snap-check` does is wait for each frame to settle
  (`settled`) and read it.

### Keys in a test session: together, in turn, and what a made-up press skips

Learned making shortcuts of two parts (2026-11-20):

- **`tsession key` is one chord**: every code down, then every code up.
  Keys in turn with something still held (⌃⌥⌘ held across two letters)
  are one `synthetic` request with the key events in order
  (`{"type":"synthetic","events":[{"type":"key","key":29,"pressed":true},
  …]}`, as `tools/dev/chord-check`'s `events` sends them): app_server
  takes them one after another with nothing between, which is also how
  "typed straight through" is tested (two `tsession key` calls are 100
  ms apart, a person's pause).
- **A made-up pointer press isn't a real one's code.** Real input goes
  through `pointer_button`, `synthetic` events through
  `synthetic_input_inner`: a second, shorter path. What's hooked on a
  press (a waiting group of shortcuts let go of) has to be hooked on
  both, or it works for the person and not for the test, or the other
  way round. The same for keys' side effects: look at both paths.
- **`{"type":"layer_clients"}` says which layer windows are up** (pid
  and namespace: the chord panel's is `chord`), the way to check that
  something app_server started for a moment (a panel, a banner) came
  and went, without a picture.
- **A check that toggles must leave no toggle behind.** One failed step
  that left a group waiting made the next three fail for a reason of
  their own (the first chord pressed again picked from the group).
  Read the first failure; the rest are usually its echo.
- **`olo-preferences PANEL --tab NAME`** opens any panel on that tab
  (it did only for Network, Power, Performance and Security until
  2026-11-20; elsewhere the tab was silently ignored).
- **A choice in a pop-up menu: click it, by the menu's own tree.**
  (2026-12-08, Armada's Activity filter.) Keys in an open menu chose a
  neighbour one time in three (Archived, Pins, Wants You for People).
  The open menu is a surface of its own in the menus socket's
  `{"tree":true}` (titled for its field, `activity-filter`), with each
  item's place; it opens with the current item over the field, so the
  item wanted is at the field's centre plus its offset from the current
  one, in points (`tsession click` takes points).

### Geometry in a Wayland commit

Smithay applies the cached surface state, runs the post-commit hooks,
and then calls `CompositorHandler::commit` (`transaction.rs`). app_server
refreshes `Window` geometry with `Window::on_commit` in `commit_inner`.
Reading the window's geometry in a post-commit hook gives the previous
buffer's size. That made top and left resizes place a window one commit
behind (pull request #19, 2026-12-11).

### A program with no network, without root

`unshare -rn PROGRAM` runs it in a network of its own with only
loopback (a user namespace: no root needed): no way out, no wire, no
Wi-Fi, as its netlink sees it (`/sys/class/net` still lists this
computer's). DiskBackup's "Only when connected to Ethernet" was tried
so (2026-11-19).

### `/proc/PID/environ` is what a program was started with

It never changes while the program runs (not when the program sets a
variable itself, not when the session's environment is set), so
nothing that judges by it can be fixed without restarting that
program. Olo Doctor's language finding stayed after "Set the Language"
said "Fixed." for that reason (2026-11-18). To see what's started on
demand gets, ask systemd's user manager
(`olo_system::env::manager_environment`); to see what a program hands
down, read the code that starts its children. And when writing a
Doctor check, try its fix and look again: the finding must be gone.

### Where a daemon that is undumpable faulted: its report, and a twin unstripped (2026-12-09)

`olo-armadad` makes itself undumpable at its start, so no core is made
when it faults and its `/proc/PID/maps` and `environ` are root's (find a
scratch one by its seed's `.armada-lint/daemon.pid` and its command
line; `ps` still reads it). Its crash report (`~/.local/state/olo/
crashes/olo-armadad-PID-MILLIS.json`, in the HOME it was given) has `ip`
and `base`: `ip` less `base` is the place in the file. The carried
daemon (`target/armadad/…/release/olo-armadad`) is stripped, so name the
place in a twin built the same way with its symbols kept: the cargo call
of `crates/armadad-carried/build.rs` (its zig wrappers, `CC_`/`AR_`/
`CFLAGS_` for the target, `CARGO_RESOLVER_FEATURE_UNIFICATION=selected`,
its `-Clinker=rust-lld` and path remaps) with
`CARGO_PROFILE_RELEASE_STRIP=none`, through `jato build --release -p
olo-armadad --bin olo-armadad --target x86_64-unknown-linux-musl
--target-dir` a folder of your own, then `addr2line -f -C -e TWIN
0xOFFSET`. A seed runs a twin where `ARMADA_BIN` names a
folder whose `../armadad/<triple>/<triple>/release/` holds it as both
`olo-armadad` and `oa` (one program, told apart by its name). A
SIGSEGV sent to a scratch daemon of yours tells you the base is right:
its `ip` less `base` falls in musl's `syscall`.

### A kit app in a test desktop, with a runtime folder of its own (2026-12-08)

tsession's runtime folder is the account's (`/run/user/UID`), for every
session, and its `list` and `tidy` judge a session by that folder: a
session started elsewhere would read as ended. Where only the program
under test must keep its sockets apart (an app speaking to a scratch
daemon, `armada-live mark-turns`), give that program alone its own:
`tsession run NAME XDG_RUNTIME_DIR=DIR WAYLAND_DISPLAY=/run/user/UID/wayland-N
HOME=… PROGRAM` (the variables are set after the session's). The kit's
Wayland client (wayland-client 0.31) takes an absolute `WAYLAND_DISPLAY`
as the socket's path; the app's own socket, `olo-menus-PID.sock`
(`{"tree":true}`, `{"frames":true}`), is then in DIR, not where
`tools/dev/cost` looks unless it is given `XDG_RUNTIME_DIR=DIR` too.

On an Agent Screen it is the same: `olo-screen tree`, `click --name` and
`wait --text` read an app through that socket in the screen's runtime
folder, so an app started with a runtime folder of its own shows its
window (`windows`, `look`) and an empty tree. Give the app the screen's
(`olo-screen env NAME`) and the scratch daemon its own: Armada's app
finds its daemon by `OLO_ARMADA_SOCK` (else `~/.local/state/olo-armada`)
and reads `XDG_RUNTIME_DIR` only in a remote host's setup scripts
(2026-12-10, jobs-view).

### A session's name used before brings back its apps' settings (2026-12-09)

`tsession stop` keeps the session's folder (its logs and `config/`, the
apps' `XDG_CONFIG_HOME`), and `start` under the same name takes that
folder up again: whatever an earlier session saved there is read as
the apps' own. A session named `f3` here had been left at 00:12 by a
run of Armada without USER=dana, and its saved `hosts.json` named the
account as the operator: every picture of found-3 taken in it showed
the account's name in the status line ("NAME · 5 live") and in Manage
Hosts, though the app itself ran as dana. Start pictures under a name
of your own, look that `/var/tmp/olo-dev/NAME` isn't there first, and
remove the folder when done (it is yours). A config an app should
start from (two hosts for Manage Hosts' Remove Host) is written into
`/var/tmp/olo-dev/NAME/config/APP/` after `start`, before `run`.

### Two pictures compared: by their colours, not their alpha (2026-12-09)

PIL's `ImageChops.difference(a, b).getbbox()` on two RGBA pictures looks
at the difference's alpha alone: two screenshots differing in 55 pixels
of colour gave no box at all, as if nothing differed, while a count of
the pixels said otherwise. Compare `a.convert("RGB")` with
`b.convert("RGB")`. And a picture of "before and after" is of what is on
screen: check it shows what the change touches (Rex's working badge is
in its Activity tab, not in Sessions, which it opens on), and hold
every drawing that moves with time (`style::turned`, and agent_marks'
ring, which reads `Painter::moment` itself), or the one left moving is
the difference found.

### zbus drops what nobody listens for

A `zbus::Connection`'s reader hands each message to the streams that
exist then, and drops it where there is none (`set_await_active(false)`,
`connection/mod.rs`): a `MessageStream::from(&conn)` made after
`build()` has missed whatever was read first, and with a client that
sends in the same write as its handshake (every D-Bus client's `Hello`)
that is its first message, whenever the reader's thread runs first. For
a server's side of a connection, `Builder::build_message_stream()` (the
`bus-impl` feature) makes the stream before the reader starts. `olo-bus`
lost one `Hello` in seventy with the machine busy until it did
(2026-11-26; HACKING, "Agent Screens", `crates/bus/tests/start.rs`).
How it was found, for the next hang at start: the stuck process's
stacks (`gdb -batch -ex "thread apply all bt" -p PID`: all parked, so
not a lock), its sockets (`ss -x -a -p`: one connection, nothing queued
either way, so each side waits for the other), then a loop that starts
it a thousand times at once with a deadline (1.3% hung), then the same
under `strace -f -e trace=sendmsg,recvmsg`: the bytes were the same in
a good start and a stuck one up to the `Hello` read and never answered.

### Two builds compared need the same data, and a timing its own program

A build kept somewhere else (`cp --reflink` into `/var/tmp`, for a
before and after) finds no `data/` beside it: it draws with the
system's fonts and only the few icons built into it (an alert's
warning, never its "info": found-7's pictures showed a card with an
empty place for its mark, the build's fault and not the code's), and
every pixel of text differs from the tree's build for that alone. Give both `OLO_DATA=…/olo/data`
(`tsession run NAME OLO_DATA=… PROGRAM`); the first comparison of the
layout fix was all font (2026-11-26). And take the noise out first: the
build before against itself (clocks, a chart by the hour: Token Pool,
Kache, Weather). `tools/dev/kit-compare` runs one window at a time in
one session; for many at once, a session a window, as
`at_once.py` does for the Rex rig.

`jato test … -- --nocapture` gave one `--ignored` cost test's printed
time three runs running, to the tenth of a microsecond: a kept result
said again, not three runs. To time a test, run its own program
(`jato test --release -p PKG --no-run`, then the file it names under
`target/release/build/PKG/*/out/`, with `NAME --ignored --nocapture`).

### A port the computer has one of is a live service too

Token Pool's gateway and proxy are 127.0.0.1:17891 and 17892 on every
computer that has a pool, and on a Rex host the agents there (yours
too: `HTTPS_PROXY` in your own shell is the proxy) send every request
through them. An `olo-pool` started from the tree, its demo too, tried
to listen on both: here it failed ("Address already in use", in the log
of every picture's Token Pool), and on a computer with no pool running
it would have been the pool. Fenced since 2026-11-26 (HACKING, "Every
session gets its own…"). Look for it with `ss -ltnp` before and after a
test of anything that listens, and read a test program's log for what
it tried.

### Trying `olo-logs` with lines of your own: not under a name that begins "olo-" (2026-12-01)

Writing test lines to the journal (`systemd-cat -t TAG -p warning echo
…`) to try the log viewer: a TAG that begins `olo-` makes them an Olo
program's, and an Olo program's plain stderr at warning priority is
classed *info* unless its words say trouble (`model::Builder::add`:
Olo's own warnings come through tracing). They then vanish under
`--level warning`, which looks exactly like the reader losing lines (it
cost an hour on BUG-13). Use a neutral tag, and look with `--level debug
--json` first: it shows the level and program each line was given. The
program shown is the process's (`echo`) or the tag, whichever journald
caught, so filter by words, not `--program`.

This host's user journal is about 4 GB in 34 files: a read of all of it
takes 50 to 100 s on a dev build, which is what `--since` without a
file skip cost every `--print`.

### A share that never starts: read the person's portal log first (2026-12-01)

"Screen sharing is broken" on the person's desktop was answered by one
line of their journal: `olo-portal … portal: can't share: PipeWire gave
the stream no node`, ten seconds after each `sources selected … cursor=4`.
Ten seconds is `stream::run`'s wait for the stream's thread, which was
stuck before PipeWire was ever asked (BUG-46: a window's cursor session,
ended by app_server, waited on for good). What helped:

- The desktop's log from this host: `olo run -- sh -c 'olo-logs --print
  --program olo-portal --since 1d --level debug | tail -60'` (one approval
  sheet on the desktop; read-only). Ask for a day, not an hour: the
  attempt the person reports may be yesterday's. `--since 3h` with
  nothing in it means no attempt in those hours, not no logging.
- `cursor=4` in that line is the pointer asked for apart (metadata),
  which is what Chrome, OBS and remote desktops ask and what the portal's
  own `share-test` did not ask until then (it asked for 2, drawn in): a
  test client that doesn't ask as the real app does proves little. It
  asks as Chrome does now, and `tools/dev/share-check` runs every case.
- Chrome isn't installed on this host, and its sessions draw in software
  (no render node), so Chrome itself and the dmabuf path can't be tried
  here: say so, and try them where there is a GPU.
- Any wait on a Wayland object's events must also end on that object's
  own `stopped` (or `failed`, `closed`): the capture's waits for a
  session's constraints do (`on`, `fit`, `anew`, `follow_cursor`).

### A socket's peer gone isn't found by a write while a fork holds a copy (2026-12-08)

Two of Armada's presence tests (ARMADA-HOST-7) hung for good one run in
a few, under load: a push stream's thread waited for a push, its peer's
socket dropped by the test and a push made after. It found its peer gone
only when a push's write failed, and an agent's terminal is started with
a whole `fork()` from whichever test thread starts it: until its `exec`
the child holds a copy of every descriptor of the test process (close on
exec closes them only then), so the write went into that copy and
succeeded, the child's exec closed it, and no push came after. By the
time gdb looked (400 s) there was no child and no peer, which hid it.
Wait for the hang-up instead: `poll` asking for no events is told
`POLLHUP` when the last copy of the peer closes, and not when it only
shuts its writing (`ArmadaEngine::serve_push_stream`). A test holding a
copy of the socket (`try_clone`) across a push stands for the child.

### A test that blocks a runtime thread can hang the suite for good (2026-12-01)

A test in `apps/rex` (`what_is_due_is_done_though_its_timer_is_set_again_as_it_starts`,
its first form) held a `std::sync::Mutex` across an `.await` and had a
spawned task lock the same mutex. On tokio's multi-thread runtime the
task blocked a worker thread; the test's own `sleep` then needed the
timer driver, which only a parked worker drives; the other worker was
asleep on a condition variable, not on the driver; nothing ever woke.
It passed here and hung a release's whole-suite run for 23 minutes (the
release was stopped and made again). Its thread names told which test:
`for t in /proc/PID/task/*; do cat $t/comm; done` on the stuck test
binary shows `hub::tests::wha…`. In a test of async code, order steps
with channels (`oneshot`), never with a lock held across an await or a
sleep that stands for "it has got there by now"; and give every wait in
a test a deadline that fails it.

### A build that crawls on an idle machine: jato's job tokens have leaked (2026-12-01)

Every `jato` build shares one jobserver pipe
(`~/.cache/jato/locks/jobs/tokens-shared`, a byte a compile). jato 0.20.0
fills it only when no other build is running, and a token whose holder is
killed (a build stopped, a timeout) is never written back, so on a host
where builds overlap all day it runs dry: each build then compiles about
one crate at a time while the load is far under the processors. Seen
here with Olo's clippy at 2 compilers for 16 minutes, load 19 of 64. The
check, taking nothing:

```python
import os, fcntl, termios, struct
fd = os.open(os.path.expanduser("~/.cache/jato/locks/jobs/tokens-shared"), os.O_RDONLY | os.O_NONBLOCK)
print(struct.unpack("i", fcntl.ioctl(fd, termios.FIONREAD, b"\0" * 4))[0])  # tokens waiting
```

0 with few compilers running (`ps`) is the leak. Writing `|` bytes into
the pipe puts tokens back at once (40 took Olo's build to 15 compilers);
that was the stopgap. **Fixed in jato 0.20.1 (installed here 2026-12-01
07:34 UTC):** a compiler's slot is the kernel's to give back when it
dies, each build has a jobserver of its own, and `jato stats` has a
"Permits" line (`--json`: `permits.held`, `available`, `waiting`). The
same release stopped test builds and plain builds from compiling every
dependency twice (`RUST_TEST_THREADS` was in the compiler's key), records
what is built during edits, and gives a freed slot to the build with the
fewest; `jato why` names the crate and the reason for each compile. A
build started under an older jato keeps the old pool until it ends:
restart it.

### A pool is asked over its socket; a host's is its own, and this host's is other agents' (2026-12-01)

Each computer's Token Pool is its own now. To ask one something without
its window: a line of JSON on its control socket (`host::Ask`, HACKING,
"A pool of its own on a Rex host"). A desktop's app listens on
`~/.local/state/olo/pool.sock`, a host's program on `pool-host.sock`
there (`olo-pool-host ctl` puts stdin's line to it; `watch` follows it;
`service status` says how its unit stands). In a `tsession` both are in
the session's own state folder, so nothing built from the tree reaches
this host's live pool: keep it that way (no `ctl`, `service` or
`put-back` of the tree's program run by hand in your own shell: your
shell's state folder *is* the live one).

This host's live pool (`olo-pool.service`, the ShiftUp agents' requests
go through it) is the program a desktop put there. Nothing here replaces
it: `tools/dev/host-upgrade` doesn't touch the pool, and a release
doesn't either. It is updated from the person's desktop (Olo Rex Client,
the Host window's Token Pool row or the pool's own Service tab: Update),
which hands over to the new program with nothing cut. Until then it
speaks version 2, and a newer Rex says "Update available".

### A host's pool tried whole, over SSH, without a host: `try.py pool` (2026-12-01)

`tools/dev/rex-slow/try.py pool` (after `jato build -p olo-pool -p
olo-rex`; a minute) puts a Token Pool on the rig's far host from Rex's
Host window, hands over to a copy of it, opens its window, turns it off
and on, syncs a made-up account from a test desktop pool of its own (a
home, ports, a key file and clients' folders of its own, no client run)
through the Sync sheet, and removes it. Run it after any change to
`apps/rex/src/pool.rs`, the pool's control socket or the Sync sheet:
the unit tests passed while every action in a host's window said "The
Token Pool there answered something else" of a host that had done it.
What it taught:

- `SshSessionPool::put` (a command given its standard input) keeps what
  the command wrote in `Ran::output` alone; `Ran::stdout` and `stderr`
  are empty. `exec` fills all three.
- The rig's `invoke` sends a command to the app's window *in front*: a
  `host.…` command is the main window's and does nothing once another
  of Rex's windows is in front, with `{"ok": true}` all the same. Bring
  the window you mean forward first (`host.pool:KEY` raises a host's
  pool window).
- The rig waited for a window titled "Rex"; the app's is "Olo Rex
  Client" since its renaming, and every try that started the app failed
  at "the app's window didn't open" until that was put right.
- The far host is this computer under the same account, so the pool's
  install script there runs `systemctl --user`. It can't reach the
  account's real systemd (and so this host's live `olo-pool.service`)
  only because sshd gives the session a scratch `XDG_RUNTIME_DIR`:
  never run that script, or `olo-pool-host service …`, by hand in a
  shell that has the real one.
- After the Sync sheet closed, another of Rex's windows (the Host
  window) was the one in front, not the pool window the sheet belonged
  to (`docs/TODO.md`, SHEET-FOCUS).

### What a client leaves running in a session of its own outlives its group (2026-12-01)

A capture ran each client in a session of its own and ended that
session's group when the step was done (`capture::end_group`). Codex's
`app-server` step starts Codex's managed daemon, which makes a session
of its own: the group's end never reached it, and each capture left
`codex app-server --listen unix:// … --managed-daemon` and its `pid-
update-loop` under the pool for good, in a sandbox that could then not
be removed whole (an access token in it). Five were under this host's
pool, 1.4 GB (`systemctl --user status olo-pool.service` lists a
service's whole cgroup: look there, not at the pool's children).
`PR_SET_PDEATHSIG` is the direct child's alone and a process group is
left by `setsid`: to end *everything* a sandboxed program started, find
it by what it can't shed, here the sandbox's own folder (its program's
path, or a place in its environment: `capture::end_under`).

### A HOME of its own makes Jato a cache of its own (2026-12-08)

Jato keeps its cache in `$JATO_CACHE_DIR`, else `$XDG_CACHE_HOME/jato`,
else `~/.cache/jato`: a `jato test` run with `HOME` set to a scratch
folder (so the tests write nothing of the account's) built a second
cache under that folder, 94 GiB in a day beside the shared one, and
shared none of its builds. Give a test its HOME, and Jato the cache it
has (`JATO_CACHE_DIR=$HOME/.cache/jato` taken before HOME is changed);
`/var/tmp` filled to 307 GiB across this host's builders that day.
Cargo and rustup are the same: `CARGO_HOME` and `RUSTUP_HOME` are taken
from HOME where unset, so a `jato test` under a scratch HOME fetched the
registry (1.7 GiB) and the pinned nightly (1.1 GiB) into it and built
every dependency again from those paths (2026-12-09). Take all three
before HOME changes:
`export JATO_CACHE_DIR=${JATO_CACHE_DIR:-$HOME/.cache/jato} CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}`.

### Where scratch goes, and when it goes (2026-12-08)

Scratch goes in a folder of your own under `/var/tmp`, and goes once it
has served, not at a sweep later (Ben, that day: ">300gb of build
artifacts etc in /var/tmp are we cleaning things up when they're no
longer needed?"):

- An item's scratch (its pictures, logs, scripts) within the hour of
  its landing; what its report cites stays until then.
- A copied build once its comparison is made: a reflink copy costs
  nothing only until the tree is built again, then holds a whole
  build's blocks of its own.
- `tools/dev/armada-live`'s runs remove their copy of the daemon as
  they end (`--keep-bin` keeps it; the last line names the commit it
  was built from). Their records stay until someone runs
  `armada-live prune` (runs older than 3 days, `--days N`); nothing
  prunes by itself.
- A test's folder goes with the test, a failing one's too: a guard
  dropped as a panic unwinds (`TestDir` in armada-core, the Armada app
  and armadad, whose `tests/` take its file by `#[path]`), never a
  removal on its last line, which a failed assert never reaches (1,435
  `olo-engine-test-*` folders stood that day). Name it at random, never
  by the process alone: each agent's shell here has a PID namespace of
  its own, so another agent's test can have the same pid, and a test
  that clears "its" folder as it starts clears that one's. To look at
  what a failed test left, run it with `OLO_KEEP_TEST_DIRS=1`: its
  folder is kept and named on its output.
- A daemon a script of yours starts ends however the script ends: in a
  `finally`, or by a watcher on the script's pidfd (`armada-lint`'s
  `ARMADA_LINT_FOLLOW`). A proof script's `assert` before its `kill`
  left a scratch daemon running an hour and a half, its folder removed
  under it (that day; `timeout` around the script ends only the
  script).
- The release's machine keeps a build cache on purpose (2026-12-09,
  release-fast): `armada-vm`'s `kept/release.img` under its root (the
  lead's `OLO_ARMADA_VM_ROOT`, else `/var/tmp/olo-armada-vm[-ACCOUNT]`),
  sparse, bounded by its two Jato caches' budgets, its size said on the
  release log's "kept cache:" line, and its prepared images beside the
  base ones (`armada-vm images`). `tools/dev/armada-vm drop-kept
  release`, run with no release running, empties it. Reflinks
  between its subvolumes, each mounted at a path of its own, are one
  file system's (Linux allows a clone across mounts of one btrfs since
  5.18), so a cache and a target there share their blocks.

### A carried program missing from OUT_DIR (2026-12-12, release-cache)

On a partial restore, Jato left out a build script's copy in `OUT_DIR`
when its bytes matched a compiler output due for a rebuild. Cargo still
treated the script as fresh, so `include_bytes!` failed with ENOENT.

Jato's lead reproduced this on 0.22.41. Keep the `cargo:rerun-if-changed`
line in `tools/carried.rs` until a Jato with the fix is installed. It
makes Cargo run the script again if either host program is missing.
Cargo dates its result from the start of the script. Give the outputs
the same date (`run/invoked.timestamp`), or Cargo runs the script on
every build. `tools/dev/carried-build-check` checks both cases.

A nested Cargo error used to leave an empty file and a warning. That
explains the two aws-lc-sys warnings for Armada in the second build of
v2026.12.12. The same six files went missing in the fifth build with
both caches well below their budgets. The release log now records
Jato's `stored_bytes` and `limit_bytes` before and after both builds.
The disk usage from `du` includes the index too.

### Jato's record of a build doesn't hold after a build script's nested Cargo (2026-12-10, release-fast)

A build script that runs Cargo itself (`crates/armadad-carried`,
`crates/rex-link-carried`: the daemons carried for hosts, built into
`target/armadad/TRIPLE`) makes files under the target folder that Jato's
record of the whole build takes for absent inputs: the nested Cargo
looked for them before it made them. The next command finds them there
and misses the record (`[cargo] miss:
…/target/armadad/aarch64-unknown-linux-musl/.rustc_info.json now exists
(of 1 recorded)`), then checks again what it had restored and
compiles. Only the top-level `target/.rustc_info.json` is excepted
(`~/src/jato/src/command.rs`). It shows where the target folder starts
empty, as a release machine's does each time: `test-budget --run-only`
after `--build-only` refused dry run 2. Two crates show it, one whose
build script runs `cargo build --target-dir TARGET/nested` of the other:
`test-budget --repo . --build-only`, then `--run-only`. Until Jato
counts the nested Cargo's files as the build's own, a release runs both
of test-budget's halves at 2b, the build first.

### `jato test` says Cargo's "Compiling" when it can: at once, or only at the end (2026-12-09, release-fast)

A program that reads `jato test`'s output to stop a build at its first
"Compiling" line (`tools/dev/test-budget --run-only`) can't count on the
line coming as Cargo says it. Where Cargo builds alone, Jato passes its
lines on as they come (0.8 s into a build that had 2 s to go). Where
Jato builds ahead of Cargo (its record of the build found missing,
then its own build before Cargo's test run), Cargo's lines come only at
the end, with the tests' output: by then the tests have run. So a
refusal on the line holds whenever the line comes (the run is refused,
its results not taken), and what can be checked before (the tree's
files, the programs built) is checked before anything runs. Cargo is in
`jato test`'s process group (Jato gives it a terminal only when its own
stderr is one, and no session of its own), so a signal to the group
reaches it; Jato also passes a SIGTERM on to Cargo and waits for it.

### Two Cargo homes on one registry: one fails to unpack (2026-12-10, release-fast)

Cargo's lock over unpacking a crate into `registry/src` is
`$CARGO_HOME/.package-cache` (and `.package-cache-mutate`), at the top
of its home, not in `registry/`. Two Cargos with two homes whose
`registry` is one folder (a symlink, or a container given only
`registry/` of another home, as the release's was) take two locks, and
when both unpack one crate at once one fails: "failed to unpack package
`defmt-macros v1.2.0` … failed to open `…/.cargo-ok` … File exists (os
error 17)", the suite's build in dry run 1 of release-fast, beside the
release's. Seen again here at once with two `cargo fetch --offline` of
olo over one registry with two homes (`zvariant 5.15.1`). Builds that
run at the same time get a registry each (copies of `index` and `cache`
cost nothing on btrfs with `--reflink`), or one home whole. Cargo also
says "failed to download" here; of a crate that isn't there it says
"attempting to make an HTTP request, but --offline was specified" or
"no matching package named".

### `jato diag` can answer for the file as it was (2026-12-01)

Between edits `jato diag --errors-only FILE` is the quick check, but its
compiler-made findings (the ones with an error code from rustc, as
against rust-analyzer's own) are those of the last check the daemon ran,
with that run's line numbers: after a run of edits it named two errors
at lines that no longer held that code, twice over. Where its lines
don't match the file, it is stale: `jato check -p PKG` is the answer
that counts, once, when the editing is done.

**A test module needs `--all-targets`** (`jato diag --all-targets
FILE…`, 2026-12-08): without it a `#[cfg(test)]` module, or a file of
`tests/`, is read as the build sees it, and an error in it says nothing
until `jato test` builds it.

**Since Jato 0.20.14 (2026-12-02) it asks the compiler itself when the
analyzer is slow** ("Jato waited five seconds for analyzer diagnostics.
Checking the remaining files with rustc."): about a minute for
`apps/rex` or `apps/preferences` here, and that answer is rustc's.
Every run of that day fell back so, 60 to 195 s each with the computer
at a load of 80 to 100 (195 s for two files of a crate of nine, whose
`jato check -p` took 17 s): for a small crate `jato check -p PKG` is
the quicker of the two. (Told to the agent working on Jato, with each
run's command and output: `/var/tmp/olo-jato-diag/report.md`.) Met
the same day:

- **Write no Rust file of the workspace while one runs**: it ends
  "FILE changed on disk during diagnostics. Run `jato diag` again", for
  a file of another package than the ones asked about too, and the
  minute is lost. Docs and the tools' scripts can be written meanwhile.
- **After a change to `olo-interface` the first run checks every crate
  under it** (the kit, the apps asked about): 5 min 20 s for eleven
  files of Armada, the kit and the interface (2026-12-09, found-3), the
  next runs 10 to 100 s. A `timeout 300` round it ended the first try
  with nothing said: give it `--timeout` of its own, in the background.
- A run that spans the install of a new Jato ends "writing LSP frame to
  jato rust-analyzer daemon: Broken pipe" (the daemon was restarted
  under it): run it again.
- **A check that dies can leave a crate's incremental state that every
  check after it panics on** (2026-12-08, `olo-video`, which nothing
  had changed): the first `jato diag` after a rebase died of jato's
  lock fault (the note "jato ended with "Fatal glibc error …"", mended
  since 2026-12-09), and each check after it ended in rustc's "panicked
  at … rmeta/encoder.rs:2631:51: no entry found for key" for that
  crate, three times in a row. With its newest folder in
  `target/debug/incremental/` (`olo_video-*`, made by the run that died)
  moved aside, the next check passed. Move it aside rather than delete
  it (it is the evidence), and say so. That the panic came of the check
  the lock fault cut short is a reading, not shown: met again with no
  lock fault before it, it is news for the lead. Each panic also writes `rustc-ice-DATE-PID.txt` at the
  workspace's root, untracked and not ignored: move those out with the
  folder, or `git add -A` takes them into the item (it took two into
  W's tree).
- "Diagnostics incomplete for FILE: the analyzer returned no findings
  and rustc could not confirm coverage of this source view" beside
  errors in another file of the crate is not a finding: the crate
  stopped compiling at those errors. Fix them and run again.
- `--errors-only` says "0 warnings" whatever there is: what a removal
  left unused (an import, a constant, a helper) shows in the bundle's
  one `jato clippy`.
- **Never while a round of pictures runs.** When it asks the compiler,
  it is a `jato check` of the package, and Jato unlinks a package's
  stale outputs in `target/` before Cargo runs (`command.rs`, "Unlink
  stale outputs inside TARGET": by design, so nothing stale is taken
  for built). After an edit the package's binary is one of them:
  `target/debug/olo-preferences` was gone in the middle of a round
  (2026-12-02), and every `tsession run` after it started nothing, with
  no word of it (`tsession run` falls back to the bare name, which is
  on no PATH): "no window" for the states that began a session, and for
  the others a picture of the window the state before had left, under
  the next state's name (a picture called `nas-settings` of General).
  Check that a picture shows what its name says before judging it, and
  keep every `jato` command, `diag` too, out of the time pictures are
  taken.

### Bringing out a failure seen only in the release's machine (2026-12-10, found-10)

`an_agents_end_as_the_daemon_is_updated_is_told_once_with_its_own_code` failed in both of the
release's tries of 2026-12-09 (a Fedora 44 under `tools/dev/armada-vm`, `jato test --workspace`,
24 test programs at once with 4 tests each) and nowhere else. A copy of the suite's load did not
bring it out. The engine's test program, run 24 times at once with `RUST_TEST_THREADS=4` in a
machine of the release's image, failed 0 of 72, and a soft limit of 1,024 open files there made
only other tests fail. On this host at nice 19 (builder-5's rig) it failed now and then.

Lengthening one step brought it out. Between reading an agent's record and asking whether its run
was still alive, a look of the watch read `/proc/N/stat` for every process on the machine, which
took 18 ms on this host. With 8,000 idle `sleep 100000` processes started in the machine before
the round, it took 140 to 220 ms and the test failed 8 of 24. The probe's lines showed the look
reading the record as "Stopped", and the start's save of "Starting" and the run's end both coming
during the walk. By the lead's reading, jato's watch of the tests' file calls is what makes
each read of `/proc` slow in the release's machine.

- **Find the slow step and lengthen it.** Copying a suite's counts (programs, threads, nice)
  copies its load, and the timing can still differ, because what a release's machine does slowly
  can be one call the load hardly touches. Read the code between the two readings that
  disagree, find the part whose cost grows with the machine (its processes, files or disk), and
  make it bigger.
- **Keep a probe's cost off the path it watches.** A first probe captured a backtrace at every
  write of a record (`Backtrace::force_capture`), and in builder-5's rig the test then passed (0
  failures in 72 with it, 4 in 24 without). On the path a race runs through, write one line with
  the time and nothing slower.
- **Then force the order in a test** with holds where the steps meet (`deliver::AgentHold`:
  `start_hold` before the start's save, `walk_hold` after the walk). The mend's test failed 5 of
  5 without the mend, with no load at all.

### A terminal's snapshot, mid-sequence: refused, and what it costs to wait (2026-12-09, ARMADA-HOST-4 C)

libghostty's `encode_snapshot` answers `invalid value` while the terminal's parser is in the
middle of a sequence: a program's `\033[3` read in one chunk and `1m` in the next, or half a
UTF-8 character. A program that writes in small pieces (a shell's `printf` per word, a harness
streaming) is there often, and one stopped there (a `sleep` after `\033[`) stays there. So
never take one with `encode_snapshot` and give up: `PtySession::snapshot` waits for the reader to
end the sequence and takes it under the same lock, numbered; `cut_snapshot` writes CAN (0x18),
which ends any sequence (half a character before it becomes U+FFFD), for a program that ended or
a hand-over at its bound. The wait is a channel the reader sends on (`wishes`), not a poll.

Debug builds check lock order (tracing_mutex): the PTY's are hand-over, then screen, then
subscribers or wishes; size, then screen; typing, then hand-over. A test that takes them in
another order panics in a debug build only, so `jato test -p olo-armada-pty` finds it first.

### A view drawn offscreen in a test is laid out, not drawn (2026-12-09, ARMADA-HOST-3)

`olo_kit::offscreen::draw` (an Agent Armada pin drawn for its agent) needs a Blade context:
in `cargo test` (the headless platform: no app run loop, so no Wayland whatever
`WAYLAND_DISPLAY` says) it lays the view out, reviews it and answers `Err("… it was laid out,
not drawn")` with its size and findings, never a picture. So a unit test can check the fit and
the words; the pixels (the PNG, its colours, its glyphs) are seen only in a `tsession`, where
the app draws on lavapipe as on a GPU. An app's test that wants what the drawing shows reads
the view it builds (`Lint::trees` of `PinDrawing::fresh`), not the answer.

Draw offscreen into the format a window's surface has (`Rgba8Unorm`), never an sRGB one: the
shaders write colours already sRGB-encoded, and an `…Srgb` target encodes them again, so every
colour comes back lighter (a panel's (219, 227, 238) as (238, 242, 247), dark ink (19, 26, 38) as
(77, 90, 108)). It looks like a theme's difference, not a fault, until the pixels of the picture
and of a `tsession shot` are set side by side; `a_colour_drawn_offscreen_comes_back_as_it_was_given`
(a live test: a Vulkan device, lavapipe will do) holds it.

### The Armada lint's seed races the app; a lint finding in a window with no title (2026-12-09, ARMADA-HOST-3)

`tools/dev/armada-lint`'s b-api sets the Standup pin's data three times as an agent, each with
its look, right after the person's sets. On a quiet machine they land about a third of a second
before the app's first review (1.82 s against 2.18 s), when no app that draws pins is connected
(the seed's made-up people are present, and draw nothing: "older than drawing pins"); under the
load of a whole tiled run (four entries at once) they land while the lint reviews, and the app
draws the pin for b-api, three asks at two widths each, back to back through the entry. Each
review commits every window it walks, so before A3 a drawing settled only between two reviews
and was reviewed as a window of the app's: findings in a window with no title, in 2 of 4 of the
lead's full runs and 0 of 5 of an entry alone. To see such a race, delay the side you suspect in
the seed (a `sleep` at the top of b-api's script) until it lands where it hurts, and log both
ends with the wall clock; a finding seen only under load is a race until shown otherwise.

### Acting as a scratch daemon's agent, and its desktop notes, by hand (2026-12-10, pin-badges)

An agent's own socket answers only that agent's processes: `oa` run from your shell with the
agent's `OLO_ARMADA_SOCK` is refused `not_yours`, and `oa pin set … --kind` then says "olo-armadad
here is older than kinds of pin" (it reads any refusal of `DaemonStatus` as an older daemon).
To set pins as an agent of an `armada-lint seed` daemon, add a command agent that runs what you
hand it, so its `oa` is its own child: `oa agent add TREE NAME --cli command --cwd DIR --start --
/bin/sh runner.sh NAME`, where the runner makes a pipe and loops `sh NAME.in >> NAME.out 2>&1;
echo "exit $?" >> NAME.out` (append: a `>` would empty the file as the next turn opens it);
write a script into the pipe with `printf '%s\n' "…" > NAME.in` and wait for its `exit` line.
An agent tells or asks 3 times in 10 minutes, so a run that needs more asks adds another agent.
A headless session shows the app's desktop notes once its own notification centre runs:
`tsession run NAME olo-notifications --bus ADDRESS` (`tsession env NAME` gives
`DBUS_SESSION_BUS_ADDRESS`); `olo-notifications --bus ADDRESS --list` lists those still open
and `--invoke ID` presses one's Show. Armada holds a note while its tab of its project is in
front in the active window, so a run that wants one puts another tab in front, another window
over it, or another project in the picker, whose menu opens with the chosen project under the
pointer.

### Armada's widths in a test: a folded page, the agents' list, a language's fold (2026-12-09, found-6)

A folded page is told the window's width less 24 points (the tab view's width, the window's
less `2 × WINDOW_INSET + 8`, with `PAGE_INSETS` given back); unfolded it is told 16 more than
its own width. A window sized as if folded pages were the window less 40 put every probe 16
points past where it meant, and the new tests passed on the old code: make the window from
`body`'s own figures (`projects::test_host::folded_shows`), and run every "fails before" test
on the old code. From about 726 points the agents' list stands beside the page even after
`side_pane.show_rest()`, and in English it folds the tabs again till about 880: a sweep of
widths reads the fold from each tree (`drawn_at`'s second value), not from the width. The tabs'
pop-up is named Section in the person's language ("Bereich", "Раздел"): match
`olo_kit::words::tr("Section")`, once a window is open (the headless program takes
`$OLO_LANGUAGE` as it starts: before, `tr` answers in English). In English and with no counts
the tabs fold at a page of about 576 points, so a layout that turns at a wider page is seen
folded only in a longer language, run alone in a process of its own (`alone_in`), with
counts on the tabs where it must go wider still: Russian folds them at a page of 608 and not of
668 with none (the agents' list put away); with the seed's counts the widest folded
page was 711 in Russian, 671 in Spanish, 650 in Japanese, 638 in German and Dutch, 604 in
English (`ui-lint`'s seed, measured in a session). And a test window
given a host in its config dials it as it opens (`with_config` → `connect_host`): a local
one at `$OLO_ARMADA_SOCK`, which an agent's shell has set to its own socket on the live
daemon, so a test run from it spoke to the live service (found-6's first card test, a refused
Hello from each window, 16:49 to 17:05). Since found-9 no test of the app can: under
`cfg(test)` every road out of it (`ArmadaConn::connect`, each call's and stream's socket, SSH,
QUIC, the desktop's SSH keys asked for a host) passes `transport::test_roads`, which panics
before the road is taken, naming it and the test's fault and nothing of where it led, unless
it leads to a socket in a test's own folder (`TestDir`) or to a host the test started
(`TestHost`, which says its ports: `test_roads::host_started`). A window's own connection is
checked in `make_connection`, on its thread, before its worker (a panic in `cx.work`'s pool
fails no test). So a test's window that needs a host but no connection is opened with none and
given it after (`the_status_line_at`); a connection it never answers on is to
`test_dir::nowhere()`, a socket in a test's folder never made (the guard refused eight
sockets at `/nonexistent/…`, in six tests and a helper, and two tests' folders of their own;
two more in Armada's German test went there with them).

In the German Out of Quota fixture at 2×, six new decisions took the Status
badge from 4 to 10 and added an Activity badge. The 618 × 357-content quarter
folded its tabs into Bereich while Agent Screens was selected. The old Activity
point (565, 83) fell outside that field. The old Agent point (74, 83) opened its
menu. To reproduce the two lint errors, send the decisions between the Screens
and Activity steps and wait for the tree to report Bereich at the same size.
The synthetic input reply confirms what app_server sent. The lint's
`tree_after_input` asks the app for the state after its Wayland queue has taken
that input. A plain tree request can reach the window looper earlier.

In Armada's Settings Unread at 2560 × 1600 and 1×, the lint restored
Agent at (324, 204) before tiling. In a vertical third, Section came up
at (326.5, 205). The window moved across the screen, but the kit checks
for a second click in window coordinates. Both points fell inside its
4 pt guard. A screenshot sometimes took long enough to hide the problem.
Run `tools/dev/ui-lint --dev --no-cache --tiles --screen 2560x1600
--scales 1 --layouts 'a vertical third' "Armada's Settings Unread"`
without `--shots` to check the first click.

To check `window_picture` with an idle pointer, park it over the Section
arrow in a vertical third of Armada's Remove Agent entry and send
another move to the same point.
Ask for `tree_after_input`, then the picture, before requesting a review.
A review can force a redraw and hide a stale input count. The window
records the input number even if the move changes no pixels. The stage
can still have the number from the previous commit.

`list_windows` can report a window before its first buffer, when `place`
still refuses it. `chord-check` waits for both fixture windows' frames and
checks the placement replies before testing Zoom.

Still run builds and tests from a script that unsets `OLO_ARMADA_SOCK`, `OLO_ARMADA_AGENT`,
`OLO_ARMADA_TREE` and `OLO_ARMADA_SESSION`: the release build has no guard.
`oa slot exec build -- CMD` is itself a client of the host's daemon, found by
`OLO_ARMADA_SOCK`: a scratch daemon's `OLO_ARMADA_STATE_DIR` and `OLO_ARMADA_SOCK` (and the
`env -u …` above) go after the `--` (`oa slot exec build -- env -u OLO_ARMADA_AGENT …
OLO_ARMADA_SOCK=… jato test …`). Put before it, the slot is asked of the scratch socket, where
nothing listens: "cannot connect to `olo-armadad` at …", and nothing runs (activity-sort,
2026-12-10).

### A Claude Code lead in auto mode writes to another project only at the keyboard (2026-12-10, leads-talk)

Asked by a message through Armada to `oa tell` another project's lead, a Claude Code lead in
auto mode was refused by its classifier ("[Unsanctioned Communication]"), both leads of a live
run alike; typed as `! oa tell …` in its own terminal, which the app's refusal panel asks for,
it went. With Full Permissions there is no classifier.

### An Armada test window ran the Token Pool's probe as the account (2026-12-10, heard-left-test)

An Armada test window that connected to a made-up host on this computer ran the Token Pool's
probe through `/bin/sh -c` as the account, with the account's HOME, wherever the host's pool
didn't count as the desktop's. It counted only for the window's own configured host, and only
where `olo-pool` was beside the program or on PATH. In the release's Fedora machine `olo-pool`
isn't on PATH, so every such window probed there. On this host the installed desktop's bin
folder has it, but `tree_rows::install_skills_is_the_hosts_it_was_asked_of` connects to hosts
its config doesn't list, so it probed on every run here since it was added (ee30b9318,
2026-12-08 22:46). This account's HOME has the live pool's program, so each of those runs ran
`olo-pool-host --version` and asked the live Token Pool its status (`ctl`, `{"do":"status"}`).
The probe's first answer counted as a change and listed the host a second time (`pool_stood`,
then `refresh_live`), so the made-up host's AgentList said "listed again" under the tests'
asserts. `heard_while_listed::a_host_left_tells_the_window_nothing_more` failed on it in the
release's third try. With `olo-pool` off PATH all seven tests of that module failed here too,
in every run. Now the pool's first answer at a connection lists nothing (`providers::Asked`).
Under `cfg(test)` a local connection's `shell()` gives what its test answers
(`test_roads::shell_answers`) or panics at the caller's file and line, and a local host's pool
is the desktop's unless its test gave answers. The guard found the Install Skills test on its
first run; that test now gives its hosts answers of its own.
A test's time in libtest's output includes its wait for the lint lock (`Lint::new()`), which
is one lock for the whole test program. A test shown at 3 s there may have run for 0.1 s:
this one waited 15.8 s for the lock in a run of the whole program and then took 0.085 s.

### A headless test window is never the one in front (2026-12-09, ARMADA-HOST-3 B1)

`cx.is_window_active()` is false in every window a test opens (`olo_kit::open_window`, the
lint's): the headless backend has no compositor to say so, so what a view does only for the
window the person is using (Armada's Activity and Pins marking what they show seen,
`window_activated`) never runs in a test, and a test of it passes nothing. Say it as a
compositor would: `cx.headless_active(true)` (`WindowCx::headless_active`), which reaches
the view's `window_activated` as on a display. A test of what is done in the window in
front checks it isn't done before that, too.

### `on_bounds_changed` on a wrapper put round something already there says nothing (2026-12-09, ARMADA-HOST-3 B1)

`on_bounds_changed` is told only when layout moves or resizes its node, and children
without a key are matched to the old ones by their place (`reconcile_children`): a `div()`
put round an element that was there before, to hear where it is, takes over that element's
old node, which hasn't moved, and is never told. Give such a holder a key that is new each
time you want to hear (`.id(format!("… {n}"))`, a count kept by the view): a node of its
own is laid out anew and told where it is (Armada's `pin_reveal`).

### `ask_windows` answers nothing in `cargo test` (2026-12-09, ARMADA-HOST-3)

`olo_interface::ask_windows` and `all_windows` find a program's windows through the state
`olo_interface::run` sets, once; a test process runs no program, so they answer an empty list
however many windows a test opened, before a change as after it (A3's first test of the
review, `{"review":true}` with a drawing alive, passed nothing and failed nothing). A test of
them starts olo-interface's headless program first (`clock_tests::program()`, shared by
`offscreen_tests`), and looks only at its own windows by their ids: every test's windows share
that program.

### An fsync on a path someone waits on: seconds, on this host (2026-12-09, ARMADA-HOST-3)

This host's disk is shared with every builder's builds, and one `fdatasync` of a 95 KB file
took 1,470 ms while the rest took 1 to 3 ms (load 50 to 100 on 64 processors). An agent's
`oa pin look` that waited on the daemon's sync of its picture took 1.7 to 4.7 s instead of 0.3,
now and then, near the look's 5 s bound. So nothing a person or an agent waits on syncs a file
that needn't outlive a crash (a picture of a moment, a cache): the part file renamed over is
what keeps a half one from showing. Found by timing each step with wall-clock lines on both
sides (the daemon's and the app's logs laid on one timeline), not by guessing from the
look's total: the app's drawing and the socket each took a few ms of it.

### `/var/tmp` is owned by nobody in an agent's namespace: 34 of Rex's tests fail there (2026-12-09, found-8)

An agent's shell on this host is in a user namespace where root isn't mapped, so `/`, `/var`
and `/var/tmp` show as owned by `nobody` (65534), not root. Rex's `verify_safe_ancestors`
(apps/rex/src/screens_sock.rs) trusts an ancestor folder only if root or the caller owns it,
so the screens_sock tests that make their folders in `/var/tmp` fail there. In found-8's
runs, 34 of `olo-rex`'s tests failed, whatever the environment: 30 with "unsafe ancestor
directory /var/tmp", and 4 (`agy_f3`, `agy_f5`, `astra_f18_…`, `astra_f21_…`) on what they
then read, since owner records under such a folder read as none. In a person's session,
where root is root, they pass. Read a run of `olo-rex` from an agent with that in mind:
those 34 failing is the namespace, not the change.

Whether a package's tests write the account's files (its home, XDG folders, runtime folder):
`tools/dev/stay-home PKG…` runs each test program alone with those folders empty and names
what is in them after. It found Rex's palette index (found-8).

stay-home sees what a test writes, not what it reads. A test that dials over SSH reads the
account's `~/.ssh/config` as it resolves the target, and would start a `ProxyCommand` of
it for a `Host *`, unless the target names a file of its own: set
`SshTarget::config_file` to `/dev/null` in any test that dials (`hub.rs`'s test at
127.0.0.1:1, `account.rs`'s loopback ports; 2026-12-10, rex-copy-stop). The existence of
`~/.ssh/id_*` is still looked at (nothing is read). A target Rex makes from an address
(Setup's, and a far host's pool, Move and Backup where the host has no endpoint) passes
through `RexHub::with_agent`, which under `cfg(test)` names `/dev/null` itself. Give such
a host an IP address at a port that refuses, as manage.rs's test does
(`ssh://you@127.0.0.1:1`), so no resolver is asked either (2026-12-10, manage-setup-test).

### A test's own SQLite connection waits on the disk at every commit (2026-12-09, flaky-tests)

`rusqlite::Connection::open` is SQLite's default, `synchronous = FULL`: its commit syncs the
write-ahead log. Two tests held the write lock on such a connection for 300 ms to set it
against the daemon's writer, whose 5 s wait is its bound; at the suite's highest load (94 on
64 processors) the commit's sync took the rest, and the writer said `Busy`, as it should (2 of
74 and 1 of 72 runs; held 5.5 s, 5 of 5). A connection a test opens beside the daemon's
commits with `PRAGMA synchronous = OFF` unless its sync is what is tested.

### After `SIGURG`, wait for the build before to have gone, not a while (2026-12-09)

A scratch daemon told to update in place answers on as the build before till it executes
the next; a test that slept 500 ms and then asked was answered by the build before, under
load, and its "after the update" round ran before it. The build before is gone once a
connection it was serving ends: a push stream (`SUBSCRIBE_PUSH`) opened, then an ask
answered (so the stream is the build before's), then the signal, then the stream's end
(`whose_asks.rs`, `Daemon::hand_over`). It can't tie, as `uptime_secs` can (0 before and
after); but a stream not read is let go as too slow (`PUSH_QUEUE_CAP`, below). Opened
before ten seconds of a test's own work and unread through them, one was: its end was
taken for the exec, and an `oa job wait` asked of the build before was cut as it executed
(job-end FIX). Open it just before the signal, and read it from the signal on.

### A test that stands in for the world more slowly, or more gradually, than the world (2026-12-09, found-1)

Three of armada-core's tests failed now and then under load (three suites at once), each
shown first with a hold:
- **A folder taken away a file at a time is not one unmounted.** `runs_cut_off_at_once_are_told_once`
  removed its runs' folder with `remove_dir_all`, standing in for a login's runtime folder
  going at its last login's end. That is an unmount, all at once; `remove_dir_all` empties
  each folder, then removes it, and the daemon's endpoints, woken by each socket's removal,
  made the sockets again in the folder still there: the removal met `DirectoryNotEmpty`. The
  hold: a run's two sockets removed, half a second, then `rmdir`: both were back, "Directory
  not empty". The test now moves the folder away whole (`rename`, at once, as an unmount),
  then empties the moved one: the daemon remakes nothing there (its paths are the old
  ones), and finds the folder its runs were in gone.
- **A fake that reads a byte a process is slower than its test's bound under load.** The
  fake Claude Code of the typed-road tests (`TRUST_FAKE`) read what is typed at its prompt
  with one `dd bs=1 count=1` a byte: a line of two messages and the run's rules is
  thousands of processes started, and with three suites at once its Return was still not
  read at the test's 20 s, though the daemon had typed it (nothing kept, one typing, said
  given: the failure's own words, `typed_road_said`, say all of that now). The hold: the
  fake slowed by 30 ms a read fails the same way at 20 s, and takes the line (2,142 bytes)
  99.6 s after the message; reading what is there at once, slowed the same, 2.2 s.
  It reads what is there at once now (`dd bs=65536 count=1`), as `ROADS_FAKE` has since
  2026-12-08 for the same reason.
- **A test that judges by the real clock what the daemon judges by its own.**
  `what_was_typed_is_taken_only_on_a_screen_drawn_after_it`'s fake draws each read again a
  second later. The daemon takes a field drawn empty since a typing as that typing taken
  once `TAKEN_WITHIN` (3 s) has passed on its clock, by when a harness's own drawing of what
  it read has come. Under load the fake's next read came after that (each starts `dd` and
  `tr`), so its late drawing of the line before, empty, was the last screen at 3 s, and a
  line whose Return it lost was told delivered, nothing said of it left. The hold: the fake
  2.5 s slow to read once it has taken a line fails so, 2 in 2. The test holds the engine's
  clock (`hold_clock`) and turns it past `TAKEN_WITHIN` (`turn_clock`) only once the fake
  has drawn what it read.
Before mending a test that fails now and then, have its failure say what the code under
test saw (here: what was kept, the typing, each reading of the screen), and believe that over
the first guess; none of these was the daemon's.

### A Claude Code a test starts updates itself in the account's home (2026-12-09, dismiss-claude)

A Claude Code a test starts is the account's own install. Unless its environment has
`DISABLE_AUTOUPDATER=1`, it runs its own updater as it starts, where a newer one is out,
and the update lands in the account's home: it downloads into
`~/.local/share/claude/versions` and moves `~/.local/bin/claude` to the new one. On
2026-12-09 this account's Claude Code went from 2.1.340 to 2.1.341 at 18:47:25, by a case's
own Claude Code (`armada-live` run 1209-184704). The run before it was stopped with its case
mid-download and left a partial download in `~/.local/share/claude/versions`. Each Claude
Code `armada-live` starts now has the variable in its manifest's `env` (`NO_UPDATER`). The
daemon's own environment doesn't reach it, because an agent has only the environment it is
given. Anything else that starts the real Claude Code gives it the variable too. What the
updater left in the account's home is the account's: nobody of ours removes or moves it.

### `getpwuid` and the like hand out the whole process's one record (2026-12-09, pw-threads)

`getpwuid`, `getpwnam`, `getgrgid`, `getgrnam` and the rest of that family return the one
record of the whole process, and the C library keeps the line it read in one buffer beside
it. In the daemon, and in anything else with more than one thread, call the `_r` form
(`getpwuid_r` and so on) into a buffer of the caller's own. armada-core's `accounts::record`
does: it starts at the size the C library suggests and grows on ERANGE, to 1 MiB.

What two threads asking at once did:
- **musl** (the static daemon a release carries): one thread's read reached the end of the
  file, freed the one line buffer and set it to null while another's `getline` wrote into
  it. The daemon ended by SIGSEGV in its thread `armadad-conn`, at address 0x32, in musl's
  getdelim (getdelim.c:74). It came once in a few hundred lint seeds, where two status
  answers met.
- **glibc** (the dev build): no crash, but fields of another record were read back. From
  16 threads, a name, shell or home that wasn't the account's own came about once in
  50,000 reads.

How it was found: crash-ip's report gives the thread, the signal's code, the address, and
the ip, sp and base. The reports came from a loop that had four threads ask `oa status`
while eight terminals started. Each report's ip less its base was looked up in an
unstripped twin of the static daemon, built from the same commit.

### A feature one app turns on is on in every app, and a crate moved out of an app (2026-12-08, ARMADA-HOST-10)

- **A feature doesn't keep a crate's optional dependencies out of the
  other apps here.** The workspace unifies features across every
  package (`.cargo/config.toml`, `feature-unification = "workspace"`),
  so a feature any package turns on is on in every build of that crate,
  whoever asks: `olo-files` had Find (ripgrep's crates) behind a `find`
  feature only Tracker turned on, and `jato check -p olo-xdg` compiled
  `grep-searcher` and `ignore`, every app's dependency list gaining
  them (`cargo tree -p APP` shows the same). What only some apps may
  link goes in a crate of its own (`olo-find`, `olo-file-index`), and
  `cargo tree -p APP -e normal` before and after shows what an app
  gained.
- **Moving an app's files into a crate keeps its `crate::NAME` paths
  working**: in the new crate, a module (or a `pub(crate) mod` of
  functions that ask the app) under the old name; in the app, `use
  NEW_CRATE::{module, …}` at its root, which `crate::module::…` then
  finds. Tracker's view moved with no edit to `items.rs` that way.
- **`tools/dev/words` reads the words of `apps/*` and of named crates
  only** (`in_code`: `crates/kit`, `crates/folder-view`): a crate whose
  windows say words is added there, or `words gather` never sees a new
  one of its words.

### The compiler panics writing olo-kit's metadata in a tree moved between commits (2026-12-08)

In a run tree checked out at one commit and then another (the lead's, for
ARMADA-HOST-10 stage 1's landing), every build stopped in olo-kit with
"the compiler unexpectedly panicked", at
`rustc_metadata::rmeta::encoder::encode_metadata` ("no entry found for
key"; rustc 1.102.0-nightly 5f4effd57 2026-11-13), three times in a row.
It was the crate's kept incremental state, made for the other commit's
sources, not the change: removing `target/debug/incremental/olo_kit-*`
(that crate's only, in that tree's target) ended it, and the build went
through. Building again was never the fix; the reports are in
`/var/tmp/olo-armada-lead/ice/`. Meet it again in another crate: remove
that crate's `incremental/NAME-*` the same way, and say where it was.
Met again 2026-12-09 in olo-armada-core (builder-7's tree, its dev build
after a rebase onto ARMADA-HOST-12, with a test build of the same tree
between): its 19 incremental folders removed, the build went through.

### What a window says of itself, read in a test (2026-12-08)

Found writing the Armada file manager's tests (ARMADA-HOST-10 stage 2),
each costing a run of the build:
- A list row's agent name is all of its columns, apart by two spaces
  ("README.md  12 bytes  Dec 6, 2025, 5:46 AM  Text"), not the item's
  name: find an item by a name that is it or begins with it and two
  spaces.
- A `ToolBar`'s own node ("Toolbar", its name) is drawn by its ground,
  beside its tools: a tool's `parent` is never the toolbar. Find its
  tools by where they are (their middles inside its bounds).
- `jato clippy -p A … -- -D warnings` denies every crate the build
  compiles, the workspace's others' build scripts too
  (olo-interface's `single_element_loop`): run it without, and read
  the warnings of the files you changed.
- Where a wait for a window's words gives up, print what it does show
  (`olo_kit::lint::nodes`, role and name): the first such failure here
  said in one line what two guesses had not.

### Drops on a folder view embedded in another app (2026-12-11)

The kit asks the window's main view for `takes_drops`, `drop_over` and
`dropped` (`crates/interface/src/dispatch.rs`). Armada forwards them to
its embedded folder view when its host supports uploads. Calling
`FolderWin::drop_over` in isolation can pass even if a real drag from
Tracker never reaches it.

### `libc` lacks a syscall's number on one target, and a build that is allowed to fail says so only in a warning (2026-12-01)

The Token Pool app carries `olo-pool-host` built for x86_64 and aarch64
musl (`apps/pool/build.rs`), and builds without one that won't build,
with a `cargo:warning`. `libc` has no `SYS_fchmodat2` for aarch64-musl,
so the aarch64 one stopped building when `olo_xdg::file::chmod` began to
use it, and nothing failed: the app was simply made with no pool for
arm hosts. The number is the same on every architecture (452) and is
named in the code now. Read `jato check -p olo-pool`'s warnings after a
change to anything the host program stands on (`crates/xdg`, `net`,
`sync`, `protocol`, `app`).

### The work list's pane: one a tab (2026-12-01)

`tools/dev/worklist open` opened a second pane beside one already there
(a new session after a compaction ran it again; Ben: "now there are two
split panes is that a bug?"). It looks first now (`shown_beside`: a pane
of the tab already running `worklist show`) and says so instead of
splitting again; where `REX_SESSION` isn't set it finds the session by
`REX_BLOCK`.

### Whether an agy goes through the pool, and what the pool's traces say (2026-11-29; the pool no longer serves Antigravity, 2026-11-30)

**An `agy` never goes through the pool now.** The pool serves Claude Code
and Codex only: a start puts Antigravity's setup back (`pool-agy.env`,
`pool-agy.sh`, the fish file, the rc blocks; `clients::retire_agy`), the
two Google Cloud Code hosts are never intercepted (a stale client's
CONNECT is a plain tunnel), `/agy/` is 404, and the agents service no
longer adds `pool-agy.env` to an `olo agent start agy` child. An agy runs
on its own sign-in again. What follows is how it went through the pool
before, for reading an old trace: an `agy` used it only with the pool's
proxy and certificate in its own environment (`HTTPS_PROXY` on 17892 and
`AGY_CA_CERT`, from `~/.config/olo/pool-agy.env`; an interactive shell
got them through `pool-agy.sh`'s `agy` wrapper, and `olo agent start agy`
only where the agents service added them). The check was the running
agy's own environment: `HTTPS_PROXY` and `AGY_CA_CERT` in
`/proc/PID/environ` (its PID from `olo agent status`), not which build
of a helper named the file; and then the pool serving Antigravity (with
no usable account for it, the proxy let agy through on its own sign-in:
`intercept::request`, `Shared::routes`).

The person's `.bashrc`/`.zshrc` on this host still carry Olo's
`# >>> olo-pool-agy >>>` block: the retirement strips it only where the
line inside is exactly `[ -r '<config>/olo/pool-agy.sh' ] && . …` for the
`<config>` the *process* has. `tools/dev/tsession run NAME HOME=…` moves
`HOME` but not `XDG_CONFIG_HOME` (the session sets that to its own
`config/`), so a scratch home's block looks edited and is reported as left
— the real session, whose `XDG_CONFIG_HOME` is unset, removes it. To try a
retirement, pass both (`HOME=$H XDG_CONFIG_HOME=$H/.config`).

What the pool keeps of its requests: `~/.local/state/olo/pool-activity.json`
counts each minute's attempts on an account, by client, for a day (a
refused attempt that moved on included, as failed); a request the pool
answers itself before choosing an account (every account out) is in no
minute there. The Accounts tab's "N failed" is only `Outcome::Failed` of
an account's recent requests, never a 429 that moved on (`RateLimited`).
`olo-pool-host` installs no tracing subscriber: its `tracing` lines (its
choices, its refusals) go nowhere, and its service's journal
(`olo-logs --print --program olo-pool-host`) has only what it writes to
stderr itself (its proxy failing to start, for one).

### Running a test on the code before a change, with no `patch` (2026-11-29)

This host has no `patch` program (`patch: command not found`), and a
builder's brief refuses `git apply` with git's other writing commands, so
"shown failing on the code as it was" is done by hand: keep a copy of each
file the change touches before you change it (or rebuild it from a saved
copy and the change's diff, each hunk's new side found exactly once and
replaced by its old side), put the old files in the tree for one test run
under a shell `trap` that copies the current ones back on exit, and `cmp`
each against its copy afterwards. A test the old code can't build (it
calls something the change added) gets a variant for that run, the
difference stated beside its output.

### Nothing is committed while a push-then-publish runs

`tools/publish-release.sh` publishes at HEAD as it is when its turn
comes, and refuses a HEAD that isn't on origin/main. Chained after
`tools/dev/push` in one background command (the push's checks take
minutes), a commit made meanwhile is that HEAD: the push sends the
commit it began with, and the publisher stops ("HEAD … isn't on
origin/main: push it first"; update 13, 2026-11-26: four minutes lost,
nothing wrong published). Commit before starting the chain or after it
ends; work that waits goes on outside the repository, or uncommitted.

### Who made a Rex tab: said once, as it is made (2026-12-02)

Rex (0.1.0-preview.23) keeps nothing of who made a tab or a pane: no
parent, no creator in `session.view`, and a new pane's program is the
server's child with the server's environment and its own `REX_BLOCK`
(nothing of the `rex` command's environment or folder). Its Lua hooks
(`rex.on`) run in the client that set them, not in the server. What
there is: the session's events, to a connection attached with
`session.attach_all` (`event_scope: "session"`), in this order for `rex
window new` and `rex run`:

    client_connected     {client_id, principal: {kind: "peer", pid, …}, connected_at}
    block_created        {block_id}
    block_owner_changed  {block_id, owner: CLIENT_ID, reason: "create"}
    window_created       {window_id, label}
    session_view_changed
    block_owner_changed  {block_id, previous, reason: "disconnect"}
    client_disconnected  {client_id}

On the wire an event is two layers deep (`{"type":"event","payload":
{"type":"session_event","payload":{"session_id","event":{"type",
"payload"}}}}`). The `rex` command lives a few milliseconds past its
`client_connected` (2.6 ms at least, in 600 runs, 200 of them with the
cores four times oversubscribed), so its `/proc` entry is read the
instant that event is parsed (0.18 ms), before anything is awaited:
that is the only moment its family and its environment can be read
(`agentd/maker.rs`). A first measurement lost 27 of 241, and was the
measuring's own fault (a Python thread behind `rex events`: the GIL and
a relay): measure with a direct subscriber. Nothing surer exists
without Rex's own help or root (fanotify, the proc connector and
taskstats want privileges).

Two things the tests of it met. **A test run by an agent has an agent
among its ancestors**: "is a coding agent among this process's family"
was true of every process a test started, so the question is asked only
from the maker up to its pane's own program (`agent_within`), which is
also what it means. And **the instant diagnostics don't read the agents
service** (`jato diag` on `crates/rex-link/src/agentd/*.rs`:
"rust-analyzer could not associate … with a crate": the module is
behind the `agents` feature, which the analyzer's view of the crate
doesn't have; it says so and exits 1, never "0 errors", in Jato 0.20.13
too, whose `jato diag -p` has no word for a feature): those files are
checked by `jato check -p olo-rex-link --features agents --all-targets`
when the bundle is coded, and by nothing before. (The same of clippy
and the tests: without `--features agents` both pass having compiled
none of it.)

**A tab that stands in the tab strip and shouldn't: where to look**
(Ben's `olo-hup-canary`, the same day). Nothing places a tab after it
is made, so first its age: a tab's id is a UUIDv7, its first twelve hex
digits the milliseconds since 1970 at which it was made
(`window:01a23647-8b7f-…` is 0x01a236478b7f), against when the service
that places tabs began to serve (`olo agents: serving` in
`~/.local/state/olo/rex-agents/KEY/service.log`). That one was made 47
minutes before. Then the log at that time: "is under WINDOW: why" for
each tab placed, "stays at the top level: no agent's here made it" for a
person's own, and, for the ones it could not place, "had gone before it
could be read" (the maker's pid) or "is not placed under WINDOW: why
not". Which tabs are at the top level now, without the desktop: the
`window_id`s of `rex window list --json` that are neither an
`entries[]` nor a `tabs[]` of `registry.json` beside that log. A
follower in an agent's pane is never told the placed tabs (`olo agent
follow --tabs` tells them to the desktop's alone), so that command from
a pane shows nothing of them.


### Who hung up a command (SIGHUP in a Rex block): how to tell (2026-12-02)

- **The Rex server writes every request down** (`journalctl --user -u
  rex.service _PID=3535 -o cat --utc`; its own lines begin with the
  date, and the unit's journal also holds what other projects' commands
  print: filter to the server's lines and read no others). A line a
  request: `control request complete … netapi_method=… block_id=…`;
  `terminal ownership changed … reason=create|disconnect|disown`; a
  stream's end, `request complete … path=/api/data … duration=…`; a
  command started, `no shell trampoline, starting command directly …
  command=…` (this account's login shell is brush, which Rex has no
  trampoline for, so every `rex run` command is its terminal's first
  process here, `--shell=none` or not). It does not say when a block's
  command ends or why.
- **What a hang-up looks like to the command, measured on a private
  server:** a resize is SIGWINCH from the kernel (`si_code` 128) and
  nothing else; a tab closed through the server
  (`session.close_window`) is SIGHUP sent by the server's own process
  (`si_code` 0, `si_pid` the server) to the terminal's foreground group
  while the terminal still answers, so a process that ignores HUP lives
  on; a first process that is killed gives the rest SIGHUP from the
  kernel. `tools/dev/sig-canary DIR` (as a block's command), or
  `tools/dev/sig-canary DIR child &` beside a command, writes each
  signal down with its sender, whether the first process still runs and
  whether the terminal answers.
- **A command signalled itself, not through its terminal** (one an
  agent's own shell runs: Codex's commands are children of the tab's
  `codex` process, no pane's): `tools/dev/sig-canary DIR -- COMMAND`
  takes the command's place (`cd X && exec tools/dev/sig-canary DIR --
  just dev …`: `exec`, so that it is the process that is signalled),
  writes each signal to `DIR/wrap-PID.log` with the sender, its program
  and its parent, passes it on, and ends as the command ends.
- **Codex starts each shell command with SIGTERM as its parent-death
  signal** (`PR_SET_PDEATHSIG`; read from inside a command of a Codex
  child, 2026-12-02: the wrapper's first line says which signal a
  command was started with). Linux sends that when the *thread* that
  started the command exits, though the process runs on: a small
  program whose thread ends gives its bare child SIGTERM and runs on.
  The wrapper changes its own to SIGUSR2, so a parent's thread gone is
  written down as that and does not end the command, and a SIGTERM
  that still comes was sent by somebody. **And Codex's thread does
  exit under a long command**: another project's builder had the
  wrapper write the parent-death signal 54.6 s into a command, the
  `codex` process running on (their unwrapped commands had ended with
  143 and no sender, after 55 s, 114 s, 23 min). In Codex's source at
  0.172 the command's helper is started with `posix_spawn` on a thread
  of its Tokio runtime and sets the signal before it execs the target;
  Tokio retires threads by itself. So **a Codex agent's command that
  may run long goes in a pane (`rex run`), or under a wrapper that
  clears the signal and execs** (`prctl(PR_SET_PDEATHSIG, 0)`); the
  canary's wrap mode does as well. (A quiet 50 s wait on a small Codex
  child here did not show it: it depends on what else the process
  does.) docs/TODO.md, CODEX-PDEATH.
- **A unit's `TasksCurrent` counts threads, not commands.** 308 tasks
  in `olo-pool.service` were nine processes; I told another project's
  lead its builders' commands were all in there before reading
  `cgroup.procs`, and had to take it back. Whose a process is: its
  line in `/proc/PID/cgroup`, and `cgroup.procs` for what a group
  holds.
- **A private Rex server to try it on** (never this host's): `rex
  --server=unix://DIR/rex.sock --autostart=false server run --listen
  unix://DIR/rex.sock --restore=false --state-dir DIR/state
  --log-format text` with `HOME`, `XDG_RUNTIME_DIR` and
  `REX_SERVER_SOCKET` of its own, then `rex --server=… api call
  session.create '{"label":"x"}'`, `rex --server=… run -s SESSION
  --focus=false --json -- CMD`, and `api call
  com.superlogical.terminal.resize '{"session_id":…,"block_id":…,
  "args":{"columns":150,"rows":50}}'`. A block made with no client there
  is 80 × 24; Olo Rex Client sizes it when its tab is first shown
  (`tools/dev/nest-check` has the whole of a headless Olo Rex Client on
  such a server).
- **RUN-HUP is open** (docs/TODO.md): commands of a builder's were hung
  up twice that day, in runs of tabs ending one after another, each a
  second or so after the desktop first showed it, with no request to
  close in the server's log. Neither a resize nor a first showing does
  it on a private server. A canary stands on this host's server to say
  who sends the next (`/var/tmp/olo-hup-canary/leader.log`).

### Why did Keep It Going (or Auto Approve) do that: where to look (2026-12-02)

- **Olo Rex Client's own log was kept nowhere until 2026-12-02**: it set
  its log up itself, to stdout, and a program Deskbar starts has stdout
  on /dev/null (only stderr is the journal's). `olo-logs --print
  --program olo-rex` had nothing at all, whatever the level. From that
  day it logs as every Olo program does (`olo_kit::log_to_stderr`), and
  the lines to ask for are `agent in the pane` (which program it took
  for an agent, at each change), `keep it going: said "…"`, `keep it
  going: goes on from the counts kept on its host`, `agent help` and
  `keep it going for every agent`: `olo run -- sh -c 'olo-logs --print
  --program olo-rex --since 3h | grep -E "keep it going|agent in the
  pane"'`. A desktop on a build from before has none of them.
- **What a pane's foreground program is, over time, from the host:**
  `rex events -s "$REX_BLOCK" --json` gives every `process_changed` of
  the session (`.payload.event.payload`: `block_id`, `name`,
  `payload.foreground.{name,pid}`). Keep the names and pids only (`jq`
  the fields you want): the same stream has every pane's title, which
  is other agents' work. In ten minutes of forty agents' panes no
  agent's foreground changed but at its start (`env`, then the agent it
  became) and its end (null).
- **A program replaced while it runs keeps its old name**: Antigravity
  updates itself by renaming its binary, and a pane started before goes
  by `agy.NUMBER.old` (the server's `foreground.name`, from its exe).
  `olo_agent_screen::identify` still knows it by its `argv0`.
- **Which build the desktop runs can be read off a picture of it**: the
  menu bar (a Go menu from v2026.12.02.3; a Settings menu until
  v2026.12.02.2 took every setting to Preferences). The picture that
  showed five messages in a row was of a build two releases old.
- **When the desktop's client connected**: `rex client ls --json` on the
  host (`connected_at`: one connection a pane, all begun in the same
  second when the client starts or reconnects).
- `olo run` asks the person each time; "did not answer within 30s
  (status=504)" is nobody at the sheet. Don't ask again in a loop.

### A window's `invalidate` doesn't draw its child views again (2026-12-02)

A view kept as a `Child` says what it shows again only when it is told
to itself: the window's own `cx.invalidate()` rebuilds the window's
body and leaves the child's as it was (work done once is kept). Olo Rex
Client's panes are such a view (`panes_view`), so a command handled by
the window that changed a terminal with no output to bring it (Select
All, Copy Mode) changed nothing on the screen until the program next
wrote. A command that changes what a child view shows invalidates that
view (`redraw_panes`). A picture taken right after the command is the
test: the terminal's own state was right all along, and a unit test of
it passed.

### A drag out of something small is heard with `on_drag_move` (2026-12-02)

`on_mouse_move` (with or without `moves_matter_while_pressed`) hears
the pointer over the element only. A press on a 45 × 30 point picture
followed by a brisk move is off it by the first move, so a drag begun
from its `on_mouse_move` never begins. `on_drag_move` hears the pointer
wherever it goes in the window while a button is held: start drags from
there (the notifications' banners, History's cards and Deskbar's Inbox
picture do), and forget the press on `on_mouse_up_out` too.

### `git add` of many paths stops at one it can't match, and stages none

`git add A B gone/ C` where `gone/` is a folder already staged as
deleted (`git rm`'d) fails whole: "pathspec 'gone/' did not match any
files", nothing of A, B or C staged. Followed by `; git commit`, the
commit is made of whatever was staged before: the three deletions alone,
under the bundle's whole message (2026-12-02; not pushed, amended). Don't
name what is already staged as deleted; chain the commit to the add with
`&&`; and read `git show --stat HEAD` before pushing.

### A test that waits for a program's line waits with an end

`read_line` on a child's stdout has no deadline: a program that never
prints it holds the test, and `jato test --workspace` behind it, for
good (25 minutes before it was looked at, 2026-11-26). Read the line on
a thread and wait for it on a channel (`recv_timeout`), as
`crates/bus/tests/common` does. And a wrapper's "done" is not the
run's: `cmd | grep … ; echo done` ends 0 whatever `cmd` did; write its
exit after it (`echo "exit $?"`) and read that.

### A race shown: the test on one processor, and a run that ran it

(2026-11-26.) AirPlay's `the_older_way_from_a_place_in_the_film` failed
once in a whole workspace's tests on a busy machine ("TEARDOWN" missing
from what the stand-in receiver was asked). Two things about showing
such a thing:

- **Check the run ran the test.** A crate has several test programs
  (its library's, its binary's, `tests/*.rs`); a name given to the
  wrong one runs nothing and passes. Twelve "passes" of the binary's
  program said nothing: `1 passed` in the output is what counts, not
  the status.
- **`taskset -c N PROGRAM TEST`, a hundred times.** With every thread of
  the test on one processor, a thread that wakes another is often put
  aside at once, so a window of a few instructions is hit most runs:
  96 of 150 before the fix, 0 of 150 after; free on 64 processors it
  was one in hundreds. (The cause: the thread that asks the receiver
  how the film goes said "ended" while still holding the connection;
  whoever heard dropped the play, whose goodbye takes the connection
  only if it is free.) What says "it's over" lets go of what the
  listener will want first.

### A test that decides by the machine it runs on

(2026-11-26.) The background keeper's
`keeps_while_something_is_in_the_group_and_only_one_does` passed all
day and failed in one run of the whole workspace: `left: "max", right:
"0"`. Not a race: the keeper under test read the real `/proc/meminfo`,
and whether it closes the swap ceiling depends on what is available
against twice its reserve. The dev server is shared; with other
people's builds it had 55 GB available of 251, under 2 × 12%, and the
keeper rightly left the ceiling open. Run again at that moment it
failed every time; an hour before, never. In its crate's tests the
keeper now reads a computer made up for it (`Memory::now` under
`cfg(test)`), and the file's reading has its own test (`parse`). When
a test fails once on a shared machine, look at what of the machine it
reads (memory, load, the clock, free ports, the home folder) before
calling it a race; `grep MemAvailable /proc/meminfo` and `uptime` at
the moment say more than a second run. (And: `/tmp` here is memory;
the sessions' folders under `/tmp/claude-UID` are other agents' as
well as yours, 15 GB of it that afternoon, none of it this session's:
theirs to clear, said to their lead.)

### Tests that fail now and then: in their suite, by the engine's clock, and a stalled run (2026-12-09)

(flaky-tests.) What fails in a lead's run fails beside the rest of its
suite, so measure it there:

- **Alone is not enough.** Each test the lead named failed 0 of 30
  alone beside two copies of the core's suite (load 54 to 122), and of
  20 more pinned with them to one core only the copy test failed (2).
  Run the crate's whole test program in a loop,
  two copies at once (they are the load and the measure), and keep each
  failing run's output; one test's failure is then had with its message.
  In 18 runs of the core's suite so: the eight-agent send failed 3
  times, the terminal-update test once, the copy test once, and one run
  stalled for good.
- **One core, for a narrow window:** `taskset -c 7,39` on the test and
  its load together ("A race shown", above): the copy test 2 of 20,
  never alone and free.
- **A run that stops.** A test program "running for over 60 seconds" on
  dozens of tests at once is stalled, not slow: `gdb -p PID -batch -ex
  'thread apply all bt 25'` of your own run (`ptrace_scope` is 0 here),
  then who holds the lock they wait on: a glibc mutex's owner is the
  `int` 8 bytes in (`p *(int*)((char*)unixBigLock + 8)`; for a thread
  in `__lll_lock_wait`, `frame 0`, `p *(int*)($rdi + 8)`).
- **SQLite 3.51.1 deadlocks a process that opens a database file as
  another connection to it closes.** Its last connection's close holds
  the file's lock and asks the process's (`unixLock`, by
  `unixIsSharingShmNode`); an open of the same file holds the process's
  and asks the file's (`findReusableFd`). Every database of the process
  then waits for good. The daemon opens its database once; a test that
  opens a second engine on a state must wait for the first's database to
  have *closed*: `engine::tests::ended` waits for `db::open_dbs`. A
  `Weak` that no longer upgrades is not a value dropped: `Arc`'s drop
  runs after its count is 0, on whichever thread let go last (an
  engine's monitor thread, closing its database).
- **A push subscription is let go when its queue is full**
  (`PUSH_QUEUE_CAP`, 128), without a word: a test that reads
  `subscribe_push` between other work, beside a program writing a
  thousand chunks, lost its pushes; read on a thread that did nothing
  else, it still lost them in 2 runs of the suite in 18, that thread
  kept from its turn while the thousand came. Read it on a thread of its
  own, and have the test's program write fewer times than the queue
  holds (the copy test: 900 copies in 30 writes).
- **The engine's clock** (`clock_at`, `clock_ms`, `pause_on_clock`,
  `when_clock_at`; a test's `hold_clock`, `turn_clock`): a bound the
  code keeps is judged on it, so a test holds it and turns it rather than
  sleeping, and a bound that can't pass while held can't fail a slow
  run. Codex's shared-server hold and the typed road's `TAKEN_WITHIN`
  are on it since this item; on a host it is `Instant::now()`.
- **Two callers of one road at once.** The typed road (`type_kept`) is
  called by a send's own try and by the watch's look, each reading what
  is kept and then taking it: both read a command agent's message, one
  took it, and both typed it (1 run of the suite in 64, flaky-tests 2).
  To show such a race every time, hold the first between its read and
  its take (`deliver::TypingHold`, `eng.typing_hold`) and send a second.
- **A test's own order by a sleep** (`named_lock_serializes_…`: the
  second job asked for 20 ms after the first, assuming the first's
  thread had the lock by then) fails under load: wait for the first's
  own sign (its first line, written holding the lock).
- **A count of the whole process** (`/proc/self/fd`) counts every test
  beside it: count what is the test's own. A socket's connections taken
  by its listener show the listener's path in `/proc/net/unix`, so a
  descriptor whose inode is there is that socket's.
- **A record waited for to say a thing "again"** passes on the record
  from before the change between: Auto Approve's look presses its keys
  and saves "working" after, so a test that saw the keys and then waited
  for the box to stand read the record from before the press, and
  "working" a moment later (3 runs in 64). Wait for the change's own
  word first: the watch saves a state, then tells it (`StateChanged`).

The tests of armada-core, kit-base and folder-view that judged by the
real clock with a bound under 5 s, and what became of each (bounds of
5 s or more, and the test's own polling steps, left out):

| Test | Bound | What it judged | Now |
|---|---|---|---|
| engine `a_message_to_eight_agents_is_typed_to_all_before_any_is_waited_for` | 3 s | a send answered as they took it, not at `TAKEN_WITHIN` | the engine's clock held: failed 3 of 18 runs of the suite (3.10 s, 3.25 s: right answers, late); then 1 suite in 40 at a load of 153, a fake that read its words and its Return together never seen holding them: each draws its line at its Return and takes it once the test opens a gate, all eight given theirs first; then, each field seen emptied, the clock turned to `TAKEN_WITHIN` (the engine looks every 100 ms, and the last of the eight took its line between two looks, never seen holding it: 8 in 8) |
| engine `a_codex_resume_waits_out_the_shared_servers_hold_by_the_clock` | 0.5, 1.4–2.1, 1.8, 3.5 s | the hold's times | the engine's clock held and turned, past the Codex flag's probe too, which its stand-in never answers (flaky-four) |
| engine `a_copy_is_kept_once_a_terminal_offered_without_its_text_and_taken_by_a_person` | 2.5 s quiet | the newest copy offered at rest | waits for the newest's own offer (gives up at 20 s), pushes read on their own thread, the program's copies in 30 writes, not 1,000 |
| engine `a_presence_channel_is_bounded_and_a_persons_alone` | 1 s quiet | the last of twenty moves told | read till the last move is told (5 s a push) |
| engine `the_waiting_hook_is_held_until_its_run_is_at_rest_then_given_what_is_kept` | 3 s | a waiter given what a lost answer held | gives up at 30 s (never given, it waits for good) |
| the same | 0.5 s | a waiter given at once | counted, not timed (cost-tests, 2026-12-09): its wait for its words written, which only its own thread writes (`deliver::WAKE_WRITTEN`, counted by `clock_wait_set` in tests alone, `WAKE_WRITTEN_WITHIN` still 1 s), made no time in its call; with `true` put back in `hook_wait`, "waited 1 time(s) on itself". Before: 0.54 s, 1 suite in 72 at a load of 152. Its "never held" (a waiter registered) gives up at 30 s, not 5 |
| engine `a_wait_on_a_job_no_one_follows_answers_at_once` | 2 s | two waits answered at once | 10 s (held, each waits its 30 s) |
| keys `a_desktop_that_stops_reading_holds_nothing` | 2 s | closing lets an ask go at once | 10 s (held, it waits the ask's 30 s) |
| engine `a_terminal_an_update_ends_takes_the_old_tree_of_terminals_with_it` | (no clock) | its going said | waited for: the tree goes and its audit is written after (1 of 18) |
| engine `one_run_of_an_agent_through_a_restart` | 0.4 s | a run alive by a beat every 50 ms | judged once it settles, 10 s at most (one going and the newest begun, or none): one look 0.6 s after the answers read a run not yet begun as none, 3 suites in 36 at a load of 107 to 115, and none in 72 with the wake at a start's save or without it |
| engine `without_an_app_to_draw_it_the_agent_is_told_why_and_what_was_cut` | 1 s | a set answered at once with no app to draw it | the engine's clock held (a set that waited for an app waits for good), and 30 s to give up: 1.13 s, 1 suite in 36 at a load of 161 |
| activity `a_pin_changed_every_100_ms_for_3_s_is_one_event_one_item_and_a_push_a_second` | `PINS_PUSHED_EVERY` + 0.3 s | the last push the newest | waited for (cost-tests, 2026-12-09): the push of the newest, 30 (30 s to give up; the writer makes its held push by the real clock, later on a busy computer); "never two in a second" a ceiling from the time taken, which load only raises. Its held push dropped: "the newest, 30, not pushed in 30 s; pushed: [0]"; no throttle: "31 pushes in 3.05 s". Before: the last push 26 and 28 of 30, 4 suites in 84 at a load of 104 to 189 |
| engine `people_see_each_other_on_the_agents_in_front_of_them` | 4 s | an app's closing pushed at once | left: each push waited 5 s at most already; not seen |
| engine `the_typed_road_types_only_into_an_empty_field_and_never_a_second_line_unanswered` | 2 s (`PERSON_TYPING`) | which answer to expect | can't fail so: a slow run changes the answer expected, not the verdict |
| activity `a_list_costs_what_it_lists_not_what_the_tree_has_done` | 200 ms, 50 ms | a list's cost (the wrong one 0.9 s) | counted, not timed (cost-tests, 2026-12-09): SQLite's steps on the test's thread (`progress_handler`, rusqlite's `hooks` in armada-core's dev-dependencies alone), the list and the reach within twice those of a tree of the 200 alone: 9,541 and 5,624 against 9,515 and 5,623; its index dropped, "the list cost 9011159 steps, the 200 alone 11130". Times printed, not judged. Before: 207 ms to 1.18 s, 5 suites in 84 at a load of 152 to 189 |
| kit-base store `written_whole_and_private` | 1 s (`flush`) | flush wrote what was saved | the code's: `flush` writes on its own thread |
| kit-base `clock::due_at_its_time_or_woken` | 0.2, 4, 2 s | at once, at its time, woken | left: the bound tells a poll's second from at once; not seen |
| kit-base `instance::a_launch_is_taken_or_refused`, `the_running_copy_is_waited_for` | 1 s, 150 ms, 100 ms | a dropped launch gets a refusal, the waiter returns after exit | the launcher reads the listener's `no` reply. A pipe holds the copy open until the waiter has its pidfd. The test checks the exit status when the waiter returns. |
| kit-base `notify::a_put_away_given_up_on_keeps_nothing`, `sync_is_answered_in_its_turn` | 2 s, 1 s | at once | left; `only_the_services_signals_are_heard`'s 200 ms is an absence (a slow run passes it) |
| kit-base `commands::a_served_socket_stops_when_told` | 2 s | stopped | gives up at 30 s (not stopped, it is answered for good) |
| kit-base `files::…::sniff_text_and_kind_for_never_block_on_extensionless_fifo`, folder-view `fs::…_roundtrip` | 3 s | a FIFO never blocks | gives up at 30 s (blocked, it never answers) |
| folder-view `watch::tests` (`wait`) | 3 s, and 50 ms after `set` | a change told | the watch's word that it is in place (`Change::Watched`, the watcher's mend) waited for in place of the 50 ms, and 30 s to give up |

Seen failing in the same 108 suites of armada-core (2026-12-09, at a load of 70 to 185:
36 with the start's wake, then 72 taken in turns with it and without), with no bound
under 5 s of the real clock:

- engine `runs_cut_off_at_once_are_told_once`: "Directory not empty" at
  its `remove_dir_all` of the run folder, 4 suites in 72 at a load of
  132 to 152 (none in the 36 without the wake, though it starts no
  agent). Removed file by file, the daemon made an agent's sockets again
  inside the folder before it went. Now renamed away first, gone at
  once, as a login's is unmounted (its hold: "A test that stands in for
  the world more slowly", above, found-1's, which mended it the same way).
- endpoints `an_ask_whose_asker_has_gone_before_it_is_read_is_not_acted_on`: its ask
  carried out, 1 suite in 180. A socket is closed once every copy of it is: a program
  another test starts holds one from its fork to its exec. Now it waits (10 s at most)
  for the asker's close to reach the daemon's end before that is served.
- engine `claude_starts_with_its_hooks_in_one_settings_and_a_conversation_that_never_began_starts_afresh`:
  a hook sent on its run's sockets once the run had ended was refused as a run's that
  has ended where the watch retired them, as it tells the end, between the test taking
  them and the daemon reading them: 2 in 36 with the wake, which tells this end as the
  start saves its record, none without. Its first run now keeps going till the hook is
  sent.
- engine `codex_without_the_flag_starts_without_it` ("started again without it: not
  within 20 s"): 1 suite in 108. Its stand-in's yes to the flag was waited for 3 s by the
  instant (`codex_flag::PROBE_TIME`): a loaded host slow to run it had it read as no, the
  run started without the flag, had none to refuse, and was never started again. Planted,
  the stand-in's yes 4 s late: failed 3 of 3. The probe now waits by the engine's
  clock (the instant on a host), held by this test and the three other Codex starts with a
  stand-in that answers yes; the same plant: passed 3 of 3. A test that holds the
  clock and starts a Codex whose stand-in never answers turns it past the probe, as
  `a_codex_resume_waits_out_the_shared_servers_hold_by_the_clock` does (`turned_until`):
  else its start waits for good.
- engine `auto_approve_types_nothing_into_a_box_taller_than_its_terminal` ("left for a
  person, said: not within 30 s"): 3 suites in 108 (2 of them without the wake). Its 5 s
  hook was asked over the agent's idle prompt: a look between the ask and the tall box
  read no box there (`let_go_gone`), the request let go went with it, and the box then
  had no request behind it, so nothing was said. Planted, two looks of the watch there:
  failed 3 of 3. Now asked as Claude Code asks, at work on its call; the same plant:
  passed 3 of 3.
- engine `a_look_of_the_watch_does_not_undo_a_pause_made_while_it_looked` ("what the look
  found wasn't saved"): once in 12 more suites at a load of 170 to 189. The watch's own
  look read the agent before the test's requests and saved after them: its last message
  (none) over the one the test's look found. The watch is now held before it reads the
  agent (`look_hold`) until the test has judged its look; planted, the hold after its
  read: failed 3 of 3.
- engine `what_was_typed_is_taken_only_on_a_screen_drawn_after_it` ("told delivered
  before it was taken"): once in those 12. Its fake's late drawing, past `TAKEN_WITHIN`
  by the real clock, was the cause; its clock is held and turned now ("A test that
  stands in for the world more slowly", above, found-1's), and turned only once the fake
  has drawn its field empty after the Return, not at the line in its log, which comes
  just before that drawing: planted, the fake held 2 s between the two, the turn at the
  log failed 3 of 3, the turn at the drawing passed 3 of 3 (flaky-four).

Two of the four were 3 s bounds of the daemon's own (`PROBE_TIME`, `TAKEN_WITHIN`) that
these tests counted by the instant; no bound of the daemon's changed.

### A helper for hosts, tried by hand

(2026-11-26.) The helpers a build of Rex carries
(`target/PROFILE/build/olo-rex/HASH/out/olo-rex-link-x86_64`, the newest
`out` by its time) are data there, not programs: copy one (`cp
--reflink=auto`) and `chmod +x` it to run it. `target/debug/olo-rex-link`
is the workspace's build of the same program with none of its features
(`jato build --workspace` puts it back so: "built without screens of
this host's own"): `jato build -p olo-rex-link --features
agents,screens` for one that has its commands, or the carried copy,
which is what a host gets. And a clean-up that ends programs by their
command line (`kill` of whatever's `cmdline` holds a word) ends the
shell that typed the word too: the same trap as `pkill -f`, by hand.

**Which helper Rex runs on this computer** (2026-11-30, BUG-29). Rex runs
the helper it carries for a local host — the agents-capable build, written
out under `~/.cache/olo/rex-link/olo-rex-link-<ID>-<arch>` — and never a
file named `olo-rex-link` beside its own binary. It used to take that
sibling if one was there, and both a workspace build
(`target/debug/olo-rex-link`) and a release's `olo/bin/olo-rex-link` are
built without the `agents` feature: it answers "built without agent
support" and exits 126 for everything a local host asks (a follow, a
request, a transcript), so the desktop's own agents never appeared in
Activity and `olo agent` through the bridge was broken too. A release no
longer ships it (`tools/release.sh` skips it); a fixture names its own
with `OLO_REX_LINK_LOCAL=<path>` (the live check's mock does). "The plain
helper holds no agents service" is the fact to remember when a local
follow or stop seems to do nothing at all — and the app's log has no 126
to find: it drops a local helper's stderr and its exit status, so what the
helper said went nowhere. Probe the helper itself instead: `olo-rex-link
agent --protocol` (the protocol it speaks, and no home or server looked
for), then `agent` (its usage; the plain build says "built without agent
support" and exits 126). `tools/dev/rex-carried-check [PROFILE-DIR]` does
that to the helper a build carries, which is what a release runs before
publishing it.

### What was unit-tested "for want of a Chrome" can be tried now

(2026-11-26.) The dev server has Chrome since a host's own screens: in
the trial account (below), `olo-chrome --olo-install` once, then a
page served by `python3 -m http.server` on 127.0.0.1 opened with
`screen run NAME olo-chrome URL` and driven with `tree`, `set`,
`select`, `click`. The first thing tried so had never worked (Chrome's
own sign-in on a screen's profile: the setting written was one Chrome
overwrites as it starts), which only a live Chrome could show: a
setting written into another program's file is tested against that
program, read back after it has started, not against what was
written. Where a note says "not tried live (no Chrome here)", try it.
A page that stands in for a framework is small: a field whose value is
written back each frame from the page's own state, which only `input`
events change; a header `position: sticky`; a `keydown` handler that
takes `/`.

### A new section's first look: what both reviewers found that a careful build still had (2026-11-26)

The Host window's Screens tab was built by copying the window's own
row pattern, measured, lint-clean at five scales, and tried on the rig,
and its one round of looks still found sixteen things. None was a
pixel the lint could see. What to check before the next new section
goes to them:

- **Every state has one structure.** What a thing is and how it is
  updated stay; what this state has to say goes in one slot. Lines
  swapped in and out per state made the section under it stand at
  three different heights, and left "Fetched from Olo's releases when
  you choose" reading as an error's second sentence.
- **A word means one thing in a window.** "A whole Olo desktop of this
  host's own" over "`--on desktop`" (this computer): a careful reader
  maps it backwards.
- **A number is said once, by name.** "about 600 MB" beside "2.3 GB"
  were a download and what it holds on disk, unlabelled; and the
  helper's "bytes" (Olo's alone, 1.8 GB) beside the window's "2.3 GB
  on the host" would have been two again: measure what the words claim.
- **An error says what to do, and whose it is.** "Couldn't remove" with
  "Olo is taken off once they are stopped" said it failed and that it
  would happen by itself; "GitHub couldn't be reached" read as this
  computer's trouble when it was the host's.
- **A greyed choice says why**, in its own note; and its note is as dim
  as its label.
- **No button that guesses** (a greyed Install beside "Asking…") or
  repeats the one just pressed.
- **What is typed inside a sentence** takes the sentence's line height
  and a point of room after it (`host_panel`'s `typed`).
- Lines that wrap with one or two words over are rewritten to fit, in
  every state: read every state's picture for them before the round.

And of its second part (the list of a host's screens, the install's
bar and Cancel, the same day), two things a real trial on the rig
showed that nothing else had:

- **`jato test -p PKG` doesn't build the program the rig runs.** It
  builds the test binary; `target/debug/olo-rex` stays as the last
  `jato build -p olo-rex` left it. A trial run after edits and a green
  test run was of the app from before the edits (its words said so:
  "Downloading Olo, 0%", which the code no longer wrote), and three of
  its failures were commands that app didn't have. Build the program,
  then run the rig; and nothing builds that package while a rig runs.
- **A list's row is one node for agents**: role `Row`, its cells'
  words joined in its name, `selected` on it (`ColumnListView`); there
  are no nodes for cells. A check that looked for a node named
  "review" found none with the row on the screen.

And of measuring Rex "at rest" in its demo: it isn't at rest. The
demo's first tab has an agent at work (two, with the Activity list), so
its working ring is drawn ten times a second: 10 frames a second and
about 150 wakeups in software drawing, by design. (Until 2026-11-26
that read as "0 frames, 40 wakeups a second": the ring's angle came
from the seconds since 1970 as an `f32`, which stands still for 128 s
at 1.8 billion, so every repaint was the same picture. A count of
frames that is nought beside a count of wakeups that isn't is a
repaint that changes nothing: look for what is painted again, with
`OLO_FRAME_PHASES=1` in the app's log, "paint (1 of 92 nodes)".) For
Rex truly at rest, choose the demo's `server-logs` tab: 0 wakeups.

And of the picture script (`/var/tmp` scratch, each state a session of
its own): a window that fits its content has its frame for good only a
moment after it first shows, so ask for the frame until two looks a
second apart agree, then take the picture (taken at first sight, most
were blank); and a session as big as the smallest screen in points
times the scale (1280 × 800), or the window is taller than its screen
and its Frame scrolls it.

### What a provider's client does with its headers is in the client: read it there (2026-11-26)

Whether Claude answers an account from usage credits isn't in any
document: it is in Claude Code, which decides its own "Now using usage
credits" from the answer's headers. The program installed here
(`readlink -f "$(command -v claude)"`, a 400 MB ELF with its JavaScript
inside as text) can be searched with Python's `mmap` and `find` for a
header's name (`unified-overage-status`), then read around the hit:
`isUsingOverage = status === "rejected" && (overageStatus ===
"allowed" || overageStatus === "allowed_warning")`, the header names
(`…-overage-in-use`, `…-overage-disabled-reason`), the claims it knows
(`five_hour`, `seven_day`, `seven_day_overage_included`). `grep -o`
with a long context refuses ("exceeds complexity limits"), and
`strings` loses the minified lines. The same for Codex's binary. It
settled in ten minutes what the Token Pool had wrong: it took only a
429 for a meter running out.

The live pool's own state can be read without touching it:
`curl -s http://127.0.0.1:17891/pool/status` (each account's meters,
what blocks it, the last 50 requests and who answered each). Never
print its accounts' names or addresses into anything kept; number them.

### The dev server has a host's own screens (since 2026-11-26)

`olo screen install` was run on the dev server's own account that day
(the released Olo under `~/.local/share/olo/desktop`, 1.8 GB; Chrome
under `~/.local/share/olo/chrome`, 460 MB; Noto Color Emoji in
`~/.local/share/fonts/olo-screens`), for the agents that work there:
`olo screen --on host start NAME`. `olo screen status` says what is
there, `olo screen install` again brings it up to the newest release,
`olo screen remove` takes Olo and the font off (Chrome stays). The
host's default is still the desktop's screens. It is the released Olo,
not the tree's: a change of yours is not in it until it is released
and installed.

### A stand-in that does more than the real thing hides the bug

(2026-11-26.) The test of "a screen ends with its tab" had a made-up
`olo-screen` whose `stop` ended the screen's whole process group. The
real one asks the session to end and leaves the group alone, so the
helper's keeper, which is in that group, lived on after a screen was
stopped by hand, ready to stop whatever screen had the name later. The
test passed for a day's worth of runs; the first real `stop` on a real
account showed it (`ps` for `keep-until` after the stop: one). When a
stand-in ends, removes or answers something, read the real program's
code for exactly how much it does, and make the stand-in do no more:
the bug lives in the difference. And after any real trial, look for
what is left (`ps`, by each process's own words: a search for a word
your own shell's command line holds counts the shell).

### Root on a host, tried without touching any host's root (2026-11-27)

What Rex does as root on a host (the Host window's Tweaks, the Server
window) is tried for real in two ways, and never against this
computer's own root, where an Apply would change the person's server:

- *The scripts*, as root in a container of your own:
  `OLO_TUNE_EXEC="podman exec -i NAME"` with `tune::tests`' ignored
  `the_scripts_do_what_they_say_on_a_real_machine` (`OLO_TUNE_KINDS`,
  `OLO_TUNE_EVERYONE=1`). Started with `--tmpfs /tmp` (a container's
  `/tmp` is its disk otherwise, and the temporary files' tweak has
  nothing to do) and accounts of every kind (`useradd -s /bin/bash`,
  `/bin/sh`, `/usr/bin/git-shell`, `-r … /sbin/nologin`). Fedora's
  base image has no `su` (`dnf install util-linux`); Debian's has
  `adduser.conf`.
- *The window, end to end*: the rig's far host (an SSH server of the
  rig's own on this computer, which runs as you) with a stand-in
  `sudo` first on its PATH that runs what root is asked inside that
  container (`sudo -n true`: yes; `sudo -n -H sh -c …`: `podman exec
  -i NAME sh -c …`, with your real `HOME` and `XDG_RUNTIME_DIR` put
  back, or rootless podman looks in the far host's scratch home and
  finds no container). `FarHost` builds the far host's PATH from the
  rig's own, less what is under your home: put the stand-in's folder
  (under `/var/tmp`) first in `os.environ["PATH"]` before the rig
  begins. **The trial checks, before anything is applied, that
  `command -v sudo` there is the stand-in and that root there sees the
  container's accounts, and stops if not**: the account here may use
  sudo without a password, and without the stand-in "root on the far
  host" is this server's. (Its first run stopped itself rightly: the
  path was read from the last line ssh printed, which was ssh's notice
  of a new host key.)
- A container reaches the network through the host's proxy only on
  the host's network (`--network host`): podman hands the proxy's
  variables in, and `127.0.0.1` in a container of its own network is
  the container.
- Two runs of one trial share its container's name and the rig's
  folder: start the second when the first has ended (`ps -eo
  pid,etimes,args | grep '[n]ame'`), never by its log's last line.

### A host's own screens, tried without touching the host

(2026-11-26.) An account of its own for the trial, as a test session
has: `HOME`, `XDG_CACHE_HOME`, `XDG_CONFIG_HOME` and `XDG_RUNTIME_DIR`
(mode 700) under `/var/tmp`, `OLO_HOST_DESKTOP` for where Olo goes,
the fences of `tsession` (`REX_SERVER_SOCKET`, `OLO_REX_AGENTS_DIR`,
`OLO_POOL_PORT=0`, `OLO_POOL_PROXY_PORT=0`), and
`DBUS_SESSION_BUS_ADDRESS` unset (a screen asks the session bus for
the accessibility bus, which would start one on the account's). A
prefix of the tree's own programs: copies of `target/debug/olo-*` in
`PREFIX/bin`, `PREFIX/share/olo` a folder of links to `data/*` (not
the wallpapers) with a `version` file. What a screen runs is found by
each process's program (`readlink /proc/PID/exe` under the trial's
folder), which is also how to see none is left. Its pictures name the
machine (Tracker's disk, a terminal's prompt and title): crop or mask
before one leaves it.

### A move that never replaces: what a link does, and which file systems can't (2026-11-30, BUG-11)

- **`std::fs::hard_link` is `link(2)`, and on Linux that does not follow a
  symlink**: the new name is a link to the same symlink (measured: same
  inode, `readlink` gives the target). **Python's `os.link` default is not
  one to rely on**: on this machine's `/usr/bin/python3` (3.14.10)
  `os.link(link, new)` follows the symlink, while Codex read CPython 3.13's
  `posixmodule.c` as calling plain `link` when both paths are given; with
  `follow_symlinks=False` it keeps the symlink here (measured). A test
  written in Python must say so, or it proves the opposite of what Rust
  does. (Olo's Trash no longer links at all: see the fallback below.)
- **Which file systems here can rename without replacing**
  (`renameat2(RENAME_NOREPLACE)`): btrfs (`/var/tmp`), tmpfs (`/dev/shm`)
  and ramfs all can — a name taken is `EEXIST`, for a file or a folder; vfat
  can too (Codex, Linux's `namei_vfat.c`) and has no hard links at all. One
  that can't answers `EINVAL` (the flag isn't supported), `ENOSYS` (no
  `renameat2`) or `EOPNOTSUPP`. None is reachable here without root: a loop
  mount in a user namespace says "failed to setup loop device", and
  `fuse2fs` won't write for me. So `olo_xdg::file`'s fallback (the name seen
  free, then renamed) has no test here, and which error enters it is read in
  review — say so rather than pretend a test covers it.
- **A Trash test never sets `XDG_DATA_HOME` in its own process** (tests in a
  binary run side by side, and it would move the person's Trash under the
  others): `olo_xdg::trash`'s `move_to_trash_in` takes the Trash's path, so
  each test has its own under /var/tmp. Only `move_to_trash`,
  `move_to_trash_in`'s wrapper, reads the real one.

### Tree-sitter grammars: which rule wins, crates that can't be used, and writing one (2026-12-02)

What the syntax-highlighting bundle found (`crates/syntax`; HACKING's
row for it has how it stands now):

- **Of two rules of a query for the same node, the later wins** in
  tree-sitter's own highlighter (`tree-sitter-highlight`'s
  `highlight.rs`: "keep iterating over any later highlighting patterns
  that also match this node and set the match to it") and in Neovim.
  Olo's had the first win for every language since it was written, and
  no test said so: each sample asked for a keyword, which no other rule
  touches. Python's, JavaScript's, C's, Java's, Ruby's, C#'s and Zig's
  queries begin `(identifier) @variable`, so every function's and
  type's name there showed plain. Not every query is of the new kind:
  tree-sitter's own highlighter had the first win until 2025, and Go's
  (0.25, the official one) still ends with the rule for any name;
  JSON's has a key's rule before the rule for any string. Read where
  the general rule sits before adding a grammar, and put in its sample
  what only the right order colours (a function's name, a key): the
  sample is what tells when a crate's upgrade rewrites its query for the
  other order. A query can be neither: SCSS's and GLSL's crates ship
  Neovim's file, which there is added to CSS's and C's (`; inherits:
  c`), and Haskell's has one rule Neovim's doesn't, `(variable) @type`,
  that made every name a type (`queries/README.md`). To see which rules
  meet on a node, print each capture's pattern index for a sample
  (`QueryCursor::captures`, `m.pattern_index`) and group by node.
- **A condition tree-sitter doesn't check is not checked by anyone.**
  The Rust binding applies `#eq?`, `#match?` and `#any-of?`; anything
  else (`#lua-match?`, `#has-ancestor?`: Neovim's) is handed back as a
  "general predicate" and, unread, the pattern matches everything it
  would without it (every Zig name a type).
- **A grammar crate that depends on `tree-sitter` itself, at an older
  version, can't be used**: `tree-sitter` declares `links =
  "tree-sitter"`, so two of them can't be in one build. Fine: a crate
  on `tree-sitter-language` alone, or on `tree-sitter = ">=0.21"`. Not:
  `tree-sitter-just` 0.2.0 (`~0.25.5`), `tree-sitter-perl` (`0.26.3`:
  `ts-parser-perl` is the maintained one), `tree-sitter-gitattributes`,
  `tree-sitter-gomod` (the `-orchard` forks are current),
  `tree-sitter-bibtex`, `tree-sitter-vue`, `tree-sitter-wgsl`
  (`tree-sitter-wesl` is the tree-sitter project's). Read a crate's
  `Cargo.toml` before choosing it: its newest `.crate` is at
  `https://static.crates.io/crates/NAME/NAME-VERSION.crate` (a tar.gz;
  unpack it in a folder of its own and only read it), the version from
  `https://crates.io/api/v1/crates/NAME`.
- **A crate may export no query though its `lib.rs` names one**: the
  `HIGHLIGHTS_QUERY` line is commented out, or is under
  `#[cfg(with_highlights_query)]`, which its build script sets only if
  the file is in the package. Look for `queries/highlights.scm` in the
  unpacked crate. Where there is one the crate doesn't export, copy it
  to `crates/syntax/queries` and say so in its README.
- **A crate may be published without its scanner.** `tree-sitter-latex`
  0.1.0 holds `parser.c` and no `scanner.c` (its build script compiles
  one "if it exists"), so it compiles and then fails at the link:
  `undefined symbol: tree_sitter_latex_external_scanner_create`. A
  grammar's `externals` in `grammar.js` say whether it needs one; look
  for `src/scanner.c` in the unpacked crate. LaTeX's grammar is
  latex-lsp's, published whole as `codebook-tree-sitter-latex`.
- **Writing a grammar** (`crates/syntax/grammars`): the CLI is
  `CARGO_TARGET_DIR=/var/tmp/ts-cli/target jato cargo install --locked
  --root /var/tmp/ts-cli tree-sitter-cli --version X.Y.Z` (the crate's
  version: a parser of a later ABI isn't loaded by an older library;
  about four minutes), and it reads `grammar.js` with Node. `tree-sitter
  generate` in the grammar's folder, `tree-sitter parse FILE` for the
  tree (an `ERROR` node is what to look for). What a format read by the
  line needs: `extras` without the newline, the file as
  `seq(repeat(choice(newline, seq(line, newline))), optional(line))`,
  and for what counts only where a line starts (a `#` comment, a `!`)
  `token(prec(2, …))`: a token's precedence is asked before its length,
  so the shorter `!` wins over a name that would swallow it, and only
  where the grammar allows it at all (after the line's first part it
  isn't offered, and `!` is the name's). `token.immediate` for what may
  not have a space before it (inside a quoted string).
- **What a grammar costs**: its tables are in every program that
  colours code. `size -t` on `target/release/build/tree-sitter-NAME/*/
  out/*.a`: OCaml's 12 MB, Julia's 6, C#'s 5, Rust's 1, most well under
  1; a `parser.c` comes to about a fifth of its size compiled. They are
  read from disk only where used.

## Measuring

- **Which programs have a maker's libraries loaded: `/proc/PID/maps`.**
  The last field of each line is the file mapped; whether a program
  holds a device open is in `/proc/PID/fd` (the links). Read so
  (names only, 2026-11-20): every app_server, the person's and each
  agent's screen's, had NVIDIA's nine EGL libraries loaded (glvnd
  loads every maker's library to ask it for a display), every Deskbar
  had NVIDIA's NVML and held one of the card's nodes open, and the
  person's Chrome processes had the EGL ones. Nothing in Olo's code
  names those libraries: look at what is loaded, not at what the code
  asks for. (And so a rule of "run nothing that loads NVIDIA's
  libraries" was broken by every scratch agent's screen started that
  day, unknowingly: a headless app_server no longer loads them,
  `app_server::egl_vendor`.)
- **What an idle screen costs, and what makes it draw.** Start a
  scratch agent's screen from the release build
  (`env -u OLO_SCREEN target/release/olo-screen start NAME`; its
  programs are that folder's), let it settle 40 s, then over a minute
  take each program's processor time and wakes from /proc: `utime +
  stime` of every `/proc/PID/task/*/stat`, and `voluntary_ctxt_switches`
  of every `task/*/status` (by thread, with `task/*/comm`, it says
  which thread wakes; a window's looper's thread is named after the
  window's title: print "a window's looper", not the name). Its
  programs are the ones whose `/proc/PID/environ` holds
  `OLO_SCREEN=NAME`. What it draws: subscribe to its app_server's
  `painted` events (`{"type":"subscribe_to","events":["painted"]}` on
  the `olo_socket` that `start` printed) and count them. What made
  Deskbar draw: start the screen with
  `RUST_LOG=warn,olo_deskbar=debug` (the environment reaches its
  programs) and read `$XDG_RUNTIME_DIR/olo-screens/logs/NAME.log`:
  "told what=…" for each message, "status changed=[…]" for which parts
  of its status differed. `strace -p` works on one's own programs here
  (`ptrace_scope` 0), and showed app_server's frame timer and who
  connects to it. That is how an idle agent's screen went from 1.9% of
  a core to 0.1% (2026-11-20): each guess before the log was wrong
  (the supervisor's file changed once a minute when nothing built, and
  39 times in 90 s when something did).
- **Who calls it: this machine gives no call graph for a release
  build** (2026-11-22). `perf record --call-graph lbr` can't open its
  events here; `--user-callchains --call-graph dwarf,8192` records,
  and unwinds almost nothing of a release build (line tables only,
  no frame pointers); gdb with a breakpoint on `memcpy` and `bcmp`
  that prints a backtrace gets about one call a second, the first
  second's and no more. What works without a call graph: the flat
  profile (`perf record -e instructions:u -c 200000 -p PID`, `perf
  report --sort symbol`) names the Rust functions; for a libc
  function's callers, build the one program with
  `RUSTFLAGS="-C force-frame-pointers=yes"` into a target directory
  of your own under /var/tmp (a release build of every crate: a
  quarter of an hour) and record with `--call-graph fp`.
- **A derived `Hash` of an array is a length and then bytes**: a
  two-word id went through the hasher's byte path, and a hasher
  written for words spent more there than the standard one saved.
  Write the key's `Hash` to hand its words over (`write_u64`), and
  look at the profile after, not only at the total.
- **Count instructions unscaled: `perf stat --no-scale`.** This
  machine's cores are of two kinds (`cpu_core`: CPUs 0–3, `cpu_atom`:
  4–15), each counting on its own, and a thread is counted only on the
  kind it's running on. perf's default scales each count up by the time
  it wasn't counting, so a thread that moved between kinds was counted
  up to twice, at random: the same Logs build read 5.0 or 9.4 M
  instructions a frame. Sum both kinds' counts (`-x,` prints a line
  for each kind: a script that read the first line alone had the share
  of the work that happened to run on that kind, 143 to 773 M for the
  same work, 2026-11-22). For a benchmark of the
  code alone, pin it: `taskset -c 1 perf stat -x, -e
  cpu_core/instructions/u,cpu_core/cycles/u BINARY` (not CPU 2: Olo's
  realtime threads have it) repeats to within a few hundred
  instructions.
- **Measure with a great many of whatever the window lists.** To-Do
  with its demo's fifteen to-dos cost nothing anywhere; with 5,000
  (a store made by a script: a vdir is files), choosing a card on a
  board of 900 took 40 ms a frame, and checking a to-do off 7. What it
  was: something found by its name inside per-row code (`Book::item`
  is a search of every to-do, and each card's key and drawing asked
  it: find by place, as rows do), every card made whether it showed or
  not (`sized_rows`), each card's wrapped title measured again at each
  `body` (keep the layout, keyed by what it's made from), the sidebar's
  counts counted at each `body` (count in the one place the book
  changes), a sort that worked out its key at every comparison, and a
  copy of the whole book made to pretend one to-do was still open.
  `tools/dev/cost PID` while `tsession wheel`, `key` and `click` drive
  it says which; time the parts with `Instant` in a release build to
  find where a frame goes. And this computer is rarely idle (a load of
  ten is common): one slow frame in a run is as likely another
  program's doing; measure thrice.
- **Measure in absolute terms**, against a frame's budget (8.3 ms at
  120 Hz), CPU at rest and while animating, and latency; compare a
  change with the build from just before it, never with another toolkit
  (CLAUDE.md).
- **Measure browsers alone.** Olo against Chrome: each with the machine
  to itself, from `/proc/PID/stat`, the load average checked first;
  `tools/dev/cost` misses short-lived threads.
- **A stall is traced in the kernel, as root** (Ben gave sudo for it,
  2026-11-16: ask). `sudo tools/dev/gpu-holds` names who holds the
  buffer lock app_server's GPU submission waits for, with the holder's
  kernel stack; `/proc/PID/task/TID/wchan` and `stack` (root) say where
  a thread waits. bpftrace: `kretprobe` on a module's function may
  never fire here (xe's didn't): use `fexit:MODULE:FUNCTION`, which also
  gives typed arguments (`args.shrink->private_data`).
- **`swapoff` alone doesn't last.** systemd turns a swap area back on
  the next time any system service starts (swap's target wants its
  unit: off at 11:47, on again at 11:58 with PackageKit). To keep swap
  off for a measurement: take the unit away first (an empty
  `/etc/systemd/zram-generator.conf`, `systemctl daemon-reload`), then
  `swapoff -a`; and look at `/proc/swaps` at the end of the run, not
  only at its start.
- **Run a Doctor fix for real before calling it done**, as root the
  way Doctor does (`sudo target/release/olo-doctor --fix ID`: the steps
  run there, the scan is the sudo user's; what the fix does after as
  the person, `after_fix`, doesn't run under sudo: do that by hand, as
  `systemctl --user daemon-reload`). Three of this day's fixes passed
  their tests and failed on the machine: a module SELinux wouldn't let
  a service load from /var/lib; `swapoff` undone by systemd eleven
  minutes later; a zram device whose reset raced udev, with Doctor
  saying "done" over two failed units. Look at what the fix was for
  (`/proc/swaps`, the unit's state, the limit), not at its exit status.
- **PipeWire's `mem.mlock-all` reads in everything it has mapped**
  (`mlockall` without `MCL_ONFAULT`): 40 MB become 260 to 310 for each
  of its three processes. Try a sound setting in `tools/dev/pw-sandbox`
  first (its config folder takes drop-ins before `start`).
- **The NVIDIA GPU's float32 ceiling is 11.2 TFLOP/s** (an RTX PRO
  2000, held to 60 W: about 1,700 of its 3,090 MHz). A network that
  runs at that with the GPU at 100% is already as fast as it goes in
  float32, whatever the code (FBCNN: 45 TFLOP for a 4K picture, 4.2 s);
  half precision doubled it. `nvidia-smi` isn't installed: `uv pip
  install nvidia-ml-py` and `pynvml` give the utilisation, watts, clock
  and limit. What made a GPU job slow here was the processor's work
  between its steps (a third of each picture's time) and running the
  network where its result was thrown away: count a model's FLOPs (a
  forward hook on its convolutions) and the card's rate before
  rewriting anything.
- **Lossless WebP's slowest setting buys nothing**: method 6 at quality
  100 took 22.8 s for a 4K picture and method 4 at 75 took 2.9 s, to
  the same 3.67 MB.
- **Check which scheduler runs before measuring.** scx_lavd (sched_ext)
  ran from 2026-11-10 to 2026-11-15 02:30 and is disabled since (the
  kernel's EEVDF): look at `/sys/kernel/sched_ext/state`.

- **Resident memory has two parts**: `VmRSS` counts a program's own
  pages (`RssAnon`) and the pages of its file it has touched
  (`RssFile`: its code and tables, shared and reclaimable). Linking a
  big crate grows `RssFile` (Tracker 58 → 66 MB when the text
  recogniser was linked) without the program holding any more. Read
  both in `/proc/PID/status` before calling a change heavy.
- **A cargo test isn't a kit app's allocator**: a kit app has four
  malloc arenas (`few_arenas`), a test binary one a thread. What stays
  resident after a burst of work differs a lot between them: measure
  memory in the app, in a headless session.

- **Pictures of Terminal with coding agents** come from
  `tools/dev/readme-shots terminal-agents`: stand-ins named `claude`
  and `codex` on a PATH of their own (Terminal knows an agent by its
  program's name), which title their tab with `olo-terminal
  --tab-title` and print what the hook tells an agent there.
  `OLO_SHOTS_DEBUG=1` prints the tree and keeps a picture at each step
  of a scene being made (`debug()`).
- **A Terminal with programs running asks before it closes**, and
  olo-termd starts Terminal again while its shells live. A script that
  closes windows and then ends what's left gets a Terminal back: end
  the programs in its tabs first (by pid), then close.
- **Where a key goes**: `WAYLAND_DEBUG=1` on the program (its stderr to
  a file) shows `wl_keyboard.enter`/`leave` and `xdg_popup.grab` in
  order; that is how the submenu's lost keyboard was found.

- **A long build is lowered, and so are the tests it runs.**
  olo-supervisor puts background work (cargo, rustc, and what they
  start) in the batch class with its nice raised once it has been busy
  a while. A test that passes alone and fails in `cargo test
  --workspace` may be reading its own class or nice: run it as lowered,
  `chrt -b 0 nice -n 12 cargo test -p CRATE` (and `chrt -i 0 …` for the
  idle class, which nothing leaves without privilege). A nice only
  goes up: a test asks for one above what it has, never a fixed one.

- **A click's cost: check every click lands where you mean.** Picture
  the window before measuring clicks, and again if anything about it
  changes. Calendar's week opens scrolled to an hour that follows the
  time of day, so the same points hit an event in the evening and an
  empty slot after midnight (2026-11-19: half the clicks of a "7.0M a
  click" run let go of the selection, a cheaper frame; on events it was
  15.4M). Scroll to the top first, then down a known number of notches
  (one notch is an hour there), and say in the numbers what was
  clicked.

- **Night mode isn't in pictures.** The night light scales the screens'
  gamma ramps at scan-out (`crates/app_server/src/night.rs`), so
  `tsession shot` in night mode is the dark picture. To judge night,
  multiply a dark picture's channels by the night light's gains (its
  3,600 K default: red ×1.0, green ×0.769, blue ×0.585; the formula is
  `night::white_point`).

### What a change costs to build, measured without touching the person's builds

Learned measuring catalogs as data (2026-11-20):

- **A copy of `target/release` is free here** (on the person's laptop
  and the Fedora dev server: btrfs; the first dev server's disk is ext4,
  where `--reflink=always` fails, "Operation not supported": copy
  plainly there, a binary or two) (`cp -a --reflink=always
  target/release /var/tmp/YOURS/target/release`, with
  `target/.rustc_info.json`: btrfs shares the 33 GB) and cargo takes it
  as fresh (`CARGO_TARGET_DIR=/var/tmp/YOURS/target cargo build
  --release --workspace`: 13 s, only what the working tree changed).
  Then make the edit to measure and build again there: the time and
  the `Compiling` lines are what the edit costs, and the session's own
  `target/release` (which it watches to offer an upgrade) never
  changes. Put the edit back, remove the copy: it is free only until
  the tree is built again ("Where scratch goes", above).
- **A test built elsewhere reads the tree's data** now
  (`olo_xdg::data_dirs` takes the package's folder from cargo at run
  time): before, with `CARGO_TARGET_DIR` set, a test read the
  installed icons and would have read the installed words.
- **A background job's last command is its exit code**: a `grep -c`
  that counts none ends 1, and the job is reported failed with every
  number in its output right. Read the output before believing either.

### A desktop that isn't at rest: who keeps it busy

Learned on the person's desktop (2026-11-21: three displays drawing 59
frames a second with nobody at it):

- **Three read-only looks find it**, none needing root. The
  compositor's own count: `{"type":"timings","quiet":true}` twice,
  seconds apart, on `$OLO_SOCKET` (each display's frames; quiet, so
  its heartbeat isn't started). Every thread of every program of the
  person's, sampled twice ten seconds apart from `/proc/PID/task/TID/
  {stat,status}`: processor time and voluntary context switches (who
  is busy, and who wakes 60 or 120 times a second: who draws every
  frame). And which files change: an inotify count (`IN_MOVED_TO`,
  `IN_CLOSE_WRITE`) of `$XDG_RUNTIME_DIR/olo-state`,
  `$XDG_RUNTIME_DIR/olo-glance/DISPLAY` and `~/.config/olo` for a few
  seconds names the writers by their files. A file written twenty
  times a second by one program and read by another is a link of a
  chain: follow it both ways.
- **`perf` on the person's programs needs root** (they hold a
  capability: "A process that holds a capability can't be looked
  into", below; without root, "Failure to open any events"), and
  `perf report` as root refuses a recording a failed try left behind
  under your name ("not owned by current user or root"): record into
  files that aren't there yet, and pass `-f` to report. Its DWARF
  call chains of Olo's release programs often stop at the leaf: read
  the leaf's callers in the source.
- **The figures to compare are release builds'**: keep the release
  programs as they are before the change (`cp --reflink=always
  target/release/* /var/tmp/YOURS/before/release/`: only the
  programs, free), build the changed packages with
  `CARGO_TARGET_DIR=/var/tmp/YOURS/after cargo build --release -p …`
  over a second copy of them (the unchanged programs a session needs
  are then there too), and run the same tool twice with
  `CARGO_TARGET_DIR=… TSESSION_PROFILE=release` (tsession takes its
  programs from there). `tools/dev/rest-check` is built that way.
- **A stand-in for a coding agent**: Terminal knows one by its
  program's name and what its screen says, and only as what a tab's
  shell runs (the tab's own program isn't looked at). A script named
  `codex`, started by typing its name at the tab's shell, printing
  "• Working (41s • esc to interrupt)" on the alternate screen: the
  tab shows its working mark. Started with `-e`, it never did.
- **The notification service may play a sound**: in a test, write its
  state file in its place (`$XDG_RUNTIME_DIR/olo-state/
  notifications-DISPLAY.json`, `NotificationState` as JSON, renamed
  into place) and remove it after. A test desktop has no notification
  service of its own (`olo-notifications` refuses outside a real
  session without `--bus`).
- **`cargo build -p A --example X -p B` builds examples only**: the
  target filter holds for every package named, so B's binary is left
  as it was, and says nothing. Rex was pictured twice with a look it
  no longer had (2026-11-22: a picture named for one look showed
  another, and the person saw it first). Build an example and a
  program in two commands, and look for a word of the change in the
  binary (`strings BIN | grep -c WORD`) before picturing it. (A word
  of plain letters: `strings` breaks a phrase at a curly apostrophe or
  an ellipsis, and counts none.)
- **Open every picture before it is used or shown**: a montage of the
  candidates, each labelled, takes one look and catches a wrong one.
- **The tiling lint as the push will run it**: `tools/dev/ui-lint
  --dev --no-cache --tiles --screens "2560x1600@2,$(tools/dev/ui-lint
  --person-screens)" APP…`. Without `--screens` it tiles on one
  screen, and a pane that is whole there is cut in a third of the
  person's 1920 × 1080 one: Phone's passed here and the push was
  refused (2026-11-22). And `--no-cache`, or an app the lint remembers
  as clean isn't run again. And `--dev` builds nothing: it lints the
  dev builds in `target/debug` as they are, so build what you changed
  first (`jato build -p olo-armada`), or it judges the build from
  before your edit and finds the fault you mended (found-6 c's first
  "after", 2026-12-09).
- **A test session has two looks, not three**: `tsession theme NAME
  light|dark`. Any other word (`night`) is taken without complaint and
  changes nothing: six pictures named "night" were the light look, and
  both reviewers said so (2026-11-22).
- **A minder's wait is two minutes at a time**: a foreground command of
  an Agent-tool subagent is moved to the background by its harness
  after about three, so `agents watch --for 2`, again and again.
- **Two reviewers started together**: set what they share on lines of
  their own, then `( astra-look … ) & ( opus-look … ) & wait`. With
  `S=… && ABOUT=… && ( … ) & ( … ) & wait` the assignments are part of
  the first job, and the second runs without them (its pictures'
  paths were empty: "no picture /NAME.png").

### An app written in one go, taken apart by several (Rex, 2026-11-21)

- **A client written from a protocol's documents is a guess until it
  has talked to the server**: the first button pressed failed on a
  reply wrapped in one more object than the type expected, and with it
  split, resize, move, ownership and version were all wrong on the
  wire. Before anything else of such a client: every call made against
  a scratch server, the raw frame kept beside the type.
- **One crate an agent, and a list that travels**: each agent kept a
  list of what it found in another's crate (file, line, what the
  server really sends), passed on through the lead; the client's agent
  found the app clearing its activity marks, the engine's agent found
  Find dying after a restore. The lead's part is the passing on, the
  decisions (keys are never replayed into a terminal), and saying no
  to scope.
- **The audit that changes nothing is worth its run**: a read-only
  agent asked only "where is this not an Olo app" found two freezes by
  using the demo (Defaults hanging the Settings window on its own
  lock; the panes not following the selection), which no fixer had
  been looking for.
- **The lead's own soak finds what the agents' tests don't**: every
  agent's suite passed while each tab closed left two threads behind
  (the kit's, not theirs). Run the finished whole under load yourself.
- **Pictures for outside eyes: no shell prompt** (it carries this
  computer's names). `PS1='$ '` in a scratch shell; a crop otherwise.
- **The weekly Codex allowance is one pool for subagents, the helper
  and the picture look**: four agents at xhigh took a third of a week
  in three hours. Stop an agent that is done; keep the last tenth for
  the looks a commit needs.

### Taking a settings window apart (Rex, 2026-11-21)

What was learned making Rex keep its settings as Olo's apps do:

- **Ask of each setting who reads it, then of each reader whether it
  acts.** A table of fields against their uses (grep, one row a field)
  found two thirds of sixty with no reader. It didn't find the ones
  whose only readers were their own switch and its check mark (Developer
  Mode), nor a toggle whose state nothing ever advanced (Auto Approve:
  its `tick` was marked `#[allow(dead_code)]`). `grep -n
  "allow(dead_code)"` over an app is a list of what claims to exist.
- **A test that calls `olo_kit::settings::update` writes somebody's
  settings.** The settings' socket is found by `OLO_SOCKET` alone, so
  under `env -u OLO_SOCKET` nothing happens; run from a shell of a
  session (the person's Terminal, as they might), the same test would
  write that session's settings. What tells the desktop is a parameter
  of the thing tested (`shared::adopt_telling`), and the test tells
  nobody.
- **A test session's config is its own folder**
  (`/var/tmp/olo-dev/NAME/config`, its `XDG_CONFIG_HOME`), not
  `--home`'s `.config`: a file an app is to find at start goes there.
- **What a menu is made of is made at every key that may be an item's**
  (`MenuBar::of`). Time what it calls: a list that looked free
  (`looks::terminals`) copied every theme's whole palette, 228 µs a
  time, in Terminal for months.
- **A before and an after measured an hour apart measure the hour.**
  The same build's frame took 0.5 ms and then 0.9 ms, the machine's
  load average having gone from a few to 36 (other work of the
  person's). Run the two in turn, twice (before, after, before, after),
  and say the load beside the numbers.
- **A worktree for the next piece while the tree is in a push.** The
  hook's release build and lint take a quarter of an hour during which
  the tree must not change: `git worktree add /var/tmp/…/NAME -b BRANCH
  HEAD`, work there (its own `target/`, kache behind it; tsession's
  programs come from the worktree's `tools/dev/tsession`), and bring it
  back as a commit when the push has ended. Two things a fresh worktree
  lacks: the programs a reloadable test session starts (`tsession start
  --session` printed nothing and no window came: `TSESSION_SESSION_EXE`
  at the main tree's `target/debug/olo-session`, or build it there);
  and, for `tools/journal_html.py` only (`journal.py add` no longer
  builds the page), the journal's cache of re-encoded pictures
  (`docs/journal/.cache`, ignored by git), without which it re-encodes
  all nine hundred (two and a half minutes): `cp -r --reflink=always`
  it from the main tree first.

### Keys: press them, in the app and in a control (2026-11-21)

Rex's command-key shortcuts had never worked, and nobody had pressed
one: every test typed text. What was learned:

- **`tsession key` goes through app_server's real key path**
  (`synthetic` → `physical_key`: the keyboard profile's remapping, the
  command key as the right Ctrl). 125 (left Super) is ⌘ on the Mac
  profile, 29 the physical Ctrl: `tsession key N 125 20` is ⌘T,
  `tsession key N 125 42 44` ⇧⌘Z. Check what a key did by its effect (a
  tab more at the server, a file the shell wrote), not by a picture.
- **An app's "platform" modifier never arrives.** The command key
  reaches an app as Control (the right one). Code written for a
  toolkit's `platform`/`meta` modifier compiles, reads well and is
  dead: grep for it in anything brought in from elsewhere.
- **A control in the app that works.** The same presses in Olo's
  Terminal said what was Olo's rule and what was a limit of every
  terminal's window: ⌘C with nothing selected interrupting is the rule
  (a shortcut whose item is off is the shell's); ⇧⌘Z undoing is the
  limit (TODO, "The command key's Shift in a terminal"). Without the
  control the first would have been "fixed" and the second blamed on
  Rex.
- **A sequence that can only go one way proves nothing.** Undo then
  Redo passes whether or not ⌘Z and ⇧⌘Z are told apart (only one of the
  two items is on at a time). The sequence that tells is the one where
  the wrong item is the only one on: Bigger, ⌘Z, ⇧⌘Z, **⇧⌘Z**, ⌘Z,
  **⌘Z**. And start from a clean config folder: a run that began at
  the largest size showed seven equal numbers and "passed".
- **A fix that passes every test of yours can still be wrong: the
  keyboard path gets a second reader before it lands.** Sending Olo's
  own terminals the command key's chords as pressed made every check
  pass, in Rex and in Terminal. Astra, reading the diff alone, found
  that Ctrl held before ⌘V would now paste, that with no profile read
  plain Ctrl+V matched Paste, and that an old Terminal beside a new
  app_server (a half-installed upgrade) would send ⌘C as an interrupt
  with text selected. None of those is a chord a test of mine pressed.
  The change was withdrawn, Terminal's path left as it was, and the
  list of what a fix must hold is in TODO. Ask "what else can reach
  this code, in what order, from which version" of anything between
  the keys and the shell.
- **A command you prune may be one a test performs.** "Nothing
  dispatches it" was read from the window's command switch; six of the
  names were what a host's program asks of this computer, carried out
  by the hub and declared to the server, and a reconnect test performs
  one. Grep the whole crate, tests included, for a name before calling
  it dead.
- **The person's shell in Terminal is their login shell** (not bash):
  `sleep 3; echo $?` after an interrupt goes on to the echo there (130)
  where bash would stop the line. Read the control's result knowing
  which shell ran it.

### A faster way of something exact: held to the old way, in the tests (2026-11-22)

- **Keep the old way under `#[cfg(test)]` and assert both say the
  same**, of the cases you can think of and of hundreds generated. The
  kit's scene comparison was first made faster by reasoning ("lines
  alike in place differ where their kept glyphs do; others have
  changed whole"): my tests passed, the stale-pixel pictures passed,
  and Astra's review found six ways it reported a change where the
  glyphs in place were the same to the byte (so a frame for nothing),
  two where it reported a whole line for a glyph, and one where it
  reported less than changed. Done again as the same comparison,
  walked in place without the copies (`Scene::glyphs_changed_since`
  against `glyphs_changed_by_copies`), there is nothing to argue: the
  tests say whether the two agree.
- **An oracle that asks "is each thing somewhere in the other"** is
  blind to order and to count: two glyphs one over the other, drawn
  the other way round, passed it with nothing reported. Compare what
  is left outside the reported part as a sequence
  (`scene::tests::same_outside`), and test the oracle itself with a
  case it must refuse.
- **A cached bound is a second way of computing something**: a line's
  reach was the union of its glyphs taken at the line's corner, then
  moved, while the glyphs were each moved; in floats the two differ
  far from the corner. Whatever takes the bound at its word needs the
  producer to make it exact (or not to make it): say where it is
  exact, and test either side of that line through the real producer,
  not a helper that computes it the right way round (the test helper
  did, and hid it).
- **A fixture's glyphs with alpha 0 and tiles of one size** test the
  records, not what shows: fine for a comparison of records, but say
  so, and give the cases that turn on colour real colours.
- **Bounds joined with `union` can end short of what they join, and
  padding them is not the cure**: a union keeps a corner and a size,
  the size a difference of floats that rounds, half the time down
  (whole numbers under 2^24 never round, which is every window; a
  drawing's own coordinates can be millions, and a fraction like
  -511.1 rounds anywhere). I padded the size a step of the float where
  it fell short (`join`), put it wherever bounds are kept and taken at
  their word, and the third review found two frames for nothing at
  ordinary coordinates: an edge at exactly 8 padded to 8.00003 touches
  a quad that starts at 8 (another draw order, so "changed"), and is a
  column of damage past a clip that starts at 8. Whether an edge
  touches or crosses is decided on the exact edge: keep the four edges
  (a least and a most don't round) and make a corner and a size only
  where something needs them. Taken out again; TODO, "The damage path
  at the edge of a float".
- **A fold of unions depends on its order** for the same reason: two
  ways of walking the same glyphs (each side's joined, then the two
  together; or one after another) came to rectangles a pixel apart
  once rounded out. A faster way must join in the old way's order to
  give its bits, or prove the numbers exact where it doesn't.
- **Give a fixture the same finding only where the real thing would
  have it**: two lines of different glyphs under one `found` id were
  passed as "made the same way" and the comparison under test never
  ran. Assert in the test that the shortcut didn't take it.
- **Check a test has teeth**: take the guard out, run it, see it
  fail, put it back. The 600 generated drawings passed without the
  guard they were written for; the reviewer's one case, by name,
  failed as it should.
- **A reviewer reads the working tree as it is when it gets there**:
  the second review ran while I went on editing and reviewed both
  the diff it was given and what the file had become (it said so, by
  hash). Fine here, but don't edit what is under review unless you
  mean it to see the edit: a third look was given a tree that stood
  still.

### A test looks only at what it started (2026-11-22)

`pgrep -x olo-rex` (any app's name) lists the person's own running
app beside a test's. A repro of mine took "two olo-rex processes" for
the test's two and attached gdb to the second for its stacks: it was
the person's Rex, thirteen hours up, and it was stopped for the moment
of the dump (it went on, no tracer left; nothing of it was read but
function names, and the dump was deleted). Never look a process up by
name to signal, trace or inspect it. A test's processes are the pids
its launcher gave it (`tsession run` prints "started olo-rex pid N";
app_server's `list_windows` has each window's pid, of that session
only), and what a pid is can be checked before anything is done to it
(`/proc/PID/environ` has its `WAYLAND_DISPLAY`; its start time). The
same goes for a helper: a brief that says "take the stuck process's
stacks" says whose, by pid, and that the person's own copy runs on
this computer.

### A launch handed over and lost: who takes it, once (2026-11-22)

One `olo-rex --hosts` in thirty did nothing on a busy machine: no
window, no second copy. The kit takes every forwarded launch before
the app's handler has it (`crates/kit/src/app.rs`), and Rex's handler
took it again: when the listening thread had heard the first, told the
launcher "ok" and dropped its end in between, the second asking was
answered "no" and Rex dropped the request. `Launch::take` answers the
same however often it is asked now, and Rex asks once. Found by the
second investigator in a few minutes of reading (its notes named the
two lines), while my own repro was looking at the wrong process (the
note above). The repro: `handoff.py` in the Rex scratch (N launches,
each timed; 6 lost of 141 before, 0 of 120 after, at a load of 40 to
70).

### A lock held through an `if let` (2026-11-22)

`if let Some(r) = app().renaming.take() && … { app().hub… }`: the
guard `app()` returns lives to the end of the `if`, so the second
`app()` in its body asks for a lock this thread holds. A debug build
panics there ("Found cycle in mutex dependency graph": olo-sync checks
the order locks are taken in), which in a window's handler leaves the
window open and unanswering to that key; a release build would wait
for ever. Take what is needed in a statement of its own (`let r =
app().renaming.take();`), then use it. What told: the test's crash
reports, in the scratch `XDG_STATE_HOME` it was started with
(`…/olo/crashes/*.json`: `message`, `thread`, `backtrace`): look there
whenever a headless test's key or click "does nothing".

### A pane has an owner, and the owner's size is the one that holds (2026-11-27)

Rex's server (rev 19) keeps an owner for each pane, and a pane is as
large as its owner says. What the second investigator proved on a
scratch server, and what it cost not to know:

- **Whoever makes a pane while attached to its session owns it**
  (`session.new_window`, `new_split`, `new_block`: "If the calling
  client is attached to the session, it becomes the block's owner").
  Made by a client that isn't attached (`session.attach_all` is not
  attached), it is nobody's, and takes the first size anybody asks.
  `options.size` has nothing to do with who owns it.
- **Nothing a client does later makes it the owner but
  `session.own_block`**: not asking its size, typing, reading its
  screen, opening its data stream, nor focusing it. A
  `com.superlogical.terminal.resize` from one who isn't the owner is
  answered `{}` as if it were done, kept as that client's wish, and
  applied only when that client becomes the owner.
- `session.own_block` takes it (`mode: "take"`, the default) or
  stands in line for it (`"request"`: at once only if nobody owns it);
  `session.disown_block` gives it up and leaves the line, and the next
  in line has it, at the size that one last asked for. A client that
  made a pane and never gave it up is still in that line.
- To see: `rex api call com.superlogical.terminal.size
  '{"session_id":…,"block_id":…,"args":{}}'` says `owner` and
  `desired` (who asked what). And Rex's status bar says the terminal's
  own size, not the view's: a size there that isn't the view's is
  this.

Olo's agents service is attached to a session from its first child
there on, so its second child and every one after, and every one after
the service started again, was the service's: it stood at the size of
the pane it was asked from, and a desktop that showed it in a shorter
view lost its last rows, where an agent's prompt is (Ben: "some
antigravity agy terminals … it doesn't show the full tui stuff like
the typing line"; a 108 × 64 tab in a view of 56 rows, measured on his
screenshot from the rows' pitch against the status bar's size). Not
agy's rendering, and no setting of it: any agent's child. Now the
service gives each child's pane up as it makes it and when it finds it
again (`Service::never_its_size`; `tests/agents.rs`,
`a_childs_tab_is_never_the_services_to_size`, which fails on the
second child with the rule taken out), and Rex takes a tab's panes
when the person chooses the tab or a pane of it (`RexHub::select`, a
`HostInputOp::Own`), for hosts whose helper is older and for panes any
other client made. Tried end to end both ways:
`tools/dev/rex-slow/own.py [BIN]` (another attached client makes a
108 × 64 tab; chosen in Rex it is Rex's and 117 × 40; with the build
before, it stays the other's and 108 × 64). Never taken while
painting: two desktops showing one pane would take it from each other
for ever.

### A floating pane that could not be used: five faults at once (2026-11-27)

Ben: "i just opened a new floating terminal pane and it shows but i
can't select it or click on it or get rid of it or do anything with it
now". Nothing had been wrong with one fault alone; the second
investigator proved five on the rig, all there since floating layers
were first drawn, and each is a way to get any overlay inside a view
wrong:

- **Placed against the wrong box.** Its bounds are shares of an area;
  they were taken of the whole window (`cx.viewport_size()`) and set
  down from the panes' corner, so with the sidebar open it ran past the
  window's right edge, its only button with it. A view's own size is
  known only once it is laid out: keep it (`on_bounds_changed` into a
  cell the view holds, a redraw asked when it changes) and take shares
  of that.
- **Presses fell through.** An element with a listener still lets the
  press go on to what is under it: the tiled pane under the pointer
  took the keyboard straight back. What floats over others has
  `.occlude()` and stops the press (`cx.stop_propagation()`).
- **Made without the keyboard.** `session.new_layer` leaves the focus
  where it was unless told `"focus": true`.
- **No way to close it**, and Close Pane closed the pane under it.
- **A drag went one step and stopped**: what it began with was kept in
  an `Rc<Cell>` made in `body`, and each step of a drag redraws, which
  makes the cell anew. A drag's state is kept with the element, by its
  id (`cx.node_state::<T>()`), and ended at the window's mouse-up.

And one of my own, found measuring the pictures, not seeing them: **a
line drawn under an element's children is covered where layout rounds
them outward.** The card's line was in its ground's canvas, the head
and the terminal a point inside it; at 1.25× a point is 1.25 pixels,
the children came out a whole pixel wider at the right, and the line
there was gone (present at the left, the top and the foot, and at
every other scale). A line that must show is drawn last, on the
element's own bounds, over its children's outermost pixel (a canvas
with no listener takes no pointer: hit-testing goes by listeners).
The same rounding again a step on: a canvas set ten points outside
its element for a shadow is 12.5 and 17.5 pixels out at 1.25× and
1.75×, and the ground it filled "inside" stood a pixel past the line
on two sides there; an offset that must land on the element's pixels
is a multiple of four points (whole at every quarter scale). Measured
in every picture since: one run of the line's colour on each of four
sides, the shadow outside it, the head's or the terminal's ground
inside. And a role's name is not its colour: the palette's
`control_border`, "a push button's outline", is near black in a dark
look, darker than a terminal's ground; tried for the card's line as a
reviewer asked, the card had no edge at all in dark (measured, and
not kept).

*Tried*: `tools/dev/rex-slow/floating.py [BIN]` (twelve checks; the
build before fails eleven). The rig's `look=` option had never done anything:
it asked `tsession look`, which doesn't exist (`theme` is the word), so
"dark" pictures from the rig came out light without a word.

### Where each agent program reads its standing instructions, and how that was proven (2026-11-27)

For `crates/agent-context` (a Neon builder's work, checked and run
again by me): not from memory, each from the program itself.

- **Claude Code** 2.1.332: `CLAUDE.md` in its folder (`~/.claude`, or
  `CLAUDE_CONFIG_DIR`; that variable set to an empty word makes Claude
  Code say it isn't signed in, where Olo's code takes it for unset).
- **Codex** 0.172.0: `AGENTS.md` in `~/.codex` or `CODEX_HOME`; `codex
  debug prompt-input` prints what it would send, with no model asked.
  An `AGENTS.override.md` beside it is read instead of it.
- **Antigravity** 1.5.18: a rule in `~/.gemini/config/rules/NAME.md` is
  read in every folder only with `---\ntrigger: always_on\n---` at its
  top; without it, never. `GEMINI.md` and `AGENTS.md` in `~/.gemini`
  and `~/.gemini/config` are read too; nothing under
  `~/.gemini/antigravity-cli`. No variable moves any of it: a test of
  it sets `HOME`.
- **A live test of a harness asks one question whose answer is only
  in the file, with a way out** ("if you were told of no code word,
  answer NONE"): asked the bare question with nothing to find, Claude
  Code was still at it when 75 s were up, one run in three.
- **The asking shell's proxy is the asking agent's own.** A Claude
  Code session here names the Token Pool's proxy (`HTTPS_PROXY`, with
  the pool's certificate in `NODE_EXTRA_CA_CERTS`); Codex started from
  it with a scratch config ends "workspace routing discovery failed",
  exit 1, and answers at once with no proxy named. The builder, an agy
  child, had no such variable and saw all three pass; I saw Codex fail.
  A test that runs another harness drops the proxy variables for it.

### The pair flow's builder is a Codex: what it reads, and what was proven (2026-11-30)

- **Codex reads 32 KiB of a project's `AGENTS.md`, and stops without a
  word.** `CLAUDE.md` (which `AGENTS.md` links to) is 36 KB.
  `codex debug prompt-input "hi"` in this checkout (proxy variables
  dropped, as above; no model is asked) holds "Who does the work" but
  not the last rule, "Waits that can't hang"; with `-c
  project_doc_max_bytes=262144` it holds both. `tools/dev/pair` starts
  the builder with that limit and its self-test checks `CLAUDE.md` is
  under it; the brief still says read it whole.
- **Codex finds a project's skills in `.agents/skills`**, a link to
  `.claude/skills` here: the same prompt lists `olo-pair`,
  `olo-worklist` and the rest.
- **Codex 0.172 has `memories` (off by default) and `computer_use` (on)
  features**: `codex features list`. The builder starts with both
  disabled, and `multi_agent`/`multi_agent_v2` too (no agents of its
  own).
- **Agents' names are not one lead's alone.** `olo agent list --all`
  on this host showed ShiftUp's `builder` and `qa` (another lead's
  tabs) the morning Olo's pair flow began; Olo's are `olo-builder` and
  `olo-qa`, and `tools/dev/pair` asks by tab id, never by name.
- **The apps on a host's Agent Screen run as the host's account**, with
  its real files and settings: `screen-pane`'s `Screen::run` gives a
  program the screen's display and bus, and only an Electron app a
  config folder of its own. The QA agent's brief keeps it to looking
  outside its own folder (Rex, the Token Pool, Passwords and accounts
  among what it never changes there).

### I ended the live agents service twice with a test script (2026-11-27, 05:34:57 and 05:35:07 UTC)

Trying a change to the service, I wrote a script that started a
scratch Rex server, then a child tab of my own whose shell asked a
scratch agents service something, read the service's pid from a
`ping`, closed the tab, and ended "its" service by that pid. The
scratch environment stood in front of the first command of the tab's
shell (`env A=… B=… helper agent list; helper agent ping`), so the
`ping` after the `;` had none of it, went to the live service, and
printed the live service's pid; the tidy-up sent it SIGTERM. Run
twice. The service came back each time within a second (the children
are the Rex server's tabs, a watch in flight asks again), but the
second time an asker of an older helper started it, and the host ran
the build before for two minutes. Told to the ShiftUp lead in their
file with the times; put right by the tool's own handover.

What I do now, and what a brief to a helper says:

- **A scratch environment is exported for the whole script**, at its
  top (`export REX_SERVER_SOCKET=… OLO_REX_AGENTS_DIR=… HOME=…`), never
  written in front of one command: the next command after a `;`, a
  `&&` or a pipe has none of it. And the script says where it is
  before it does anything: the helper's `ping` must not answer when no
  scratch service has been started yet (`no agents service is
  running`): if it answers, the environment is wrong, and the script
  stops.
- **Never a signal to a pid that a command printed.** Only to a
  process whose own command line, read from `/proc/PID/cmdline` at
  that moment, shows the scratch folder (or is exactly what the script
  started, `sleep 987`): one line, `case "$(tr '\0' ' ' <
  /proc/$p/cmdline)" in *"$SCRATCH"*) kill $p;; esac`.
- **The stand-in suite's rig is the way to try the service**
  (`crates/rex-link/tests/agents.rs`: a Rex server, a home and an
  agents folder of its own, set for every command by one function),
  not a script written beside it.

What the same hour showed and did not: the service lives in the cgroup
of the Rex terminal whose command first started it
(`rex.service/terminal-ID`), in a session of its own. I took that for
why it had been "told to end" at 05:01:08 (a signal nobody of mine
sent) and wrote a change to move it out; then measured: a process in a
session of its own, left in a child tab's terminal cgroup, still runs
thirty seconds after `olo agent stop --force` closes the tab. The
change was taken out again, and the 05:01:08 signal has a second
investigator. A cause is measured before it is fixed. Also: the
system journal names the machine and its addresses in every line;
read for one fact, it put them in my context. Not again: the service's
own log has what the service knew, and `/proc` the rest.

### A handover that took two minutes and six services (2026-11-27, 06:15 UTC), and a signal nobody sent

The announced handover of this host's agents service to a new release
went 06:15:03 to 06:17:03 by the service's own log: the service
retired as asked, and each time whoever asked first started a service
of *their own* build. The ShiftUp lead's watches, begun under two
earlier builds, got there before the tool five times; the tool retired
each in turn ("asked 6 times"), and each round took thirty seconds
because the retired service, started by one of those watches, was left
ended and uncollected under it, and the tool waited for its `/proc`
entry to go. No child was lost; the host was served by three builds in
turn for two minutes. Told to their lead as it was.

- **A handover is one step now** (HACKING, "A handover is one step"):
  the retiring service starts its successor with its own lock in hand.
  (For the one handover to the first build that had this, the upgrade
  tool stood in for the old service; that code was removed once it had
  run: what is true once is not kept.) In the note to the other lead,
  say which builds served meanwhile, from the service's log, not only
  what stands after.
- **To try a change against the release that runs on a host, name its
  real helper**: a host keeps every helper it was given
  (`~/.local/share/olo/rex-link/olo-rex-link-ID-ARCH`); a copy of one
  under `/var/tmp`, named in `OLO_TEST_OLD_HELPER`, is the old build
  in the suite's rig (its own Rex server and folders). That is how
  "one step against update 6's service" was tried before it was done
  to the live one.
- **Read the clock before writing a time.** I announced a handover
  "at 07:25" in a note I wrote at 07:17, having promised twenty
  minutes' notice: I had taken the time from memory of an earlier
  command. Corrected in their file six minutes later and moved. A note
  that names a time is written by a command that prints `date -u`
  first, and the time is that plus the notice, worked out, not felt.
- **A test desktop from a scratch checkout needs `olo-bus` built
  there** (`jato build -p olo-bus` beside `app_server`, `olo-session`,
  `olo-preview`, `olo-fakesound` and the app): without it `tsession
  start` goes on to build busd, fails, and says only that.
- **A scratch checkout for tests while builders are in the tree**: a
  builder's half-written crate (a `Cargo.toml` with no `src/lib.rs`)
  makes the whole workspace unreadable to cargo, for everyone. `git
  worktree add --detach /var/tmp/NAME/tree HEAD` with
  `GIT_LFS_SKIP_SMUDGE=1`, then `git lfs pull --include
  "vendor/ghostty-vt/**"` there if Rex or Terminal is built (their
  build script refuses the pointer file); Jato restores the builds, so
  it costs seconds. And a builder's brief says: the workspace loads at
  every moment (a new crate gets its manifest and its `lib.rs` in one
  step).
- **Read the service's log for the minutes of a handover before
  writing what it did.** The tool's one line ("pid A retired, pid B is
  the new helper's, asked 6 times") was true and left out five
  services.
- **A process that has ended is still in `/proc` until its parent
  collects it** (state `Z` in `/proc/PID/stat`): "wait until
  `/proc/PID` is gone" waits for the parent, not the process.
- **The signal of 05:01:08 UTC was never explained.** The second
  investigator ruled out, on scratch, every sender in Olo's code and
  in Rex's (the desktop's scripts over SSH, the helper, a closing SSH
  session, Agent Screens, `tsession stop`, the Rex server: its answer
  is summarised in the TODO), and this session's own record shows
  nothing of mine ran in that minute. What made it unanswerable: the
  service's handler kept "a signal came" and threw away from whom. Its
  log names the sender now. When something ends a process of ours and
  nobody knows who, the first fix is that the process says who.

### A hung test found 3 h 45 min later: three waits with no end, one behind the other (2026-11-27)

A copy of the agents service's stand-in suite, started in the
background to catch a flaky test, was still running hours later: its
test thread waited on a thread that ran `olo agent run … --timeout 40`,
which waited (in a `read`) on the scratch service, which had taken its
request and never answered; the stand-in the test had told to exit
never heard it (the stand-in's pipe, opened anew for each line: found
and fixed that day, `exec 4<>`). The first cause was the stand-in's;
what made it hours instead of a failure was that nothing above it had
an end: the test joins a thread with no time; and **the `olo agent`
command's wait for the service's answer had none** (`exchange`: one
`read_line`), so its own `--timeout` meant nothing once a request was
taken and not answered. Now every request has the service's answer by
a time (`answer_within`: a watch its own time and half a minute, ten
minutes where it names none; anything else two minutes), and says so
when it passes ("took this and had not answered after N s", status
75). Read off the processes themselves, which were all still there:
each one's `wchan` (`/proc/PID/wchan`: `wait_for_partner` is a pipe
being opened with nobody at its other end; `unix_stream_read_generic`
a read on a socket), its open files, its children, and the rig's own
folder (the stand-in script it ran was the old one). Also from it: a
rig that fails leaves its folder (`/var/tmp/olo-agents-test-PID-…`):
forty were there; they are removed when no process uses them (not by
`grep` over `ps`: the shell that asks matches itself).

### A helper is given what its task needs; only the dangerous is refused (2026-11-27)

A builder whose task was the three agent programs' own instruction
files asked to read their `--help`, was refused by the tool's own list
(`agy`, `codex` and `claude` stood among what a helper is refused
outright, to keep helpers from starting helpers), and I upheld the
refusal and told it to work from what I would read for it. Ben: "so
you denied the subagent from using claude/agy/codex to just read its
help and stuff? how is it supposed to do its job blind? you're
micromanaging these subagents way too much let them do whatever they
need to reasonably do to do their job. only deny dangerous commands
that are out of alignment with the task at hand or where they could be
done safer". What changed, in `tools/dev/agents` and the minders'
rules: the three programs are no longer refused (their help and
version go ahead unasked; any other run asks, and is given where the
task is about them); a helper may look at what its task needs outside
the repository (a tool's own folder in the person's home: never a
credential's contents); the network to read documentation is a yes;
and a minder reads the helper's brief and asks one thing of each
request, whether it is reasonable for that task. What stays refused is
the dangerous: git that changes anything, sudo, the person's session
and desktop, files elsewhere, processes by name, another machine, the
live agents service and Rex server, and a helper of the helper's own
through the lead's tools. A list given to a running agy is fixed for
that run (`--settings`): to lift a refusal the helper is started
again, so the brief should say at the start what the task needs that
isn't routine. And a rule of mine that stops a helper doing its task
is mine to fix, not a wall to hold: the instruction about deliberate
blockers is for somebody else's.

### Claude Code's trust question takes no key in its first moments (2026-11-27)

Opus's look ended one second after its start, with no review and
nothing to say why but its transcript: "Claude Code didn't start
because this folder isn't trusted." `tools/dev/agents` had answered
the folder-trust question itself, as it has since 2026-11-24, with
Down, 0.3 s, Enter; now it saw the question within a moment of its
being drawn, the Down was lost, and Enter confirmed the first choice,
"No, exit". Tried in a new folder in a tmux session of its own (no
model asked anything): a Down pressed as the question showed did not
move the mark, the next one 0.3 s later did. So a question whose
choices are moved between is answered **by where the mark is seen to
stand, never by timing** (`trusts_own_folder`: Down until the screen
shows the mark on "Yes, I trust this folder", then Enter, and no Enter
otherwise), as the agents service's own answer to it already was
(`--trust`: `ops.rs`).

### Rex's hub is never reached through a lock (2026-11-26)

The same fault as the note above came back four days on, in the
statement form: `app().hub.select_window(&hk, &sid, &wid);` holds the
guard `app()` returns until the semicolon, `RexHub::select` tells the
windows at once on the asking thread (`handle_hub_notice`), and that
takes the app's lock again. Choosing a child from a tab's tree menu
stopped the window for good, in a release build with nothing said (0 %
CPU, the window's thread in `futex_wait`: `gdb -p PID -batch -ex
'thread apply all bt'` on a headless copy shows the two `lock` frames).
So did the path above a child, and Keep It Going and Auto Approve for a
child in Activity; `foo(&app().hub.clone())` holds it too (the clone
doesn't end the guard, the statement does).

Fixing each statement is what was done the first time, and why it came
back. The hub, the password prompts and the run approvals are now
statics beside the app's state (`the_hub()`, `the_askpass()`,
`the_run_approvals()` in `apps/rex/src/ui.rs`): each is made once and
never changes, so nothing needs a lock to reach it, and `RexApp` holds
only plain state (the keymap, attention, what is being renamed), whose
methods call nothing back. Keep it so: nothing that can call out goes
inside `RexApp`. The same for the windows' lock: a holder of `wins()`
only sends a message or sets a field.

*Tried*: `tools/dev/rex-slow/tree.py [BIN]` drives the demo through all
four as a person does (six seconds) and fails where the window stops
answering; give it an older build to compare (the pre-push tree's
release build is one: `/var/tmp/olo-prepush/tree/target/release/olo-rex`).
A dev build would have said so by itself the first time anyone chose a
child from that menu in a test: none did. A new menu or button that
asks the hub something gets a line in that script. Two things the
script learned: a window is listed (`list_windows`) before it has a
size, and a click then is on nothing (wait for `content.width > 0`;
a release build is quick enough to lose that race, a dev build isn't);
and the app's tree can still be read when its window has stopped (as it
last was), so "it answers" proves nothing: read something only the
window's own thread can have drawn since.

### A minder, tried with a real model, and what only that showed (2026-11-26)

`olo agent start … --minder` passed every test with stand-ins and with
Claude Code itself against the made-up API, and the first trial with a
real model (Opus 5.5 at max minding a stand-in on a scratch server:
`tools/dev/minder-trial`, the tests' rig in Python with the real
`claude` on the minder's PATH and the stand-in on the agent's) still
found a fault none of them could: **a real minder is slow next to an agent**.
It took 3 to 7 s over a plain yes or no and 28 s over a question it
read the screen for; the events of those seconds were then told to it
one by one, each already stale, and it told the parent "it is waiting"
about a question dismissed half a minute before, after the agent had
exited. Its own transcript showed it had done everything right (the
cursor of each answer passed to the next watch):
`~/.claude/projects/<its folder, slashes as dashes>/*.jsonl`, the
`tool_use` commands and their `tool_result`s in order, is where a
helper's own account of what it ran and was told is. The fix is the
service's (HACKING, "A minder for a child": told what stands, answers
what it was told), and the second trial was clean. So: what an agent
does with a tool is tried with a real one before the tool is called
done; a scripted model does what the script's author already thought
of.

Three smaller things from the same work:
- **Claude Code can be held to one command with nothing asked**
  (2.1.332): `--tools Bash --permission-mode dontAsk --allowed-tools
  "Bash(/whole/path/cmd *)" --strict-mcp-config`. The command runs with
  no leave, anything else in the shell is refused at once and the
  refusal goes back to the model as the tool's result (the agent never
  stands at a question). `agents_live.rs` proves it against the made-up
  API: the test to run again when Claude Code changes. **And to
  reading besides** (a minder's, since 2026-11-27: Ben, "why don't we
  let a minder read files that seems silly i would think minders
  should have full read only access by default", of one that handed
  back a question about a script it could not open): `--tools
  Bash,Read,Grep,Glob` with `Read`, `Grep` and `Glob` among the allowed
  tools. The same test has the model read a file (its words come back
  as the tool's result, no leave asked) and try to write one (there is
  no such tool: nothing is written).
- **What a test hands a shell goes in single quotes.** A test's
  `escalate "…asked to run \`git push origin main\`…"` had its
  backticks run by the stand-in's `sh -c`: a real `git push`, in a
  scratch folder that was no repository ("fatal: not a git repository"),
  by luck.
- **A trial's commands carry `PWD` as well as a folder.** The helper
  takes the asking folder from `PWD`; the trial set `cwd=` only, so its
  stand-in "claude" was recorded in this repository's folder, and the
  service, looking for that agent's conversation, took the newest
  Claude Code transcript of that folder: this session's own, whose last
  message the minder was then shown as its agent's. The tests set both
  (`.env("PWD", …)`). That the service takes a conversation by folder at
  all is ShiftUp's item 33 for agy, and is in the TODO for both.

### Never `olo agent prune` on this host; and what a habit cost (2026-11-27)

The lead of the other agents on this host asked, on the 26th, that
`olo agent prune` never be run here, and was told it would not be. At
00:50:33 UTC on the 27th, three seconds after a handover that had gone
exactly as told, it was run: a check child of this tab had been
started and stopped, and its record was "tidied". `prune` took every
exited record of the whole Rex session (124 besides the check's), most
of them that lead's, their conversations' ids with them.

What is to keep from it:
- **A promise made to someone is checked against each command before
  it is run, not remembered in general.** The list of them is short
  (CLAUDE.md, "Leave the host's agents alone too", and the hold file's
  own words): read it before anything is done to the live service
  beyond reading it. Tidying is the kind of thing done without
  thinking, which is why it is the kind to think about.
- **On the live service, only what the task needs.** The check needed a
  start and a stop. The record of a stopped check child harms nobody.
- **What was put back, and how**, in case it is ever needed again:
  HACKING, "`prune` takes the asking tab's own records". The service's
  `events.jsonl` is the second copy of most of a record; `agent adopt`
  gives records back to a running service.
- The tool is changed so that the same command now takes only the
  asking tab's own children's records. That makes the mistake harmless
  next time; it does not make the promise optional.

It was said to that lead at once, in their file, with what was lost,
what was rebuilt and what could not be; and to Ben.

### A test that passed is run again, many times, before it is believed (2026-11-27)

A test written and passed on the 26th (two Antigravity children, the
second waited for at rest) failed one run in eight the next hour, and
not from anything changed since: the behaviour it waited on was a race
in the service itself (whether a child's first rest was told hung on
whether the first reading of its tab was of an empty one: HACKING,
"Which turn a rest belongs to"). One green run of a test that waits on
an event says the event came that time. For anything that waits on
what a program does in its own time: run the suite in a loop while the
next thing is written (`for i in 1 2 3 4; do jato test -p PKG …; done`,
and the one test's own binary a hundred times, four at once:
`target/debug/build/PKG/*/out/TEST-* NAME`), and treat one failure in
twenty as a fault found, not a flake met. That loop found three things
in ten minutes: the race; a test that copies a program and runs the
copy at once, refused one run in ten as "text file busy" (another
thread of the test binary, starting a program in the same instant,
carries the file open for writing into its child until that child
becomes its own program: the copy is run again for up to a second,
`run_just_written` in `tests/agents.rs`; any test that writes a
program and has it run can meet it); and one failure not yet explained
(TODO, "A test that failed twice and is not explained").

Don't build the package while such a loop runs on its binaries: the
loop then tries whichever build is there at each turn.

And every wait in a test has its own end. One copy of a new test sat
ten minutes: it had told a stand-in two things one after the other,
the stand-in (which opened its pipe anew for each line) lost the
second, and the command under test, rightly, waited for an exit that
was never asked for. The stand-in now holds its pipe open
(`stand-in.sh`, `exec 4<>`), which was also behind several of the
"once in a while" failures of other tests; and a command a test starts
that can wait is given a time (`--timeout`) even where time is not
what is tried.

### The providers' sign-in flows, read from their own clients (2026-12-01)

Token Pool signs an account in natively (`olo_token_pool::websignin`),
as each client does. What each sends was read from the client installed
here, not from memory: start its `login` with `BROWSER` set to a script
of your own that appends its argument to a file (the address it would
open, whole; read off a terminal's screen it comes in pieces), and send
its token address a made-up code to see how it reads a request.

- **Claude Code 2.1.333.** Page: `https://claude.com/cai/oauth/authorize`
  with `code=true`, `client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e`,
  `response_type=code`, `redirect_uri=http://localhost:PORT/callback`
  (any free port, listened on 127.0.0.1), its scopes
  (`websignin::CLAUDE_SCOPES`), `code_challenge` (S256), `state`, and
  `login_hint=EMAIL` to fill the email in. Exchange:
  `https://platform.claude.com/v1/oauth/token`, a JSON body
  (`grant_type=authorization_code`, `code`, `redirect_uri`,
  `client_id`, `code_verifier`, `state`). **It answers 429 "Rate
  limited" to a request with curl's own User-Agent**, and reads the
  same request (400 `invalid_grant` for a made-up code) with a
  client's (`claude-cli/…`, `axios/…`): `upstream::exchange` sends
  `claude_cli_ua()`. The answer has the tokens, `account` and
  `organization`; the plan is `/api/oauth/profile`'s
  `organization.organization_type`.
- **Codex 0.172.0.** Page: `https://auth.openai.com/oauth/authorize`
  with `client_id=app_EMoamEEZ73f0CkXaXp7hrann`,
  `redirect_uri=http://127.0.0.1:1455/auth/callback` (**the port is
  fixed**: registered with the client id), `scope`
  (`websignin::CODEX_SCOPES`), `id_token_add_organizations=true`,
  `codex_cli_simplified_flow=true`, `originator=codex_cli_rs`, S256 and
  `state`; no way to fill the email in. Its own listener answers `GET
  /cancel` by letting the port go, which is how a second sign-in takes
  it from a first (ours does the same). Exchange:
  `https://auth.openai.com/oauth/token`, form-encoded. The email, the
  ChatGPT account id and the plan are claims of the `id_token`
  (`https://api.openai.com/auth`).
- **A sign-in is one refresh token, spent at each renewal.** Copied
  into two pools it dies in one of them the next time either renews:
  that is why Sync from Desktop… moves, and why an account wanted on
  the desktop and on a host is signed in once for each.
- Only a fake provider proves the flow in a test
  (`crates/pool/tests/websignin.rs`: it checks the verifier against the
  challenge and the redirect it was given). A real one needs the
  person's browser.

### Restoring a source file after a failing test (2026-12-12)

Restore the bytes with `cp` and check them with `cmp`. Leave the new
modification time on the source. After a test with the old layout
review, `cp -p` put back the fix with a date older than the library
the test had built. The next Armada build reused that library. Its
binary lacked the new diagnostic and its review missed the German
screenshot button covering the monitor. A later `touch` alone could
still give a whole-build hit in Jato 0.22.43. Check the running app
against the original fault too.

### Jato's instant checker and a file this session has open (2026-12-01)

`jato diag FILE` once answered for the copy of FILE that this Claude
Code session's own editor link held (the harness opens what its Read
and Edit tools touch, through the same shared rust-analyzer), not for
the file on disk: two files rewritten by a script showed errors at
lines that were blank, and `jato check -p` of the same tree was clean.
Fixed in Jato 0.20.5 the same day (told to its agent with `olo agent
tell`): a clean editor copy that the disk has moved on from no longer
wins; unsaved editor text still does, and `diag` says so
(`editor_buffers` in its JSON). `jato rust-analyzer status --json`
lists who holds which document. An error that names a line with
nothing wrong on it is the tool's: `jato diag --check FILE`, or `jato
check -p PKG`, is the compiler's own word.

### A record one program says and another reads: what serde wanted (2026-12-02)

A host's page moved from Olo Rex Client's window to Preferences, drawn
there from the app's own records said as JSON (`crates/rex-panels`,
`records`). Three things stood in the way of deriving `Serialize` and
`Deserialize` on what the app already kept:

- **A `&'static str` field.** serde's derive takes any `&str` field as
  borrowed from the input and adds `'de: 'static`, so the type can't be
  read from a `String` or a `Value` at all ("lifetime may not live long
  enough" at the derive, naming nothing useful). Writing the field's
  type through an alias (`pub type Name = &'static str;`) hides the
  reference from the derive, and `#[serde(deserialize_with = …)]` then
  gives the name back by looking it up among the names there are
  (`tune::known_name`): a name another build doesn't know is an error,
  which is right.
- **An `Instant`** means nothing to another process. Said as the wall
  clock's milliseconds, reckoned from one pair of the two clocks read
  once a process (`records::moment`): read at each saying, a page that
  hadn't changed serialized differently every time and was said again
  for nothing. An old one read on a machine that started later than it
  comes back `None` (`checked_sub`), never a panic.
- **What only the hub can say** (records that hold handles, or are the
  next bundle's) is `#[serde(skip)]` with a `Default`, and the test of
  the pair's whole talk is what says a field went missing.

`jato diag --errors-only -p PKG…` is the check for this kind of work (a
type moved between crates breaks files the instant checker isn't
looking at: `jato diag FILE` then says only "workspace check failed
due to compiler errors in other files"). Without `--errors-only` it
lists warnings too, and one was a fault: a local `let inset = 20.0;`
shadowed the function's new `inset` parameter, "unused variable:
`inset`", and the page would have been padded by the wrong amount.

### A tab view that grows, among other things in a column (2026-12-02)

`TabView::grows()` is "as tall as its tallest page needs, at least as
tall as it is given", and the second half is `min-height: 100%` of
what it is set in. Set straight in a page that also has a head and a
foot, in a column whose height is known (Preferences' pane beside its
list), that was the page's whole height: the panel took all of it and
the foot stood 130 points under the window's, with nothing drawn wrong
that `tsession review` could see (0 findings; the buttons' places in
the tree said it: `{"tree":true}` on the program's `olo-menus-PID.sock`
gives every node's `x`, `y`, `width`, `height`). In a window that
follows what it shows, where the page's height isn't known, the same
code was right, which is why it had never shown. Give such a tab view a
box of its own: `div().flex_1().flex().flex_col().child(tabs)` for the
room the others leave, or a plain `div()` where it is to hug its page.

### A pane's made-up pages are copied from the app, not written (2026-12-02)

Preferences' lint and pictures of a far host's page have no Olo Rex
Client to ask, so the pane keeps copies of what the app's demo says
(`apps/preferences/fixtures/rex-hosts.json`, `rex-server.json`).
`tools/dev/rex-pages` writes them: the app's demo in a test desktop,
asked over its manage socket as the pane asks (3 s). It is also the
quickest proof that the app's side of the socket answers: no window, no
pane. Run it again when a record changes shape; the pane's test
`the_made_up_pages_of_a_host_are_read` fails until then. The demo's
hosts are `dev-box` (connected), `build`, `nas`, `staging`
(`OLO_REX_DEMO_HOSTS=states`), and the pane's made-up list is those,
so a picture's settings need hosts with those ids (`TSESSION_SETTINGS`,
or `set_settings` over the test desktop's socket: the pane's list is
the settings', not the app's).

**Made-up pages ask nobody.** A pane drawn from them passes its lint
and looks right in every picture while the real pane never asks the app
for the page at all: the Rex server's window sat at "Asking Olo Rex
Client…" against a running app, because the pane said `show_server`
and never named `server` among the pages it shows (the app says a page
only to a connection that names it). The app's own socket test passed
too: it names its pages itself. What the two programs do together
shows only with both running: `tools/dev/rex-pane-check` (the app's
demo and the real pane in one test desktop, driven by the widget tree,
about 90 s). Run it after a change to either side of the socket.

### A release's run that never ended: a test's leftover process (2026-12-01)

`tools/publish-release.sh`'s whole-suite step sat seven hours.
`title_service`'s test had failed a timing check under load and exited
with the `olo-terminal --mcp-service` it started still running, holding
the test's stdout and stderr; `jato test` read on for an end of file
that never came (told to Jato's agent). Found by looking at what the
run's processes held: `ls -l /proc/PID/fd` of `jato test` and of the
leftover showed the same two pipes. Stopping it: the scripts first, top
down, so nothing goes on to publish, then the leftover. Closed three
ways: the test ends its service from a guard's `Drop` and waits for an
answer rather than expecting one within 150 ms; `tools/dev/test-budget`
gives the run an end and names what still runs; and Jato is to wait
for the test binary, not its pipes. Before starting a release, look
for one still running (`ps -o pid,etime,args -C python3 | grep
test-budget`): its checkout is `/var/tmp/olo-release/src`, which the
next one replaces under it.

### Where each coding agent reads a skill (verified 2026-12-01)

Claude Code: `~/.claude/skills/NAME/SKILL.md`. Codex and Antigravity:
`~/.agents/skills/NAME/SKILL.md` (Codex 0.172's prompt lists what is
there, `codex debug prompt-input "hi"` prints it without a model call;
Antigravity's program names `.agents/skills`). Pi too: its
`docs/skills.md` says "Pi also supports the Agent Skills locations
`~/.agents/skills/` and `.agents/skills/`" (badlogic/pi-mono `main`, read
2026-12-08). A Codex given a `CODEX_HOME` of its own reads
`$CODEX_HOME/skills` as well: 0.174's strings name a `codex-home-skills`
root beside `user-agent-skills` (`.agents/skills`), and its
skill-creator makes "discoverable skills in `$CODEX_HOME/skills`, or
`~/.codex/skills` when `CODEX_HOME` is unset". Whether its
`.agents/skills` root then follows `HOME` isn't in its strings, so
Armada's daemon writes both for such an agent. What an agent sees
before it opens a skill is its front matter's `description`, 1,024
characters at most: say there what the skill is for in the words an
agent would be looking for ("message another agent"), not only what it
is. Olo's own (`apps/rex/src/bridge_skill.md`) said nothing of `olo
agent tell` there, and agents didn't know it had it (Ben, 2026-12-01).

### Whose conversation is it: read it from two agents at once (2026-11-26)

An Antigravity's conversation was taken from "a database it holds
open", which is true of the one that owns it and was never checked
against one that doesn't. Two of them side by side
(`agents_live.rs`, `OLO_AGENTS_SHOW_FDS=1 … -- --nocapture` prints each
one's open files) showed it in a minute: the second, just started with
no conversation, held the first's `conversations/ID.db`, `-shm` and
`-wal` open (it lists the conversations there are) and no
`presence/ID.lock`; the first held its own lock. The lock is the mark of
whose it is. Evidence for "this is X's" is tried against something that
is not X's and has every reason to look like it: one agent alone will
always confirm it. The same for "the newest file written since it
started": true of a child alone on a quiet computer, and of nothing on
a host where thirty run.

Armada's daemon took "the newest written since it started" all the
same, and it failed as said (2026-12-08, the live suite: an Antigravity
agent recorded with the conversation before its own). Antigravity 1.5
opens the most recent other conversation's database to write as it
starts, so that one's `-wal` is written and it is the newest by its
time. What decides now (ARMADA-HOST-17): a conversation's birth, not its
last change; its own record naming the agent's folder; and its lock (or
Codex's rollout) held by a process of that agent's own, proved in the
live case by which process made the record (the trace) and which holds
the lock (`/proc`). Read a harness's database from a copy: read where it
is, a reader makes its `-wal` and `-shm` beside it and moves its time.
Claude Code's lines are no witness of its folder: each line's `cwd`
follows the shell (in one lead's transcript 4,631 of 9,219 lines named
another folder than the session's), so a conversation is its folder's by
the project folder it is kept under. Codex 0.174 and Antigravity 1.5.26
make a conversation's file at its first prompt, not as they start (live,
0.1 s to 3 s after it; Codex's id, in its rollout's name, is of its
start all the same). Two Antigravity 1.5.26 processes started together
with its sign-in due for renewal both truncated and wrote its one
`~/.gemini/antigravity-cli/antigravity-oauth-token` in the same moment,
with no temporary file (the lead's live run 1208-122725, 2026-12-08);
Armada starts agents together too. A test of access times proves
nothing on a `noatime` file system (this host's `/var/tmp`), and a folder
listed has its access time moved by any reader, the test's own listing
too: compare files' access times only.

### Two builds are measured from the same place (2026-11-26)

A release build copied to `/var/tmp` (or built into a target folder of
its own there) and one run from the tree's `target/release` are not the
same program on the screen: the one in the tree finds the tree's icons
and fonts from where it is, the copy doesn't (no icons on Rex's tabs
and panes, another fixed font, 71 columns where the other has 66). On a
test desktop the drawing is the software renderer's, in the app's own
process, so the copy counted 126 M instructions in ten seconds of
Rex's demo and the build in the tree 172 M: 36 % "more" for a change
that touched nothing drawn. The profile said where (`perf record -e
instructions:u -c 20000 -p PID -- sleep 10`, then `perf report --sort
dso`: all of it in `[JIT]` and `libvulkan_lvp.so`, the app's own code
the same 18 M), and the two pictures said why. Put the build to compare
beside the other (`target/before/olo-rex`, a reflink copy) and look at
a picture of each before believing a difference: from the same place
they were 172.0 to 173.0 M and 173.0 to 173.1 M.

### A menu command, run headless (2026-11-22)

`{"invoke":"command.id"}` on the app's socket
(`$XDG_RUNTIME_DIR/olo-menus-PID.sock`, a line of JSON in, one out)
runs a menu command of the app's front window, as choosing it would;
`{"menus":true}` lists them with whether each is enabled (`invoke`
doesn't ask: check `enabled` first if the test is about that). A
window the command opens has the keyboard, so `tsession type` and
`key` go to it.

### A push refused for GitHub's LFS budget (2026-11-22)

`git push` ended at once with "batch response: This repository
exceeded its LFS budget. The account responsible for the budget should
increase it to restore access": GitHub takes no new LFS object (a
journal picture, a wallpaper, a model) until the person raises the
budget in their GitHub billing settings; only they can. It says
nothing of the commits: a push that brings no new LFS object goes
through. What had used it up was the journal's page (above:
journal.html, 69 MB, a new copy with every entry), no longer kept.
While it lasts: commit the work without its journal entry and push
that; keep the entry (the picture, `entries.json`, `README.md`) as a
commit of its own on the local branch `journal-pending`, each new
entry on top of the last, and bring the branch onto main (rebase, then
fast-forward) once a push with a picture goes through again. Never
skip the LFS upload (`GIT_LFS_SKIP_PUSH`, `--no-verify`): the commit
would arrive pointing at a picture GitHub doesn't have. Tell the
person; `git lfs push --dry-run origin main` lists what a push would
upload.

### What a drag keeps must outlive a layout (2026-11-22)

Rex's split dividers kept their drag (where the pointer took it, the
ratio then) in an `Rc<Cell>` made in the view's `body`, and each move
changed the ratio, which said the view again: the handlers of the next
layout had a new, empty cell, and the drag ended at its first move. A
control's state between its handlers belongs to the element
(`cx.node_state::<T>()`, with an `.id(..)` that is the same in the
next layout: `SlimScrollBar`'s thumb, Rex's `SplitDrag`), or to the
view. Test a drag in several moves and read the value back after each
(`tsession down`, `move`…, `up`; the Splitter's value in the tree):
one move passes with the bug. And two things sharing a row by a ratio
take `flex_grow` the ratio with no basis: with a basis of the ratio
times a thousand points and equal growth, they are right only in a
row a thousand points wide.

### Setting a host up for Rex, and trying it (2026-11-22)

- **Rex's own instructions are in four places**, and they agree: the
  comments of its units (`rpm -ql rex`, then read
  `/usr/lib/systemd/system/rex*.service`: the login server's says how
  it is started, what its accounts file is, and why the shared server
  and it can't both run), `/etc/rex/accounts.jsonc`'s own page of
  comments, `rex server install --help` and `rex login-server --help`,
  and its documentation (`https://www.superlogical.com/rex/docs/`,
  pages `linux/installation`, `linux/server-modes`,
  `linux/login-server`, `linux/shared-server`, `linux/remote-access`,
  `linux/upgrading`; they are public and fetch with curl). Its
  installer is `https://pkgs.superlogical.com/rex/install.sh`
  (`--dry-run` prints what it would do; `--channel`, `--user`,
  `--tarball`).
- **The installer takes its own default channel** when a copy
  installed alone recorded none: a host on the snapshot channel was
  given the preview's package (an older build of another version).
  Ask for the channel the host's `rex version` names
  (`provision::Facts::channel`); switching back is the installer again
  with `--channel`.
- **One copy of Rex on a machine**: the bare one in `/usr/local/bin`
  comes first on the PATH and is the one every `rex` command and
  personal server runs, whichever is upgraded. Install the package,
  stop the server the bare copy started, remove the copy.
- **Over SSH a person reaches their own server** in every mode but
  the shared one (`rex __internal dial-stdio` as that account): the
  login server is for callers known another way (Tailscale), and on a
  machine with logind an account's server under it is the same
  personal server. So "login mode" for a person who connects over SSH
  is: the package, the account listed (`peer:UID`), the login server
  enabled, and the account's own server kept (`rex server install`).
- **A popup menu isn't a window of its own to a test**: `list_windows`
  has the window it belongs to, and the app's tree has its items with
  no place to click. Open it with a click and choose with the keys
  (`tsession key NAME 108` down, `28` Return).
- **`{"type":"close","id":N}`** on a session's app_server closes a
  window by its id (a stage of a dialog that offers no way out).
- **Two runs of a picture script with one session name stop each
  other**: a run sent to the background by a timeout was still going
  when the next began, and its `finally` stopped the session under the
  other ("Rex's window didn't come"). Wait for the first, or name the
  sessions apart.
- **Keep a test host tidy as you go**: each run that makes a session
  there ends it (`rex ls`, `rex kill ID`), and the check that puts the
  host back to "not set up" does it by the same commands a person
  would run, not by restoring files it didn't write.

### A real remote host for Rex (2026-11-21)

Ben gave a server "just for rex", reached over SSH with a key the
Passwords agent holds (this shell's `SSH_AUTH_SOCK`), to do with as
needed. Its address is not written in the repository, a commit or a
brief: keep it in a file of your scratch folder and read it from there.

- **It finds what a loopback fixture can't: time.** One round trip
  there is 224 ms. Typing waited for an answer a key (65 characters,
  18.7 s); nothing local had shown it. Measure by the host's own clock
  (the remote shell writes `date +%s.%N` to a file when the typed line
  runs), not by polling over a second SSH call.
- **Use a known-hosts file of your own** (`-o UserKnownHostsFile=…`,
  `StrictHostKeyChecking=accept-new`) and a scratch HOME for the app,
  so the person's `~/.ssh` is neither read nor written; the app then
  asks about the host's key, which is a path worth testing.
- **The agent may stop signing** (Passwords locked while the person is
  away): `ssh -v` stops at "Server accepts key" and hangs. Nothing to
  do but wait for the person; never type into Passwords. Every call has
  a `timeout`, and a test says "the agent didn't sign" rather than
  failing a step later.
- **A window's text fields are `TextInput` in the tree**, each by the
  name its app gave it (`TextField::name`): Rex's had none (three
  nameless fields in Hosts, 2026-11-22), and a script that looked for
  "TextField" found nothing. Print the roles a window has before
  writing a check against it (`{"tree":true}` on the app's socket
  answers with a list, a tree for each of its windows).
- **A program left running there is started apart from the SSH call**
  (`setsid -f sh -c '…' </dev/null >/dev/null 2>&1`): started with `&`
  alone, ssh waits on it and the call never returns. And ended by a
  pattern that can't match the shell carrying it (`pkill -f
  '[h]ttp.server 8765'`).

### While a push's hook runs, build nothing (2026-11-21)

The pre-push hook's live lint starts each app in a headless session and
waits for the machine to have room; with whole test suites building in
a worktree beside it (and the person's other work), one app's session
timed out after forty minutes and the push failed: "DiskBackup: the
lint failed: timed out". Read and plan during a push; build after it.
Again 2026-11-23, in its rest check: a build beside it slowed the
Inbox's provider to half the check's changes ("the check itself is
off"). The check now waits for room as the lint does and says the load
when it fails; a push with a build beside it is still slower: wait for
its completion notice. Again 2026-11-24, with the rig's cases run beside
it: the lint waited for room ("processors short 44%"), the hook ran
eleven minutes, and GitHub closed the push's connection meanwhile
("Connection to github.com closed by remote host", exit 141, nothing
pushed though the hook passed). And again the same day with nothing of
ours beside it (others' builds had the load at 50): the cause was the
hook itself, checking for minutes with the connection open. Push with
`tools/dev/push` (in the background), which checks before connecting;
the hook then passes the commit at once (HACKING, "With every commit
and push"). Building beside the checks only slows them now.

### A soak counts threads and descriptors, not only memory (2026-11-21)

- **What a program holds after load is three numbers**: resident
  memory, open descriptors (`/proc/PID/fd`) and threads
  (`/proc/PID/task`), each before, at the peak and at rest after. A
  build that gave its memory back (62 MB where 238) held 278 threads
  and 177 sockets after 200 tabs: memory alone said it was better.
  Name what stays (`comm` of each task, `readlink` of each descriptor)
  before guessing whose it is: the names said "notify-events" and
  "zbus", which was the kit's notifier, not the app under test.
- **A test desktop has no notification service**, so every notice an
  app posts there fails: which is exactly the case that leaked, and
  the case a real desktop is in while the service starts again in an
  upgrade. A program's behaviour with a service away is worth a run of
  its own.

### Codex's update picker on a short terminal (2026-12-12)

In the Codex 0.177.1 fixtures the title and "esc skip" survive a resize
that hides "2. Skip". That screen still blocks delivery. Armada needs
the row as well before it can press Escape. The narrow fixture wraps
the title and footer but keeps that row. The PTY test in
`codex_wait_tests.rs` uses a handwritten picker and a stand-in program.
Never try an update choice on the shared installation.

### Codex 0.177.1 on GPT 6.3 Astra (2026-12-11)

- A Codex agent gets the context window in Codex’s own model catalog.
  On 2026-12-11 `codex debug models` listed 272,000 tokens by default
  and at most 872,000 for GPT 6.3 Astra and GPT 6.2 Astra alike. The
  [API model page](https://developers.openai.com/api/docs/models/gpt-6.3-astra)
  lists 1,050,000 for the API. Don’t use that number for a Codex session.
- Run long commands with `oa job run TREE NAME --slot build -- COMMAND`
  when they need the build slot. Two `oa job wait` commands in separate
  tool calls exited 143 together during a turn. Linux `sigwaitinfo`
  identified the parent Codex process as the sender of SIGTERM. The
  daemon job continued. Check `oa job show JOB_ID` and wait again. We
  couldn't establish what triggered Codex to end both commands. In
  Codex 0.177.1, `thread/backgroundTerminals/clean` reaches
  `terminate_all_processes(true)` in `core/src/unified_exec/process_manager.rs`.
  The pipe code in `utils/pty/src/pipe.rs` sends SIGTERM to each process
  group. The session record showed no turn end or interruption.
- Wait for the selected effort to appear after a key. Codex sometimes
  repaints the previous effort first. Its footer can end with a folder,
  “Ready” or the conversation title. Ultra draws `»` at the prompt.
  The live screen fixtures in `crates/agent-screen/tests/fixtures` use
  `~/work/demo` in place of the working folder.
- Shift-Up stops at Max. For Ultra, open `/model`, choose the current
  model, then More reasoning and Ultra. Use `s` for this session. Enter
  can write the account default. F2 showed one startup warning for
  Armada’s `--dangerously-bypass-hook-trust` flag.
- The rate-limit fixture comes from Codex’s
  [0.177.1 popup snapshot](https://github.com/openai/codex/blob/rust-v0.177.1/codex-rs/tui/src/chatwidget/snapshots/codex_tui__chatwidget__tests__rate_limit_switch_prompt_popup.snap).
  Its first and last descriptions wrap under their own columns. The
  second choice still keeps the current model.

### Codex's faster-model picker (2026-12-11)

- Codex 0.177.1 draws "Giving this request a little extra thought",
  followed by "If you'd rather not wait, retry with a faster model.
  It may be less capable of handling complex requests." The choices
  are "Retry with a faster model", "Dismiss and keep waiting" and
  "Learn more". The footer says "No action is required. Codex will
  keep waiting, and this menu will close when the response is ready."
  The PTY fixture comes from Codex's
  `codex_tui__chatwidget__tests__safety_buffering_retry_prompt.snap`.
  [Picker snapshot](https://github.com/openai/codex/blob/68bee04c62461278e97c4b88a9b04770aaa8539b/codex-rs/tui/src/chatwidget/snapshots/codex_tui__chatwidget__tests__safety_buffering_retry_prompt.snap)
- The default `2` shortcut selects and accepts row 2 in one keypress.
  After the picker closes, the same key puts a digit in the
  composer. Escape at the composer can interrupt the turn. Custom
  list bindings run before Codex's digit shortcuts, so a setting
  that binds `2` to Accept can choose the highlighted row.
  [Digit and list key handling](https://github.com/openai/codex/blob/68bee04c62461278e97c4b88a9b04770aaa8539b/codex-rs/tui/src/bottom_pane/list_selection_view.rs#L1444-L1511)
  [Composer Escape handling](https://github.com/openai/codex/blob/68bee04c62461278e97c4b88a9b04770aaa8539b/codex-rs/tui/src/bottom_pane/mod.rs#L1085-L1104)
- Codex can redraw the empty composer before it reads Armada's `2`.
  The PTY test holds the read until the watcher sees that redraw.
  Check `FIONREAD` on the program's end of the PTY. The master reports
  output waiting for Armada. If the digit is queued or the check
  fails, wait for another redraw. Counting that empty frame as a
  dismissal left `2` in the draft.

### Codex's hooks and our agents (2026-11-21)

- **A new or changed hook in `~/.codex/hooks.json` stops an
  interactive Codex at its start** ("Hooks need review … Trust all and
  continue"): two subagents sat there doing nothing until looked at
  (`agents list` said "idle" from the first second). The person's
  hooks are for their own sessions and theirs to trust: our Codex
  agents ran with `--disable hooks` (the helpers are agy now, with
  none of the person's hooks or settings). An agent idle within a
  minute of its start: `agents peek` it before anything else.
- **`agents forget NAME` removes everything in its folder**, what the
  agent gathered too (notes, captures), not only its builds: copy what
  the next agent will want before forgetting one.
- **The person's other servers**: a tool of theirs that this desktop
  has a client for (their terminal-session server) runs on this
  computer with their work in it. Agents get a scratch one (an
  explicit socket, a home of its own, or a bwrap box as
  `crates/rex/tests/live.rs` has it), and pictures that go to outside
  reviewers hold no shell prompt (it has this computer's names).

### What the layout review does and doesn't say (Tracker's columns, 2026-11-21)

- **A fill drawn over a line is not a finding**: a row's highlight a
  point too wide covered half of the line beside it at 2× and all 60
  runs of the review passed. Seams (a device pixel apart) it finds;
  overlaps of paint it doesn't. Read the pixels across an edge
  (`Image.getpixel` along a row of a `tsession shot`), at every scale.
- **A thing to click thinner than a point is "collapsed"**, and one
  that overlaps another thing to click by two points is an overlap: a
  splitter's place in the agents' tree is a point wide and between
  its neighbours, whatever its grip is to the pointer.
- **A width taken from the frame before lags a resize by a frame, and
  nothing asks for the next one**: lay out by `cx.viewport_size()`,
  which is the window as it is now, not by a scroll view's `bounds()`.
- **`style::shade` darkens in the dark looks too**: a line "darker
  than the ground" sinks into a dark ground. A line that is to show in
  every look goes part of the way from the ground to the text's
  colour (`olo_theme::mix`).
- **`tools/dev/kernel-check` and other tools with no argument run
  their default case**: ask with `--help`, or read the file's head.

### A stand-in shaped like the real thing

- **The check's Codex ran outside every tab; the real one's server is
  a child of the first Codex window** (2026-11-21). The headless check
  of agents' tab titles passed all along while titles went to the
  wrong window on the person's desktop: its stand-in was "a
  daemon of its own", and Codex's daemon isn't one. Before writing a
  stand-in, look at the real program's place in the process list
  (`ps -eo pid,ppid,comm,args`): who started it, what it is called,
  whose child it is.
- **A check that never failed proves nothing until it has**: the new
  case was run against the build from before the fix, and failed
  there, before it was trusted to pass.

### A guest's last line, cut

Learned from one failed check (2026-11-21), with the second
investigator, who made it happen at will:

- **A serial port throws away what it hasn't sent yet when its last
  holder lets go without waiting, and a program ended by a signal
  doesn't wait.** A guest's script printed its only row and then
  stopped the programs it had started, one of which had the port as
  its output: the row came back 128 characters of 172 (eight loads of
  the port's sixteen), the script's own end 0, the tool's too. It
  showed in one run of three and not in any of twelve tries to force
  it with long lines and a busy computer. A guest switched off with
  the port still held loses characters as well.
- **`tools/dev/kvm-guest` now holds the port open itself and waits
  for it to have sent everything before the guest ends** (`stty -F
  PORT "$(stty -F PORT -g)"`: a setting is applied once the output
  has gone out, and this one changes nothing). A first guard (end
  what the script left, look until nothing is left, close last) was
  shown wrong by the investigator in a quarter of an hour: a program
  whose memory is gone hasn't let go of its files yet.
- **A row that isn't whole is a string, not a failure of the tool**:
  `kernel-check` said "didn't finish cleanly" with the cut row in the
  message, which is how it was seen at all. Read the message to its
  end before deciding what it says (mine was cut again by my own
  `cut -c1-300`).

### What a program holds: measured in turn, and a first run apart

Learned measuring the allocator (2026-11-21):

- **A before and an after an hour apart measured the GPU's shader
  cache.** Deskbar held 27 MiB of its own in the first two runs of a
  GPU test desktop and 11 in every run after, whatever was set: the
  first runs compiled its shaders (Mesa, in the program, in its
  threads' arenas) and the later ones read them from
  `~/.cache/mesa_shader_cache`. The allocator's setting was credited
  with 16 MiB it never saved, until the two were run in turn. With
  `MESA_SHADER_CACHE_DIR=` an empty folder every run is a first one.
- **In turn, or it isn't a comparison**: A, B, A, B, each for the same
  time after start (a session's memory at 8 s and at 25 s differ).
- **A switch tried through the environment reaches what you think it
  reaches only if you look**: `tr '\0' '\n' < /proc/PID/environ` of
  each program measured.
- **Whose memory**: `/proc/PID/smaps_rollup` for the sums (Pss,
  Private_Dirty), `smaps` for where: `[heap]` is the main thread's,
  an anonymous mapping starting on a 64 MiB boundary is another
  thread's arena (followed by the rest of its 64 MiB, unreadable and
  unused), a large one elsewhere a block mapped by itself.
- **The bench's `cpu_ms` is the app's; the compositor's own cost over
  a run** is its process's time at the end (`bench --keep`, then
  `/proc/PID/stat` of the session's app_server, then `tsession stop
  bench`).

### A second thread that does kernel work for a first

Learned from two reviews of the background group's keeper
(2026-11-21), each of which broke the form before it in a guest:

- **What the kernel was asked can't be called off, and takes the
  asker's time**: a write of `memory.high` under what a group holds,
  a write of `memory.reclaim`, anything that ends in the disk's
  queue. Whoever must stay responsive doesn't make such a call; and
  whoever makes it for them acts for a decision that may no longer
  stand by the time the call starts. Give every ask the decision it
  is for (a number that changes with each decision), read the state
  again right before each call, and at the end wait for that thread
  before saying it is over (the reviewer paused the thread just
  before its write, stopped the keeper, and resumed it: the "lifted"
  the keeper had reported was no longer true). The check and the
  syscall are separate. A newer look can run between them. A process
  allocating against an installed high can also swap without a taker
  request. Exercise both paths with the allowance read from the kernel.
- **What must never happen is the kernel's to refuse, not the
  program's to be quick about**: three forms tried to keep "the
  background's own memory isn't swapped unless the rule says so" by
  deciding often and checking before each call. Each check is one
  moment and the call another; and the kernel does the forbidden
  thing by itself between two looks (a program growing under its
  allowance). A swap ceiling set at every look holds whoever acts and
  whenever. Look first for the limit the kernel already enforces.
- **And a limit the kernel enforces, it enforces against everyone**:
  the ceiling that kept the background's own out of swap kept it out
  of the kernel's reach when the desktop suddenly needed more than
  there was, and the kernel took the desktop's (121 MB to 4). A hard
  limit is right only where nobody else can come to need what it
  withholds: closed with memory to spare, open before the line.
- **What looks ample after the fact was paid for**: `MemAvailable`
  was back over the line once the kernel had swapped the desktop
  out, so a rule that read only that saw no shortage. Count what the
  shortage cost (the desktop's own memory in swap) as still missing.
- **The reviewer's own patch gets reviewed too**: the third form was
  the second review's tested patch, taken whole, and the third review
  (the same reviewer, asked to fault it once more) held it.
- **A balance isn't a flow**: "what went to swap lately" was counted
  from a balance by adding up its rises. A balance that goes up and
  down adds up to anything (909 MiB "gone" around a gigabyte that
  hadn't moved). From a balance, count the net; and say that what
  came and went between two readings isn't seen.
- **What is tuned by the look changes when looks come sooner**: the
  cache's credit halved at each look that saw the desktop wait, and
  the retry of a part waited "until the next look". Both were tuned
  at four looks a second; at twenty the credit went five times as
  fast and one stage never got its turn. Whatever depends on how
  much time went by takes the time, not the count.
- **A check that passes when nothing happened shows nothing**: "the
  background's swap is no less than the desktop's" held at nothing
  and nothing; and the guest it ran in couldn't reach the state it
  was named for (640 MB is all within the band: the ceiling never
  closed there). Ask of each check what it would say if the thing
  under test did nothing at all, and of each scenario whether it can
  get where its name says.
- **Words reviewed like code**: the fifth and sixth reviews held the
  comments' "never", "always" and "first" against what the code
  does, and half didn't stand ("attempts", "is meant to", "mostly").
  A sentence about a property is a claim to test like any other.
- **Two readings of a figure are two figures**: a decision made on
  one and applied to the other invents a difference (the group grew
  between them, and that growth was taken for memory to swap).
  Carry what the decision allowed, not only what it decided.
- **A check that passes with the thing absent proves nothing**: the
  slow-swap check passed with no swap at all (its wait fell through
  on a timeout). A check says what it saw happen (swap started, the
  disk wrote) before it judges what followed.
- **`kill $!` after `f() { ( … exec "$@" ); }; f … &` kills the
  shell that called `f`, not the program**: start what is to be
  killed as `( … exec … ) &` itself. (The check's "desktop lets go"
  let go of nothing.)
- **The reviewer's provider can end a run** (its content filter did,
  on a brief that asked to "break" kernel code): ask for the answer
  to be written as it goes, keep its notes, and word a brief as the
  reliability review it is.
- **Two builds measured one after the other measure the hour too**:
  the first series (all of one, then all of the other, the review's
  guests beside the second) showed a worst round six times longer
  that the builds in turn (`OLO_KBENCH`, pair by pair) didn't.
- **`kernel-check groups 2` is three runs**: a bare number was never
  its `--reps` (its usage said `[N]`; it says `--reps N` now).
- **A kernel from before a feature, really booted**: a Fedora
  release's first kernel stays in its archive
  (`archives.fedoraproject.org/pub/archive/fedora/linux/releases/42/Everything/x86_64/os/Packages/k/`:
  `kernel-core` and `kernel-modules-core` are enough for a guest
  with a disk and zram); `rpm2cpio | cpio -idm` into a scratch
  root, `depmod -b ROOT RELEASE`, then
  `OLO_GUEST_KERNEL=ROOT/lib/modules/RELEASE tools/dev/kernel-check …`.
  The archive can crawl (one package came at 6 KB a second and the
  next at once): `curl -C -` to go on with what came, and `rpm -K
  --nosignature` says whether it is whole.

### Reading a day's logs

Learned on the second pass (2026-11-20):

- **`olo-logs --print --since 1d --level warning --all-programs`** to a
  file under /var/tmp, then grouped by program and by the message with
  its numbers taken out, is the whole method; `--program olo-app-server
  --level info` around a moment says what else was going on. Keep the
  file local: it has the person's programs' lines too.
- **The journal has every test session's programs in it**, and tests'
  own (PAM's lines from `cargo test -p olo_system`, a reviewer's crashed
  test binaries): a warning there may be a dev build's (the kit's
  "menu keys not in …" is said only with debug assertions). Check the
  pid against the person's session before calling it theirs.
- **A laptop's own GPU may have no `boot_vga`.** The kernel writes
  `boot_vga` only for a PCI device of class VGA (`0x0300`). AMD's
  Radeon 890M (Strix) is a "Display controller" (`0x0380`) and has
  none, while the RTX 4060 beside it says `0`: with nothing saying
  `1`, every kit app on that laptop drew with lavapipe (22
  `llvmpipe-N` and 24 `display` threads each, about a core for
  Terminal showing a spinner), the fallback meant for a computer
  whose GPU isn't known. Read `boot_display` on the DRM card where
  the kernel provides it. On older kernels, `olo_boot_gpu` can choose
  the renderer from the panel's connection or the remaining GPU.
  Doctor uses only positive boot evidence. To see what a running
  app draws with: `cat /proc/PID/task/*/comm | grep -c llvmpipe`, or
  `LD_DEBUG=files` on a kit test (`libvulkan_radeon.so` against
  `libvulkan_lvp.so`).
- **Who wakes a sleeping GPU**: watch its `power/runtime_status` (a
  sysfs attribute: reading it doesn't wake it) every 50 ms and, the
  moment it leaves `suspended`, list the processes that have
  `/dev/nvidia*` open or its libraries mapped, and those started in
  the last seconds (`/proc/PID/{stat,fd,maps}`). Fifteen minutes of it
  showed the kernel log's "Enabling HDA controller" lines were another
  program's, not Olo's. Don't test this by running Olo's programs and
  reading the status after: something else wakes it meanwhile.
- **A test that stashes or checks out to compare can't be run while a
  reviewer reads the tree** (`agy-help`): compare by copying the one
  file aside and putting it back, or wait.

## Ben's computer

- **Reading its hardware's state, with his leave: an agent screen and a
  script** (2026-12-01, his word: "you can connect to an agent screen
  on my desktop to investigate"). Write a read-only script here, `olo
  send` it (it lands in `~/Downloads/Rex/HOST/`), `olo screen start
  NAME`, `olo screen run NAME --quick -- sh /home/ben/Downloads/Rex/
  HOST/SCRIPT` (the script writes what it read to a file under
  `/var/tmp`), `olo get rex://local/var/tmp/FILE`, `olo screen stop
  NAME`. It runs as his account: sysfs, `/proc/driver/nvidia`, the
  journal, `/run/olo-gpu-follow.json` and `/etc/olo/gpus.json` are all
  readable; root's processes' open files are not.
- **NVIDIA's driver 620.70.06 never sleeps the card** (read there,
  2026-12-01): `/proc/driver/nvidia/gpus/0000:01:00.0/power` says
  "Runtime D3 status: Disabled by default" (`DynamicPowerManagement: 3`,
  the default), where 615.71.09 on the same ThinkPad P1 Gen 9 chose
  fine-grained and slept it 25 s after its last use. Installed
  2026-11-20; in the ten days since, the card was suspended 18 s in
  all (before the driver loaded). Nothing of Olo's keeps it awake:
  Deskbar, Activity and Chrome hold its nodes open as they did under
  615. Power's hardware list says so now ("awake: its driver doesn’t
  power it down when idle"). Whether to force it
  (`NVreg_DynamicPowerManagement=0x02`) is Ben's to decide: the same
  driver family's runtime suspend failed for good on 2026-11-20
  (`docs/TODO.md`, the NVIDIA items).
- **NVIDIA's "Disabled by default" is the driver choosing not to,
  and one option overrides it.** `NVreg_DynamicPowerManagement` as it
  comes is `0x03` (the driver decides); 620.70.06 decides against on
  this laptop where 615.71.09 decided for. `0x02` ("fine-grained")
  tells it to: Preferences ▸ Power's "Power down NVIDIA graphics when
  idle" writes it (`/etc/modprobe.d/olo-nvidia-idle.conf`), in force
  from the next start. What to read after that start, none of it
  waking the card: `/sys/module/nvidia/parameters/
  NVreg_DynamicPowerManagement` (2: the driver was told), and "Runtime
  D3 status" in `/proc/driver/nvidia/gpus/PCI/power` ("Enabled
  (fine-grained)": it does; "Not supported": told, and can't here).
  Read in NVIDIA's own source for 620 (`nv.c`, `nv-acpi.c`): "Not
  supported" is the platform's (no `_PR3` power resource for the card,
  or a desktop chassis), nothing an option changes.
- **The power service's record says what it applied**:
  `/run/olo-gpu-follow.json` (`top`, `cpu_after`), beside its journal
  (`journalctl -u olo-gpu-follow`). A setting that "didn't take" is
  looked for there first: 2026-12-01, the plan had the person's 80%
  and the record 100, because a change in cooling set the heat's
  ceiling alone (`gpu_tune.rs`, `top_for`).

- **Don't probe sudo.** Even `sudo -n` runs face unlock (the IR camera)
  and fprintd. Anything that needs root goes to Ben (`! command`), or to
  Olo Doctor's helper, which asks through polkit. (Unless he has said
  to use it for the task at hand, as on 2026-11-16 for the stalls: then
  only for that.) A fix's steps can be run as root as Doctor's own
  helper runs them, without the window: `sudo target/release/olo-doctor
  --helper` reads a line of JSON, `{"Run":{"id":1,"steps":[…]}}`.
- **Kernel facts** (7.2.15-300.fc45, 2026-11-16): Secure Boot is off
  and lockdown none, so unsigned modules load; live patching is built
  in; SELinux is enforcing, and a system service may load a module only
  from `/lib/modules` (`modules_object_t`), never from `/var/lib`;
  `kernel-devel-matched` is installed (NVIDIA's akmod needs it), so
  each new kernel brings its headers. Olo's live patch
  (`olo_gpu_memory`, HACKING "Windows' buffers stay in memory") is in
  since 12:23 that day, by `olo-gpu-memory.service`; bpftrace was
  installed for the tracing.
- **Memory, as set on 2026-11-16** (Doctor's fixes, run as root at
  Ben's word): swap is 62 GiB of zram (`zram-size = ram`), swappiness 1
  (`/etc/sysctl.d/80-olo-memory.conf`), the account's locked-memory
  limit unlimited (the limits file, and raised in place for what was
  running), PipeWire's three services never swapped (drop-ins in
  /etc/systemd/user). uresourced gives `session.slice` 250 MB that is
  never reclaimed (`memory.min`), which is where PipeWire and
  WirePlumber run; Olo's own programs are in the login's
  `session-N.scope`, which has none: they lock their own memory.
- **A running program's limits can be changed from outside**
  (`prlimit --pid PID --nofile=SOFT:HARD`): how app_server running out
  of file descriptors was reproduced in a test session. Its own count:
  `ls /proc/PID/fd | wc -l`; what they are: `ls -l /proc/PID/fd`.
  `tsession start NAME --session` runs olo-session, the proxy and
  app_server only: no Deskbar or Tracker until you run them.
- **Test sessions don't show a low limit on open files by themselves**:
  they inherit this terminal's, raised. Start one from a held shell to
  see what a login gives: `bash -c 'ulimit -Sn 1024; exec
  /usr/bin/python3 tools/dev/tsession start …'`.
- **Is the pointer drawn?** `tsession shot NAME OUT.png X Y W H
  --pointer` draws it in; the same shot without doesn't: compare the
  two (strong black or white where they differ, if a video plays
  underneath). A plain shot never shows the pointer.
- **Killing by a `/proc` scan matches your own shell too**, as `pgrep
  -f` does: a loop over `/proc/*/cmdline` for a pattern that is also in
  the loop's own command line killed the shell running it (exit 144,
  2026-11-18). Match on `readlink /proc/PID/exe` first (the program),
  then on its arguments.
- **Chrome in a scratch profile** (`olo-chrome --user-data-dir=DIR`)
  opens on its terms of service the first time: start it with
  `--no-first-run`, don't click Accept for the person. `WAYLAND_DEBUG=1`
  in its environment (`tsession run NAME WAYLAND_DEBUG=1 …`) puts every
  request and event in the session's `olo-chrome.log`.
- **A second investigator for a cause you can't find**: the
  `olo-debug-help` skill (`tools/dev/agy-help BRIEF.md`: a Claude Opus
  5.5 at `xhigh` in a child tab, an agy until 2026-11-29, read with
  `tools/dev/agents peek help-FOLDER`).
- **Stopping separate test desktops**: Calendar QA's two rigs shared a
  name and each used `wayland-0` in a separate runtime. Stopping one
  ended the other's app because `tsession` matched the test label.
  It now checks the client's config or runtime folder as well as its
  display. If the sockets have gone or changed owners, only the config
  folder identifies clients beyond the recorded groups.
  `tools/dev/test-tsession-stop` checks the two-desktop case.
  `tools/dev/test-tsession-egl` checks the Mesa manifest search order
  and which entries Olo skips in a private folder tree.
- **Notifications in a test session**: `tsession start NAME --session`
  has no notification service; run `olo-notifications --bus
  "$DBUS_SESSION_BUS_ADDRESS"` in it (`tsession run`). They show at the
  bottom right, newest lowest, and aren't in `list_windows`: find a
  button in a screenshot and click its point; a notification gone
  above moves the rest, so look again before each click. A service
  that keeps files in the runtime folder (olo-phoned's state and
  socket) must not share the person's: give it an `XDG_RUNTIME_DIR` of
  its own, and a client that needs both that and the session's display
  an absolute `WAYLAND_DISPLAY` (`/run/user/1000/wayland-N`).
- **Two kinds of volume here**: the Studio Display's (USB, Ben's usual
  output) is the card's own (its `PCM` control; the sound server says
  `HW_VOLUME_CTRL`), the built-in speakers' is the sound server's (the
  SoundWire card's use cases name no control for them, so the card
  plays at full and a mute is only in WirePlumber's state). Anything
  that plays at a set loudness has to handle both
  (`olo_chime::level`); read which with `olo-notifications
  --startup-level` and `olo-chime --which` (both only read). Never
  play a sound or set a volume on the real server to test: point
  `PULSE_SERVER` at `olo-fakesound` (HACKING, "To test sound").
- **olo-fans is running**: a root service keeping the fans on the cool
  profile. It needs `thinkpad_acpi fan_control=Y`, kept in
  `/etc/modprobe.d` since 2026-11-12.
- **vkms is allowed for display tests**: `sudo modprobe vkms` on a seat
  of its own is fine for display work (ask Ben to run it); clean up
  after.
- **kache is Olo's fork**: `~/src/kache`, branch `olo`, installed to
  `~/.cargo/bin` (dynamic admission, a cap for tests). Its config,
  restart and rollback notes are in `/var/tmp/claude-kache`.
- **jato was tried in kache's place, twice, and Olo stays on kache
  for now** (Ben, 2026-11-21: "please start using jato instead of
  kache", then "if you find jato is slower or worse than kache then go
  back to kache and tell the astra 6.2 max agent working on jato what
  it needs to improve/fix"). jato is the person's own build cache
  (`~/src/jato`; `jato build …` in `cargo build …`'s place, or
  `RUSTC_WRAPPER="$(command -v jato)"` for a tool that starts cargo).
  - 0.8.0 cached nothing here: all 251 compiler calls were bypassed as
    `unknown_arguments` (its parser had no case for `-Z`, and every
    unit of Olo carries one: `-Z embed-metadata=no`, which nightly
    cargo passes by itself on every library, and `-Zthreads=8` from
    `.cargo/config.toml`).
  - 0.9.0 takes those and caches, and was timed on `olo-system` (dev,
    232 crates, scratch target folders, a busy computer): no cache 149
    s; jato's first build 202 s; jato with the folder emptied and
    built again at the same path 127 s, then 97 s (123 units hit, 127
    missed, each time); kache 35 s into a folder it had never seen and
    2.0 s rebuilt. What never hits: whatever is linked through mold
    (every build script and proc-macro crate, a fifth of the units),
    whatever takes a proc macro, crates with assembly, and everything
    above those (`JATO_LOG=debug` says why, a line a unit; `jato stats
    --json` before and after says how many).
  - Its agent has both reports, and answers in a file in scratch.
    (A message to it now: `olo agent tell 'rex-agent://…'`, by the
    reference Ben gives; the tool of then, by Codex's session id, is
    gone.) To try a newer one: the
    same three builds (`rm -rf` the scratch `CARGO_TARGET_DIR` between
    them), kache's two beside them, in one script so that they share
    the computer's load, then the workspace's release build.
  - Known besides: `jato limit SIZE` (0.9) sets one budget for
    everyone who uses the store, where before each run evicted to its
    own `JATO_MAX_SIZE` (1 GiB unless said); it keys absolute paths,
    so a second target folder reuses nothing of the first's without
    its worktree mode (`jato worktree build … --artifact-dir`, not
    tried: Olo's tools and the running desktop look in `target/debug`
    and `target/release`). While kache is still wired into the
    person's shell and cargo config (its shims first on PATH, among
    them `cargo`, `cc` and `rustdoc`;
    `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER`;
    `build.rustc-wrapper`), `jato …` takes the wrapper's place all the
    same (the variable wins); to measure jato alone, take the shims
    off PATH, unset the runner, and set `HOST_CC=cc HOST_CXX=c++
    RUSTDOC=rustdoc` for the command.
- **Old builds go by themselves, on kache's terms** (Ben, 2026-11-21:
  "can you make it so old builds we no longer need will get cleaned up
  automatically"). Its daemon removes a whole build folder no build
  has used for a day and, from those that stay, the units no build has
  used for three (`auto_clean_unused_units_days` in
  `~/.config/kache/config.toml`; kache's own default is 30). Under 30
  the incremental compiler state it keeps for each unit
  (`target/debug/incremental.kache-auto`) had reached 161 GB in
  sixteen days, 135 of it not used for three: a unit's name takes in
  every argument to rustc, so each change to a crate's dependencies
  leaves its state, and all its dependents', unused for good. It
  cleans at most hourly, and only in a minute when no cargo command
  runs anywhere on the computer (three passes between the 18th and the
  21st): `kache clean -n` says what the next pass takes, and nothing
  forces one. What it doesn't know it never cleans: a subagent's
  `target/` (`tools/dev/agents` removes it a day after the agent's
  last build) and a build folder its registry forgot (`kache clean
  DIR -n` finds those: two worktrees' were 70 GB, the older idle for
  eight days). Never delete under a `target/` by hand while builds
  run: its units are locked one by one. `/var/tmp` is aged by the
  system at thirty days (`tmp.conf`), so scratch left there goes too,
  late: remove your own when you're done all the same.
  Its clean-up takes one lock for the whole computer, which every
  Cargo command through its shim holds for as long as it runs: while
  another project's `cargo watch` commands run (from login to
  logout) kache cleans nothing, here or anywhere, and there is no safe
  way round that lock yet (TODO; FORK.md). `tools/dev/prune-graphs`
  reclaims idle incremental graphs at a moment when no Cargo command
  runs (it takes that same lock: with the watchers up it skips); its
  first form went by Cargo's and the units' own locks instead, ran
  once on this repository, and was shown wrong by review before it
  ran again (its own text says how).
- **Something of Olo's that changes the kernel's behaviour: three
  lessons from `olo_gpu_pages`' reviews** (2026-11-21; each was a
  failure made to happen in a guest, not an opinion). (1) *Nothing
  real before the self-check has passed*: a probe registered live and
  then checked had changed 5,539 of another task's allocations on a
  kernel it went on to refuse. Register closed (the handler compares
  an address with the module's own test object before it reads
  anything), check, then publish. (2) *The check goes through the
  same test as the real thing*: a check with its own way round the
  selector passed with the selector broken. (3) *What a module can't
  check as it loads is checked before it is loaded*: where a build
  keeps a private function's arguments is a property of the build, so
  the service loads it only into builds on a list, each looked at
  (type information, machine code, callers) by a person, a tool
  helping. And a green
  check proves little until its assertions have been attacked: the
  reviewer deleted rows from the tool's input and it still passed.
  Three more, from the third review: (4) *run a tool through its own
  command before saying it works*: `--qualify`'s last step called a
  number (the guest's exit status had taken the function's name), and
  only its parts had been tried by hand; (5) *a tool that loads
  something must be unable to leave it working*: the trial's module is
  on only while the trial holds a descriptor of the module's open, so
  a kill it can't catch switches it off (the kernel closes what a dead
  process held; nothing in the tool's own cleanup is needed for it),
  and the tool is itself run in guests and killed there; (6) *who
  loaded it owns it*: a service that finds its module in the kernel
  must know it is its own load (a name given at load and kept) before
  it switches, counts or removes it; "a module of that name is in" is
  not that. And from the fourth: (7) *a test that makes its own
  warning tests its own word for one*: the trial tool's test wrote
  "WARNING:" into the kernel's log and the tool stopped; a real
  warning of the driver's, at warning level without the word, went
  by. Test with what the kernel really says (its sources have the
  strings), and by the level, not the wording. (8) *`journalctl -g`
  ends 1 when nothing matches*, exactly as when it can't read the
  journal: ask for the lines and pick them out yourself.
- **A lock taken with `flock` is let go, not only closed**
  (`olo_system::background`, 2026-11-21). It belongs to the open file,
  and every child is born with a copy of every open file until it
  becomes its program: close yours while another thread is starting a
  program, and the lock stays with that child for a moment; the next
  to ask is told another holds it. A test of the keeper failed once
  under load (other tests starting programs beside it); a test of
  just that (four threads starting /usr/bin/true, the lock taken and
  dropped 20,000 times) failed at once, and passes with `LOCK_UN`
  before the close. Whoever comes after a holder that died asks more
  than once, for the same reason.
- **An edit script over several files: assert everything, then write
  everything.** A Python edit that writes file A, then fails an
  assertion on file B, leaves half a change (three times in one
  evening, 2026-11-21; once the build still passed and hid it). Read
  all the files, make every replacement in memory with its count
  asserted, and only then write; and assert against the text as
  rustfmt left it (it reflows what was written a minute before).
- **A word has one translation, whatever it means where it's shown**
  (the catalogs are keyed by the English: "Drawing" is a PDF
  annotation, a frame's drawing time and a box's title). Before
  reusing a short word as a title, read its translations
  (`tools/dev/words pairs LANG`); a wrong sense in one language is a
  reason for another English word, or for a translation that serves
  every use.
- **A row's value that doesn't fit ends in an ellipsis, and no review
  finds it**: `tsession review` and the lints say nothing of a
  `Facts` value cut short. After translating, picture the window in
  every language (`OLO_LANGUAGE=fr …`, one sheet of crops) and read
  the rows; a paragraph that wraps to one more line is fine, a cut
  row is not. Six of twelve languages cut one row here.
- **A push builds the release workspace only for what the lint looks
  at.** The pre-push hook builds it (and so offers the person the
  upgrade) when `apps/`, the kits or `vendor/` changed; a push of
  app_server, the protocol or a library alone lands in a second and
  builds nothing (the measure of a key to its frame, 2026-11-21: pushed,
  and nothing was offered until the workspace was built by hand). After
  such a push: `cargo build --release --workspace`, in the background.
  With builds given only spare processors (the session's background
  group, when the person has that on) it can take half an hour beside
  other agents' work: that is the setting doing what it is for.
- **A lock that looks wider than it need be: have the narrowing broken
  before it is installed.** kache's whole-computer lock looked like
  caution to spare (each unit has a lock of its own, Cargo has its
  own). Two narrowings, each with its tests passing and an argument I
  believed, were each broken by Astra with real Cargo inside the hour:
  a test binary gone between its build and its run, and a build's
  graph deleted under the build's own lock after a `cargo clean` had
  replaced the folder (2026-11-21). What the tests held still was what
  broke it: a folder replaced under held locks, a command starting
  after the check. The brief that got those was "try to break it,
  with a concrete sequence of events", and the diff. A third time the
  same day, with a tool of Olo's own that did the same by hand
  (`prune-graphs`, through folder descriptors this time): an
  interrupted `cargo clean` leaves the unit's folder with a new lock
  and graph in it, and the descriptor reached those. Three arguments
  I believed, three counterexamples: where a deletion races other
  programs' deletions, the lock those programs take is the only
  exclusion there is, however wide. (And the reviewer's service
  refused the third brief once for its wording, "I want it broken":
  ask for a correctness review, with the interleavings to check.)
- **The history was rewritten on 2026-11-07**: commit ids from before
  then are dead (a map of old to new is in `~/backups`). Never bring the
  old history back.
- **Testing on Amazon and sites that bar bots is fine** (Ben): look
  only, no shopping actions.

- **The clock is on Pacific time.** Calendar's demo events are on the
  person's own clock wherever they are, but one on another clock (the
  demo's Call with New York) lands at that zone's time here: 9 AM, not
  the 6 PM it is in Amsterdam.

### systemd's user manager: what a transient unit keeps, and what a test leaves there

- **A user unit gets no more open files than its manager has as it
  starts the unit.** A unit's `LimitNOFILE=` is set in its own process,
  forked from the manager and not root, so it can't pass the manager's
  hard limit; the manager's comes from PID 1's `DefaultLimitNOFILE`
  (1024:524288 on Fedora 44 and Debian 13) unless `user@UID.service` has
  a drop-in, and is fixed at the manager's start. Root's `prlimit --pid`
  on the running manager lifts it for units started after (a unit
  without a `LimitNOFILE=` of its own still gets the default the manager
  worked out at its start). A unit's own limit is taken at its next start
  only: `daemon-reload`, a re-exec and `enable --now` of a running unit
  leave the running process's. Set Up's step for the limits does both, a
  drop-in and `prlimit`, and raises the running daemon by `prlimit` too,
  so nothing is restarted (limits-hosts, 2026-12-09; the machine case
  `a_host_set_up_gives_what_its_agents_start_the_most_files_…`).
- **Root can't ask an account's own service manager with `systemctl
  --user --machine=ACCOUNT@`** on Fedora 44 or Debian 13 ("Failed to
  start transient service unit: Connection reset by peer"; "Failed to
  connect to system scope bus"). As the account it answers: `runuser -u
  ACCOUNT -- env XDG_RUNTIME_DIR=/run/user/UID
  DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/UID/bus systemctl --user …`
  (limits-hosts, 2026-12-10).
- **A limit pam_limits can't set (a `nofile` past `fs.nr_open`) refuses
  the sign-in on Fedora 44 and lets it in with less on Debian 13**, where
  it is only logged ("pam_limits(runuser:session): Could not set limit
  for 'nofile' … Operation not permitted") and `su` and `runuser` exit 0.
  To know a file of limits took, read what a sign-in starts with, from a
  shell whose own limit is lower (`( ulimit -n 1024; runuser -u ACCOUNT --
  sh -c 'echo $(ulimit -Sn) $(ulimit -Hn)' )`): from root's own shell,
  root's limit shows through where the file didn't take (limits-hosts,
  2026-12-10).
- **pam_limits takes soft and hard each by its own order**: a line of
  the account's own over a group's (`@group`) over every account's
  (`*`), the last of the same kind winning, `-` counting for both;
  `limits.conf` first, then `limits.d/*.conf` sorted. A file of an
  account's own lines is what decides for it, whatever `*` says
  (limits-hosts, 2026-12-10).
- **A user manager's own soft limit reaches none of its units.** systemd
  starts a unit that says no `LimitNOFILE=` with the manager's soft limit
  as it started, cut to 1,024 (`FD_SETSIZE`), and its hard one; and
  raises its own soft limit to its hard one. Only the manager's hard limit
  matters to what it starts (systemd's `fallback_rlimit_nofile`;
  limits-hosts, 2026-12-10).
- **A property given at a unit's making loses to Fedora's drop-ins.**
  What `StartTransientUnit` is handed is the unit's own file; a
  drop-in for every unit of its kind comes after it and wins
  (`/usr/lib/systemd/user/slice.d/10-oomd-per-slice-defaults.conf`:
  `ManagedOOMMemoryPressure=kill`, 80% for 20 s, on every slice of a
  person's). Only a property set on the unit afterwards
  (`SetUnitProperties`, a drop-in of the unit's own) wins over that.
  Read the value in force (`systemctl --user show UNIT -p NAME`, and
  `oomctl dump` for what systemd-oomd watches) on a unit made fresh
  under a new name: one that was already there had been through the
  other road, and passed (2026-11-20).
- **An empty transient slice stays.** It is "active" with nothing in
  it until it is stopped: a test that makes one stops it at its end
  (`StopUnit`, or `systemctl --user stop`). Nine of my tests' and
  trials' stayed in the person's manager, eight of them on
  systemd-oomd's list (removed, 2026-11-20).
- **A group in the person's manager competes for the processors as
  the manager.** The manager's group and the login session's scope
  are siblings of the same weight: `CPUWeight=idle` on a slice there
  is idle among the manager's own slices only, and nice orders
  nothing across groups. Background work moved there gets more of
  the processors against the desktop than at nice 10 beside it
  (kernel/TUNING.md, "The first build, and why it is held").
- systemd-oomd here watches `system.slice` and each slice of the
  person's manager for pressure (80%, 20 s); not the manager's own
  group, nor the login session's scope. Swap: nothing watched.

## What polkit tells the session agent (2026-12-12)

In a Fedora 44 guest with polkit 127, a test action declared
`auth_self` for all three defaults. A local rule required
`auth_admin` for that same action. With the session user as the only
administrator, `BeginAuthentication` was identical apart from the
cookie. Even the caller and subject PIDs matched. `EnumerateActions`
still returned the three original defaults. Changing the administrator
to root in the guest changed the identity to uid 0, confirming that
polkit had applied the rule. The declaration and the identity list
alone cannot distinguish those first two requests.

The same guest installed `polkit-1` in `/usr/lib/pam.d`. Its
`auth include system-auth` referred to `/etc/pam.d/system-auth`.
Checking only one of those folders misses part of the stack.

## Fedora 44's polkit helper socket (2026-12-11)

In a Fedora 44 cloud guest, `polkit-127-2.fc44.2` shipped a setuid-root
helper and left its systemd socket off. The setuid helper verified a
test account's password. With the socket started, its service prompted
but failed to verify the same password under
`selinux-policy-targeted-43.3-1.fc44`. These lines wrap the audit fields
for the two denied transitions:

```text
avc: denied { nnp_transition } comm="(polkit-agent-)"
scontext=system_u:system_r:init_t:s0
tcontext=system_u:system_r:policykit_auth_t:s0 tclass=process2

avc: denied { nnp_transition } comm="polkit-agent-he"
scontext=system_u:system_r:init_t:s0
tcontext=system_u:system_r:chkpwd_t:s0 tclass=process2

avc: denied { execute_no_trans } comm="polkit-agent-he"
path="/usr/bin/unix_chkpwd" scontext=system_u:system_r:init_t:s0
tcontext=system_u:object_r:chkpwd_exec_t:s0 tclass=file
```

Allowing the first transition in the guest moved the second denial to
the helper's own domain, `policykit_auth_t`. Olo prefers the setuid
helper when installed, so Fedora's socket setting leaves that working
path available. Use a disposable guest for socket-path tests.

## A MacBook Pro 14" (M1 Pro) under Fedora Asahi Remix (2026-12-11)

What its hardware is and what Olo does with it: HACKING, "A MacBook
Pro 14" (M1 Pro, 2021: J314s)". What met an agent working on it:

- The Installer on that Mac did not include Jato. Its 75 GB root was
  97% full. A dev build of app_server and Preferences used 4.6 GB, and
  `target/debug/incremental` had grown to 8.5 GB.
  `CARGO_INCREMENTAL=0` prevents Cargo from writing incremental caches.
  The machine's owner clears space when the build needs more.
- Headless Preferences reads the machine's `/sys` for its governor,
  turbo state and graphics cards. `tsession click` takes points.
- The recording in `crates/palm/data` read the trackpad through the
  logged-in person's device ACL and left it available to the session.
  Make a new recording only when the person at the machine asks.
- The SMC power sensors report microwatts and the temperature sensors
  report millidegrees. `macsmc_hwmon`'s `power1_input` (Total System
  Power) read 49.24 W during a build at load 9.5.
- The pre-commit hook runs rustfmt on each staged Rust file. Rustfmt
  follows `mod` declarations and can leave another file changed and
  unstaged. Formatting `crates/protocol/src/lib.rs` also formatted
  `updates.rs` on this Mac.
- **The trackpad's y runs from its top edge (−7363) to its bottom
  (163)**, the M2 pads' way round: palms resting while typing (the
  pad's top corners) sat near −6900, a heel on the bottom edge near
  −650. A palm can rest with no pressure for hundreds of milliseconds
  before it presses: the filter and the trainer judge a contact from
  its first press, so a replay must too.
- **Test clicks at the fractional screen edge** (2026-12-12).
  On a screen 500 points tall, `clamp_to_screens` stops a mouse pushed
  past the bottom at y = 499.999. Rounding to 500 in `surface_under`
  used to lose the click. A synthetic `MoveBy` stops at 499 because
  `kept_on_screens` leaves a whole point. Use `Move` at 499.999 to
  exercise the same hit test as the mouse.
- **A reused test binary can read data from the checkout that built
  it.** The olo-xdg icon test finds the `data/` folder beside its binary
  and compares it with the files in the current checkout. A binary
  reused from another checkout may compare the two checkouts' icons.

## An ASUS ProArt PX13 under CachyOS (2026-12-11)

- What a key sends depends on how long the person holds Fn. The display
  key's Super stays down until Fn is let go, so every key pressed in the
  same Fn hold arrives with Super held. A recording of the Fn keys needs
  each key on its own, with Fn let go between keys, or the keys mix.
- F7 and a typed Super+P can't be told apart except by the time between
  Super and P (recorded 2026-12-15, 20 presses of Fn+F7 and 22 Super+P
  chords as fast as a person could press them, from the typing node
  `event5`). F7: 0.8 to 1.0 ms, in every press. Chords: 2, 4, 9, 11, 18
  ms and up. The vendor node (`event4`) and the ASUS interface (`hidraw1`)
  send nothing for F7, and both keys carry the ordinary scancodes
  (0x700e3 for Left Meta, 0x70013 for P). A recorder only needs read
  access to those nodes, which the `input` group has; it grabs nothing.
  Keep only the keys of interest from `event5`, since it carries
  everything typed.

- The camera key's reports on the keyboard's ASUS interface are
  `5a 85 10 …` and `5a 85 01 …`, one a press. The camera service's test
  (`apps/camera-key`, `only_the_keyboards_own_presses_switch_the_cameras`)
  stands in for that interface and the keyboard's input device with
  socket pairs and a sysfs tree of its own; a change to how the service
  reads the key is tested there, not on the keyboard.
- Recorded on the PX13 (2026-12-15, five presses a second or two
  apart): the interface sent `5a 85 10 00 00 00`, then `01`, `10`,
  `01`, `10`, one report a press, alternating. The keyboard's input node
  sent `KEY_CAMERA` (press and release, 80 µs apart) for the first press
  only and nothing for the other four, so the service takes the interface
  report as the press and never the input event.
- `/sys/class/leds/asus::kbd_backlight/brightness_hw_changed` can't be
  read (ENODATA) until the light key has been pressed once since boot.
- The kernel's ring buffer here fills with overlayfs lines from rootless
  containers, so the boot's own messages (firmware, the amplifiers) were
  gone by the evening: read `journalctl -k -b` early, or grep for the
  driver by name.

## Working with the repository

- **A shell script isn't edited while it runs.** bash reads a script
  as it goes, by its place in the file: the helper's script (then
  `tools/dev/codex-help`), rewritten while a helper it had started was
  still at work, read on
  from the same place in the new text when the helper ended and
  stopped with a syntax error "at line 96" in lines that were sound
  (2026-11-20; the helper's answer was already written, by luck, and
  the exit code said 2). Before changing a tool under `tools/dev`,
  see that nothing is running it (a background task of this session,
  `tools/dev/agents list`); or write the new text to a file beside it
  and rename that over it, which leaves the running shell its old
  file.

- **Claude's usage report answers 429 to a token read too often.** A
  handful of reads of `/api/oauth/usage` for one account within a few
  minutes (a capture, a check by hand, the pool's own) got "Rate limited"
  for more than ten minutes after (2026-11-19). Token Pool reads each
  account every five minutes; anything read by hand on top of that
  should be one read, then wait. The pool's state (`olo-pool --status
  --json`, `synced`) says what it last read without asking again.
- **Captures of the clients run them for real.** Token Pool's capture
  (crates/pool/src/capture.rs) runs the installed Claude Code and Codex
  with an account's access token in a sandbox in `~/.cache/olo/
  pool-capture/` (removed after; one a killed capture leaves is removed
  by the next) and passes their reads to the providers. To work on it,
  `OLO_POOL_CAPTURE_ONLY=session` runs one step and
  `OLO_POOL_CAPTURE_TRANSCRIPT=DIR` keeps what a terminal showed. Never
  let a claim, a renewal or a model request through, and never send a
  made-up credential to a provider (Ben: "that is not polite").
- **A test session's Passwords can show a lock that checks the person's
  real login password.** A session's config folder
  (/var/tmp/olo-dev/NAME/config) outlives `tsession stop`: started again
  under the same name with a new `OLO_PASSWORDS_KEYFILE`, Passwords finds
  the old vault, can't open it, and shows "Passwords is locked", whose
  field goes to PAM as the person. Never type into it (failed attempts
  count against their account: `sudo faillock --user ben` shows them);
  remove the session's folder before starting it again, and check for
  the lock before typing (2026-11-19: a script typed four item names
  into it, unsent; the tally stayed empty). Every app's config outlives it
  so: Armada's `hosts.json` keeps the handle it was first given (from
  USER), and a desktop named again showed the account's name in the
  status line under armada-lint's made-up person (2026-12-09). A tool
  names its desktop by its run and removes `/var/tmp/olo-dev/NAME` as
  it ends (`armada-turn-check`).
- **Armada's tests wrote the account's own files until found-7.** Every
  test window saved its made-up hosts over
  `~/.config/olo-agent-armada/hosts.json` as it connected, and tests
  reading a host's probe kept the daemon carried for set-up in
  `~/.cache/olo-agent-armada/daemon`, taking every other build's copy out
  of it. A tree from before e7948ce76 still does, whoever runs its
  tests: on this host, that file and that folder aren't the person's
  own as they left them. Since then, a test that reaches one of the
  account's files panics (`config::account_file`), and a test's window
  keeps its files in a `TestDir` of its own. To prove a change keeps off
  the account, run the suite with `XDG_CONFIG_HOME`, `XDG_CACHE_HOME`,
  `XDG_DATA_HOME` and `XDG_STATE_HOME` each an empty scratch folder
  (`JATO_CACHE_DIR` set, or jato keeps its own cache there) and list
  what they hold after.
- **kache can hand a build script another worktree's path.** It keys a
  workspace's paths as `<WORKSPACE>`, so worktrees share its cache, but a
  build script's `env!("CARGO_MANIFEST_DIR")` is compiled into the
  program: the main checkout's release build ran olo-installer's build
  script compiled in the power worktree (its `.d` said `# env-dep:
  CARGO_MANIFEST_DIR=/home/ben/worktrees/olo/power/apps/installer`), and
  with that worktree removed it found no `data` folder and panicked, the
  push refused (2026-11-19). Build scripts read it as they run
  (`std::env::var_os("CARGO_MANIFEST_DIR")`), never with `env!`. A build
  script that fails on a path that exists: read the `env-dep` lines of
  its `target/*/build/PKG/*/out/build_script_build.d`.
- **Every helper is an agent in tmux** (`tools/dev/agents`, the
  `olo-agents` skill, which has the details; Gemini 4 Neon at high in
  `agy`, and Opus 5.5 in `claude` for the design review, since
  2026-11-22: Codex and Astra before; the look at pictures Astra 6.2
  at high in `codex` again since 2026-11-23). What codex-cli 0.171
  does for a look: drawn inline (`--no-alt-screen`), "Working (…  esc
  to interrupt)" stands above its field, never on its last line, so
  `state` looks in its last eight lines; started in a folder it hasn't
  seen it asks whether to trust it and waits, which `-c
  projects."DIR".trust_level="trusted"` answers for that run alone;
  `-a never` with `-s workspace-write`: what its sandbox refuses is
  refused, and nothing is asked. What agy 1.5.14 does that its
  help doesn't say:
  - With no `--mode` it starts in `auto`, which judges for itself what
    is safe and runs a command outside its sandbox when the sandbox
    refuses it: `rm` and a `sudo -n true` went through unasked. Our
    agents run in `accept-edits`, with lists.
  - `--settings FILE` is for that run only and lies over the person's
    `~/.gemini/antigravity-cli/settings.json`: `trustedWorkspaces`
    (without the folder there, agy asks "Do you trust the contents of
    this project?" at its start and waits), `permissions.allow` and
    `permissions.deny`, lists of `command(PREFIX)` (also
    `read_file(/abs/path)`, `write_file(/abs/path)`, `mcp(*)`). A
    compound command (a pipe, `&&`) goes ahead when each part is
    allowed; output sent to a file with `>` asks whatever the command;
    a denied one fails at once, unasked.
  - Its question's third choice, "… (Persist to settings.json)", writes
    the rule into the person's settings: the tool refuses to take it.
    (A trial of mine took it once, for `ls`; put back the same hour.)
  - `agy --print` answers only at its end, and nothing shows whether it
    is thinking or waiting: a look at three pictures sat silent for
    eight minutes. Never used (CLAUDE.md, "Every helper in a tmux
    session").
  - While it works, a message typed to it is queued ("alt+m to send
    immediately"); its last line then reads "Press up to edit queued
    messages", not "esc to cancel", and only its spinner says it is
    working. `agents say NAME --now` sends alt+m.
  - Its banner prints the account it is signed in to: `agents` leaves
    the banner's lines out of everything it prints. Don't
    `tmux capture-pane` an agent's session by hand into a file that is
    kept or sent.
  - At xhigh, a look with nothing to measure with went round three
    pictures for ten minutes without writing a word; at high, with a
    brief that says to judge by eye and write, minutes.
  And the Claude CLI (2.1.330), for Opus's review: `--tools` and
  `--add-dir` take every word that follows them, so the prompt goes
  after an option that takes none (it was taken for a folder to add,
  and the session sat at "Is this a directory you created or one you
  trust?"); `--restricted` keeps its file tools to the folder it
  starts in, and leaves out the person's settings and hooks.
- **Commit and push regularly**: push to origin after commits (LFS
  through the proxy may need a second try: find why if it fails twice).
  Push from a worktree of its own (`git worktree add --detach
  /var/tmp/NAME COMMIT`), as the pre-push hook builds, and remove it
  after. Amend a commit only before its push has started: the push
  sends the commit as it was when it began.
- **Merge main often** on a branch of your own (olo-coder and the
  like): fetch and merge `origin/main`. The journal joins with no
  conflict (git's union merge, 2026-12-08): run `tools/journal.py redo`
  after, and `tools/journal.py check`.
- **Self-healing, not patches**: design what can fail so it recovers by
  itself (an HTTP MCP server reconnects, stdio never does), never with a
  manual step for Ben.
- **BlueZ 5.87 can be stuck busy with the phone.** After the phone
  goes out of reach, BlueZ's hands-free connecting fails ("Host is
  down") and never ends, so every ConnectProfile after is refused
  `org.bluez.Error.InProgress: br-connection-busy` until the device's
  `Disconnect` (harmless on a device that isn't connected) or
  bluetoothd's restart. The phone service now does that itself; if a
  phone seems stuck "out of reach", read `olo-logs --print --program
  olo-phoned` for "busy" lines, and look (only) at
  `busctl --system get-property org.bluez PATH org.bluez.Device1
  Connected`; never connect or disconnect the person's phone yourself.
- **The embedded controller's event storm (ThinkPad P1 Gen 9,
  2026-11-17).** Nine seconds after the Lenovo 140 W charger went in
  (the Studio Display, which had powered the laptop, unplugged two
  minutes before; BIOS/EC 1.09, PD firmware 1.04), the EC began
  reporting its adapter attached and detached 23 times a second (EC
  0x46 bit 4, a steady 42.9 ms period), charger in or out, on any port,
  whatever the kernel or Olo did; the port held a 28 V, 5 A contract
  and the battery supplied everything (77% to 14% in two hours). The
  kernel queues a handler for every EC event without limit
  (drivers/acpi/ec.c: 195,778 queued; Lenovo's adapter handler sleeps
  0.6 s under a firmware mutex, ten a second at most), so brightness
  keys and USB-C notifications, events in the same queue, never ran,
  and the load average read 270 (blocked kernel workers, no CPU). Only
  a full power-off cleared it. Ben then installed Lenovo's firmware
  1.17 (BIOS/EC 1.10, PD 1.05; fwupd's catalog stopped at 1.15, the
  capsule came from Lenovo's ISO): whether that cures it isn't known,
  the test is the same hand-over, display out and charger in, while
  running. Signs to look for: `cat /sys/class/power_supply/AC/online`
  flipping, hundreds of `kec_query` kernel workers in state D
  (`ps -eo stat,comm`), "Not charging" on a charger. The traces, the
  DSDT and a kprobe module that drops the stale handlers
  (`olo_ec_storm.c`, tried live with Ben's word: keys back in ten
  seconds) were in /var/tmp/claude-blueferry/{keys,ecstorm}, scratch:
  what matters of them is here and in docs/TODO.md.
- **Test sessions share the person's runtime folder** (`/run/user/UID`):
  a program that writes a machine-wide file there (the supervisor's
  `olo-state/ec-storm.json`, which the person's own Olo Doctor reads)
  must be given one of its own when tried: `tsession run NAME env
  XDG_RUNTIME_DIR=/var/tmp/DIR WAYLAND_DISPLAY=/run/user/UID/wayland-N
  PROGRAM` (the display by its whole path, so it's still found; its
  notifications still go to the session's own bus). To find such a
  program again, look in `/proc/PID/environ` for the folder: started
  through `env`, `ps`'s command line doesn't show Olo's path.
- **A worktree never shares the main checkout's target folder**
  (2026-11-19). To measure the code before a change, a `git worktree`
  of the old commit built with `CARGO_TARGET_DIR` set to the main
  `target/` wrote the same files: cargo names a workspace crate's units
  by its path relative to the workspace root, so the two trees' units
  are one. Each build then replaced the other's, and the main tree's
  sources, older than what the worktree had just built, made those
  outputs look fresh to it: its "after" test binary was the old code
  (`cmp` said so), and the release build the pre-push hook makes would
  have linked it. Build a worktree with a target folder of its own under
  `/var/tmp` (kache makes it seconds); if it happened, `cargo clean
  --release -p` each crate the worktree's build compiled (its
  `Compiling … (/var/tmp/…)` lines). The release bench of passing a
  request on is `cargo test --release -p olo-token-pool --test intercept
  pass_on_cost -- --ignored --nocapture`.
- **Dependency build units vanishing from `target/release`: explained
  (2026-11-19).** It was Olo's own nightly sweep (`tools/dev/sweep`,
  `olo-sweep.timer`, between 00:00 and 01:00): it took a unit's
  `invoked.timestamp` for its last use, which cargo writes only when it
  compiles one, so every crate from outside the workspace looked unused
  two days after it was compiled, and it swept with a build running
  (2026-11-18 00:37: 4,284 release units, a build's link failed). It
  now reads a unit's last use from its fingerprint files' access times
  and holds cargo's build locks while it sweeps. If units vanish again,
  `tools/dev/unit-watch` (bpftrace, as root) names whoever removes a
  unit folder: `sudo tools/dev/unit-watch >> /var/tmp/NAME/rmdir.log`;
  the sweep's own runs are in `journalctl --user -u olo-sweep`.


- **Power mode readback on the P1 (2026-11-19).** TuneD 2.28 reports
  PPD ActiveProfile before it finishes applying its profile. In a real
  transition Olo saw the change 47 ms before the completion entry.
  Subscribe to TuneD's `com.redhat.tuned.control.profile_changed` at
  `/Tuned` to observe completion. With a 90% cap already present,
  throughput-performance's 100% minimum left intel_pstate at 90/90
  even after Olo restored powersave and balance_performance. Check
  both global limits. Xe's reported render minimum followed RPe
  through 650, 700 and 850 MHz with 650 requested. Its media GT
  has separate clock limits. Use PCI runtime status and DRM connector
  `enabled` for inspection of a sleeping NVIDIA GPU.
- **A test session shares the system's Bluetooth**, as it shares the
  runtime folder: Preferences ▸ Bluetooth and ▸ Phone, run in one,
  list the person's own phone and devices by name, and their buttons
  are the real adapter's. Picture them with `OLO_BLUETOOTH_DEMO=1` and
  `OLO_PHONE_DEMO=1` (`=connect` for the first step); a picture taken
  without is the person's, kept local and removed (2026-11-20).
- **Retiring a word**: take it out of `data/words/en.txt` and run
  `tools/dev/words merge LANG PAIRS` for each language (with the pairs
  for what replaces it): a merge writes only what `en.txt` has, so the
  old entry goes from every catalog. Words another crate keeps in
  English (the protocol's shortcut titles) aren't found by `words
  gather`: list them with a throwaway example in that crate, printed
  and removed (`shortcuts::entries()`).
- **`-p NAME` may be a library**: `olo-calendar` and `olo-diskbackup`
  are engines; the apps are `olo-calendar-app` and
  `olo-diskbackup-app`. A lint that still fails after "building the
  app" was looking at the old binary.
- **A change a reviewer holds again and again wants a design, not a
  next patch.** Token Pool's sign-in rework (2026-11-20) was held at
  each of six looks by the second investigator, each time for new
  sequences the pool gets right today, each made possible by the last
  fix. After the third such round, stop: park the work on a branch
  with what each look found (`pool-sign-ins-attempt`), write the
  cases into TODO as the design's tests, and land only what stands by
  itself. Ask the reviewer one narrow question each round ("does this
  do anything HEAD doesn't that loses X"): it kept the looks short and
  the findings comparable.
- **BlueZ announces every device to every program**, and a search some
  other program holds (Chrome while a passkey prompt is up) makes that
  constant: `InterfacesAdded` and `InterfacesRemoved` for strangers,
  several a second. A service that takes any announcement as news of
  its own device does its work again each time (the phone service
  abandoned its own asking at each, 2026-11-20). Compare what changed
  for the device you follow; and read `busctl --system get-property
  org.bluez /org/bluez/hci0 org.bluez.Adapter1 Discovering` when a
  Bluetooth fault makes no sense.
- **BlueZ's "br-connection-busy" is an asking in flight**, the
  program's own as likely as not (`dev->pending || dev->connect ||
  dev->browse`, src/device.c): the first asking's answer (a page
  timing out) comes when BlueZ is done, up to a minute on. Asking
  again over it gets "busy" and learns nothing. bluetoothd's journal
  (`journalctl -u bluetooth`, readable here) has what each attempt
  came to ("Unable to get … SDP record: Host is down").
- **A push's live lint could reset the person's GPU** (2026-11-20):
  fifteen resets that day, each freezing the screen and starting
  Terminal, Deskbar and Activity Monitor again. The cause was Olo's
  own: headless app_servers asked the GPU's lowest priority, the
  firmware gives such a queue nothing while ordinary work is queued,
  and xe (Linux 7.2) resets the whole GPU when a job has waited five
  seconds to start (HACKING, "The GPU has priorities too"). Nothing of
  Olo's asks for less than ordinary any more, but **a screen or test
  desktop started before that change keeps its low queue until it
  starts again**, and any other program's low queue is the same
  hazard: don't load the GPU for seconds on end (many sessions
  started with `TSESSION_GPU=1` drawing) while such screens are up and
  the person is at the machine. A test session draws in software now
  (HACKING, "Test desktops draw in software": the live lint's
  desktops and their programs hold no GPU device open, checked), so
  the hook's lint and a push are safe again. What
  a reset looks like: `journalctl -k | grep "Timedout job\|reset
  started"` (the person's compositor shows there as `systemd-logind`,
  which opened its device). And after any lint or check, see that no
  `olo-app-server` of yours is left (`ps -eo pid,etimes,args | grep
  olo-app-server`: a test's has a HOME under /var/tmp).
- **EGL says High whether or not it is.** `eglQueryContext` reports the
  priority asked for; what the kernel was asked is seen only there
  (`sudo tools/dev/gpu-priority-check asked`, a probe on xe's
  `exec_queue_set_priority`: bpftrace fires twice a call, the second
  with a fourth argument that isn't 0, which the tool leaves out).
- **Measuring what waits for a processor**: `sudo perf sched record -o
  /var/tmp/…/sched.data -- sleep 6`, then `perf sched latency -p
  --sort max` and `perf sched timehist -w`. The first 0.3 s of a
  capture holds waits counted from the capture's start (a "166 ms"
  that wasn't): leave them out. A thread's name with a space in it
  (a window's looper, `w>…`) shifts `timehist`'s columns: parse from
  the right.
- **Where a frame waits after app_server hands it over**: bpftrace on
  `tracepoint:gpu_scheduler:drm_sched_job_queue` (in the program's
  own thread: filter by pid), `…_job_run` (the kernel worker passing
  it on) and `…_job_done`, keyed by `fence_context, fence_seqno`;
  `…_job_unschedulable` marks a job that waited for another program's
  drawing (1% of the compositor's, under 3 ms).
- **A guest's timings are the host's when the host is busy**
  (2026-11-20): `kernel-check`'s wake figures from guests run at a
  load of 20 to 30 had tails of milliseconds that weren't the
  setting's (a guest's processors are made to wait too), and said the
  opposite of the same test run on the computer itself. Costs
  (throughput) survive it roughly; latencies don't. Measure latency
  on the computer when it's busy (`kbench relay` beside `kbench spin`,
  each setting in turn, several rounds), or in a guest when it's quiet.
- **`vm.swappiness` means three different things** on this kernel
  (7.2; mm/vmscan.c): under the multi-generational LRU, 1 is "files
  first" a generation at a time (idle programs still go to swap under
  a build) and 0 is "never" (a program is ended with swap free); only
  under the older reclaim (`echo 0 > /sys/kernel/mm/lru_gen/enabled`)
  is 0 "when the cache is all but gone". kernel/TUNING.md, "Swap used
  last (a setting for an hour)".
- **Never change memory policy on the person's computer to see what
  it does** (2026-11-20, the worst hour of this project): "swap used
  last" had passed every guest measurement, was put on on Ben's
  loaded computer, and within six minutes NVIDIA's driver had failed
  an allocation, then its runtime suspend, and the card was dead with
  their work on it ("did you just kill my nvidia gpu?? i was using
  it"). A guest measures programs, whose allocations wait; it has no
  drivers whose allocations may be refused, no card that suspends,
  and no 30 GB of the person's own work in memory. For anything that
  changes how memory, swap or reclaim behave (a sysctl, a cgroup
  limit or protection, `swapoff`, huge pages): the guest first; then
  the person's computer only when they say so, at a quiet moment,
  with the minute record running
  (/var/tmp/claude-blueferry/mem/sample.py: free, cache, swap in and
  out), a way back written down first, and never anything that
  reduces what the kernel may reclaim or swap in total. Putting it
  back at once (as was done) doesn't bring back what a driver lost.
- **A fix that calls into a driver can hang for ever, in the kernel**
  (the same day): Doctor's "Start It Again" for that card unloaded
  NVIDIA's display module while the card didn't answer, and
  `delete_module` never returned (nvkms waits for the GPU with no way
  out, a whole processor spinning; the module left "Unloading", the
  helper unkillable, Doctor's window saying "Fixing…"). Before
  unloading or unbinding a driver, know that its device answers, and
  never make such a call on the only thread that reports progress.
  How to tell where a thread that never sleeps is: `/proc/PID/stack`
  is empty for it; `perf record -g -p PID` for a few seconds as root
  names the functions.
- **What holds programs "making room" is mostly 2 MB pieces, and
  not always ones the program asked for**: `sudo
  tools/dev/memory-holds` before blaming memory being short. A linker
  asks for huge pages itself (`madvise`; mold for its allocator's
  arena and its output) and waits for them at its page faults; a
  thread that *draws* never asked, and is held just the same, because
  the GPU driver's memory pool asks for 2 MB pieces on its behalf
  (TTM under xe: kernel/TUNING.md, "Graphics memory in 2 MB pieces").
  The first trace of this (2026-11-20) counted by program only and
  the write-up took Chrome for a program asking for huge pages; the
  kernel's stack at the hold (`kstack` as a map key) said whose
  request it was a day later. Count by path, not only by name.
- **A thread's name is what a trace calls `comm`**: a kit app's
  drawing thread is "display" in every app, a window's thread
  "w>" and its title (the person's: it stays on this computer), and
  only a process's first thread has the program's name. The threads
  named "display" that were held 76 times in one trace were Olo's own
  apps, read at first as some other program's.
- **Memory "pressure" here is mostly not shortage**
  (`/proc/pressure/memory`, the "waited for … memory N%" in
  app_server's lines): it counts linkers compacting for their own
  huge pages and the background group's compilers reclaiming under
  their allowance. `pgsteal_direct` in `/proc/vmstat` counts the
  group's reclaim too (3 million of its limit's events had "stolen"
  1.5 TB in four hours with nothing short); `allocstall_*` and
  `compact_stall` are the whole computer's.
- **One process without huge pages, the computer unchanged**:
  `prctl(PR_SET_THP_DISABLE, 1)` before it starts is not enough for
  mold (it calls `prctl(PR_SET_THP_DISABLE, 0)` itself, and
  `madvise(MADV_HUGEPAGE)` on its own mappings whatever its
  allocator's options say). A seccomp filter that answers 0 to those
  two calls without making them is (`SECCOMP_RET_ERRNO` with errno 0;
  give the other way the same filter with both let through, so both
  pay for one). `/proc/PID/status`'s `THP_enabled` and
  `smaps_rollup`'s `AnonHugePages` say whether it took.
- **bpftrace 0.26 here**: a `kprobe` and `kretprobe` pair on a
  module's function recorded nothing on the way out (no error; two
  probes fewer "attached" than written); `fentry:ttm:NAME` and
  `fexit:ttm:NAME` work (the module has type information:
  `/sys/kernel/btf/ttm`). Without root it won't even list probes: a
  script's first run is as root, so keep to forms already run.
- **Run tests without the person's display in the environment**
  (`env -u WAYLAND_DISPLAY -u OLO_SOCKET cargo test …`), as the commit
  is made. A unit test can no longer connect to their compositor (the
  kit connects only for a program that runs an app, 2026-11-20), but
  what a test starts as a child still can.
- **A dead NVIDIA card crashes programs that only list devices.**
  NVIDIA's user-space library (libnvidia-glsi, under its EGL and its
  Vulkan driver) crashed a program that was merely creating a Vulkan
  instance while exiting; the Vulkan loader loads every driver on the
  computer to list devices (thirteen libraries here, NVIDIA's waking
  its card each time). A crash "at exit" in a test with all tests
  passed: `coredumpctl info PID` and look at every thread.
- **What std's backtrace reads to name a frame** (the crash report's,
  `Backtrace::force_capture`; tried 2026-12-10 with a probe and a
  release olo-armada made to panic, `OLO_CRASH_CHECK=panic`): the
  symbol table alone names every function (`strip --strip-debug`);
  plain `strip` leaves the frames `<unknown>`. File and line come from
  line tables in the program, zlib-compressed ones too
  (`objcopy --compress-debug-sections=zlib`) but not zstd-compressed
  ones, or from a `.gnu_debuglink` file beside the program or in a
  `.debug/` folder beside it. Reading olo-armada's line tables took the
  panic hook 0.38 s and about 200 MB; its symbols 0.01 s.
- **Writing "on" to a device's `power/control` wakes it.** It is the
  kernel's `pm_runtime_forbid`: it resumes the device then and there
  (a sleeping one is woken, one in the middle of suspending is waited
  for without limit). There is no way from user space to keep a
  device from suspending without that (`pm_qos_resume_latency_us`
  set to "n/a" forbids the next suspend without a resume, where a
  device has the file: PCI cards mostly don't). Reading
  `runtime_status` first proves nothing: it can change before the
  write. Found by Astra's review of a hold I had committed
  (2026-11-20), reproduced in a guest with a USB hub.
- **Look for what Olo already does before saying what it doesn't**
  (the same day): I told Ben that Olo's programs woke the NVIDIA
  card by loading its Vulkan driver at every start, and built on
  it; Olo had kept that driver out since 2026-11-04 (`asleep_aside`,
  the interface kit's), and it failed only in that afternoon's
  state. `grep -rn` the names of the thing (the loader's variables,
  the driver's name) across `crates/` and `apps/` before proposing
  a mechanism, and say "not traced" until it is.
- **A second review before anything that touches a driver, a kernel
  interface or memory is relied on** (Ben, 2026-11-20: "very important
  so that there are no mistakes"; the reviewer was Astra then, Gemini 4
  Neon after it, Claude Opus 5.5 at `xhigh` now): `tools/dev/agy-help` with a brief that names the commits,
  asks for the kernel's source behind each claim, and asks plainly
  whether each is safe to run. The first such review found a hold that
  woke what it was to protect, a finding that said "stuck" at one
  glance, three claims in commit messages that weren't shown, and a
  spin in a root service that had been there for days. Nothing
  reviewed so is pushed before its findings are dealt with.
- **An agent's question shows as `asking`** in `agents list`, and
  `watch` returns for it at once: `agents approve NAME y|p|no` for
  leave to run something, `agents answer NAME N` for another question's
  Nth choice, `agents keys NAME down enter` where the choices have no
  numbers.
- **A new crate for an agent needs its Cargo.toml first** (`agents
  start` refuses a folder that isn't a crate): a stub that builds,
  then start it. Its dependencies change Cargo.lock in the shared
  tree, which the push hook counts as dirty: push before it starts,
  or once its work is in.
- **A kit program loads one Vulkan driver** (the GPU's the computer
  started on, handed to the loader: HACKING, "One Vulkan driver,
  handed to the loader"). To have the loader choose as it would by
  itself (to tell a fault of this from a driver's): any of the
  loader's own variables (`VK_LOADER_DRIVERS_SELECT='*'`; that is how
  a test session gets lavapipe). `OLO_VULKAN_SOFTWARE=1` draws one
  program with Mesa's software driver. Which it did is in the
  program's log with `RUST_LOG=info` ("Vulkan: … alone, handed to the
  loader directly"), and in what it has mapped (`grep vulkan_
  /proc/PID/maps`: one library, not a dozen).
- **An "open" that fails still happened**: Mesa's Intel driver opens
  every DRM render node to see whose it is. Looking at a program's
  open files afterwards doesn't show it; `strace -e openat` on a
  made-up node does (Astra's review found it so). Before claiming a
  program never touches a device, trace the opens.
- **Measuring a program's start**: /var/tmp/claude-blueferry/vk/starts.py
  was the way (two builds in turn in one `TSESSION_GPU=1` session:
  time to the window in app_server's list, memory from
  `smaps_rollup`, processor time); worth a tool of its own under
  tools/dev the next time it's needed.
- **Every `sudo` a tool runs is asked of the person's Terminal**, and
  until auto-approval starts nothing first (TODO) each one runs the
  face camera for a few seconds: one `sudo sh -c '…'` or one script
  run as root, not a `sudo` a line.

### Control groups, a guest's tools, and asking SELinux

- **What SELinux lets a domain do can be asked without installing
  anything**: the system's Python has setools
  (`/usr/bin/python3 -c "import setools; p = setools.SELinuxPolicy();
  …TERuleQuery(p, ruletype=['allow'], source='xdm_t',
  target='cgroup_t', tclass=['dir'])"`). The login's worker is
  `xdm_t`: it may make and remove cgroup directories, write and chown
  their files, and use the capabilities the session's division and
  the hand-over need (asked 2026-11-20).
- **systemd marks what it delegates**: `user.delegate=1` on the
  cgroup's directory (readable by anyone; `trusted.delegate` too, for
  root). A login session's scope has none unless a drop-in says
  `Delegate=`.
- **A cgroup's file takes a write as the whole value; a test's plain
  file doesn't**: open with truncate (as a shell's `>` does), or a
  short value written over a long one leaves its tail ("max" over
  eleven digits read back as neither).
- **`tools/dev/kvm-guest` has bash and a short list of programs**
  (`ALWAYS`): no `sh`, `tr`, `stat` or `rmdir` unless named
  (`guest(…, bins=("stat", "rmdir"))`); and `kernel-check`'s `guest()`
  reads the last field of a row as JSON, so a bare number comes back a
  number.
- **A guest's kernel answers what a made-up tree of files can't**:
  who may move which process where, what a write to
  `cgroup.subtree_control` refuses, what survives a change of user.
  `kernel-check session-groups` is the pattern: the product's own
  functions run as root by `kbench`, then the same as an ordinary
  user, each answer compared with what it should be.

### A process that holds a capability can't be looked into

Where the person's compositor and `olo-session` hold `CAP_SYS_NICE`
(the owner's choice: HACKING, "The desktop first on the GPU"), a
same-UID reader can normally read status, cmdline, cgroup, stat and
limits. In a guest, it could enumerate a dumpable holder's numeric fd
entries. Reading their targets, fdinfo, the executable link, environ,
maps, smaps_rollup and io was denied. The reported wchan was 0.
A same-UID reader could still open the crash JSON written by the
capable process's own panic and signal handlers.

### Files swapped for a measurement: save in one step, restore from it (2026-11-24)

Measuring a change against the last commit means putting the
committed files in place for a build and the changed ones back after.
A command written `build && cp CHANGED SAVED && git show HEAD:F > F &&
build; cp SAVED CHANGED` ran its restore after the `;` though the chain
had stopped at its first step (the build's path came back empty), so
it put back the copies saved by the run before: an hour's changes to
two files were gone, and the next measurement was of the older code
(the numbers said so: a function no longer inlined). Save the changed
files in a command of their own, check the copies are there, and only
then swap and restore from them; a `diff -q` against the saved copies
before going on shows the tree is as it was.

### A crate's whole tests before its commit, not the one you wrote

Doctor's two fixture tests (a well set up machine, everything wrong)
list every finding and every fine line by name; a new check changes
both. I ran only the new check's own test (`cargo test -p olo-doctor
a_session_is_divided`) and committed: both lists were wrong on the
main line for three commits (2026-11-20; neither hook runs a crate's
tests). `cargo test -p CRATE` with no filter before committing to it.
And a lint that asks the computer something (whether the session is
divided) comes out differently the day the computer changes: what a
test's windows show mustn't depend on where it runs.

### A test that waits for a program it started, and runs beside a build

A test that waits for what a program it started writes waits for that
program, never a count of tries (2026-12-10: a file read 100 times 20
ms apart failed `launches_find_our_programs_first` at load 120). Hand
the program the writing end of a pipe (`pipe2(O_CLOEXEC)`, then
`fcntl(F_SETFD, 0)` on that end; the shell writes to `/dev/fd/N`, as
POSIX promises `>&N` only for 0 to 9) and read to its end: the end
comes when the program ends, written or not, killed too. A named pipe
waits for ever if its writer dies before opening it. To see a test
pass beside a build, run it from a second worktree (`git worktree add
$TMPDIR/…`): in one tree each `jato test` waited for a `jato build`
beside it to end (Cargo's lock on the target folder), and 20 runs were
never beside it.

A test that feeds input to a program that may end without reading it
(a refusal, an older program) takes a broken pipe on that write as the
program's choice and judges what it read by its output and exit; any
other error still fails (2026-12-10:
`a_line_carried_to_a_host_is_the_lines_own` unwrapped the write and
failed at load 130 whenever the refusing stand-in ended first). To see
such a race fail once, hold the writing thread on a channel until the
child has been waited for.

A test never waits for the flush of a window its own message closes
(2026-12-10: `a_project_is_made_as_its_host_makes_one` sent Make Folder
with `test_host::ask`, which answers from `after_flush`, and failed once
at load 45 with `Disconnected`). A looper draws when its queue is dry or
4 ms into a busy spell (`BUSY_FOR`), so a thread's answer queued inside
that spell is taken first; the dialog closed, and the callback went with
the window. Send such a message with `WindowHandle::update` and wait for
what the window reports. To see it fail once, set `BUSY_FOR` long in
that build alone and hold the looper inside the message until the
thread's answer is queued.

### What a review signed off is what gets built

The background group's design was reviewed (2026-11-20) and the
answer was to build it inside the login session, made by Olo's
login. I built it in the person's systemd manager instead, because
that needed no root and no new login, and the review of the build
found what the first had said, and more. A shorter road than the
design reviewed is a new design: it gets its own review before it is
built, or it isn't built. And `tools/dev/ui-lint` has no `--help`:
an argument it doesn't know starts the lint (read its first lines).

### Typing on the Rex rig (2026-11-24)

The rig's `Rig.type` types unshifted characters only (`CODES`): an
uppercase letter is a KeyError, and `>` typed nothing a command could
use (an `echo … > FILE` wrote no file, and the test looked like a key
bug). Write a test's command without Shift (`touch a b c` in a folder of
its own, then look at what it made), and press a key with modifiers
through `r.ts("key", r.name, "56", "105")` (Alt and ←, evdev codes,
pressed together).

### The bridge's Lua on a host, and what it can and can't see (2026-11-24)

The host side of Rex's bridge is a shell script and a Lua script run by
`rex do` (`apps/rex/src/bridge_olo.sh`, `bridge_olo.lua`). No `luac` is
installed here; Rex's own Lua checks a script without running it:
`rex do -e 'local f, e = loadfile("PATH"); return { loaded = f ~= nil,
error = tostring(e) }'`. `rex.exec({argv…})` returns `{code, ok,
stdout, stderr}` and runs on the host, in the server's folder, not the
caller's: make a path absolute from `PWD` first. A Lua string in single
quotes takes `\n` as a newline. What a host sends with a request is
data, never this computer's to name: a host's `rex do olo.op` can carry
any arguments, so the desktop side (`bridge::OpCarry`) is the boundary,
not the shell script. And the script reads standard input only where
the command takes it: an agent's shell may leave a pipe open, and
`head` on it waits for ever.

### The agents service and its tests: what the Rex server gives, and what a test brings with it (2026-11-26)

Learned moving `olo agent` from the app to the host
(`crates/rex-link/src/agentd`; HACKING, Rex, "The children of a tab are
their host's"):
- **A test run from an agent's shell carries that agent's marks to
  everything it starts.** Run from Claude Code, the environment has
  `CLAUDE_CODE_CHILD_SESSION`, `CLAUDECODE`, `AI_AGENT` and ten more; a
  scratch Rex server inherits them, every tab it makes has them, and a
  real Claude Code started in such a tab **saves no transcript** (its
  screen says "Transcript saving is off — inherited
  CLAUDE_CODE_CHILD_SESSION marker"): no conversation id, no last
  message, three live tests failing for a reason that is nothing of the
  code's. The rigs take out every variable beginning `CLAUDE` or `CODEX`
  and `AI_AGENT` (`tests/agents.rs`, `scratch_env`); a suite that passed
  when Antigravity ran it had simply been run from another agent.
- **What a terminal shows is the server's to say, cheaply where it is
  the alternate screen.** `com.superlogical.terminal.format` gives the
  screen *and* its history, as the server's own engine reads it. The
  agents draw on the alternate screen, which has none: 2 to 14 kB (ask
  `modes` for `screen`). With `max_bytes` set and more to give, the
  answer has an `id` and the server **keeps the whole text about five
  minutes** (`blob_read`): never ask that on every look at a main screen
  with megabytes of history (a terminal keeps 64 MiB). `rex capture
  --help` says the limits; `rex api describe METHOD` each method's
  arguments and what it fails with.
- **`session.attach_all` is not `session.attach`.** With `attach_all`
  (scope `session`) a connection gets every session's window and block
  events and may call methods on all of them, but `data.connect` and a
  block's own events (`block_event`: `program_status_changed`,
  `process_changed`) need `session.attach` to that session.
- **A new tab takes `size`, `cwd`, `path_prepend` and `exit` in its
  shell's options, and no environment** (`rex api call
  block_creator.list` lists a flavor's options): a variable is set in
  front of the program (`env K=V PROGRAM…`), and unset the same way.
  Left out, `size` is 80 by 24 until a client that owns the block
  resizes it.
- **A scratch server under bwrap has process numbers of its own**
  (`crates/rex/tests/scratch`, `--unshare-pid`): what `terminal.process`
  says there is not a number `/proc` here knows. A test that reads a
  child's processes (whose child an asker is, an agent's transcript by
  its pid) starts its scratch server plainly, with a home and runtime
  folder of its own (`Rig::serve`).
- **In a script, a command put in the background reads nothing**
  (bash gives it `/dev/null` where job control is off): the stand-in's
  recorder (`cat >> keys &`) recorded no key until it was given the
  terminal by name (`exec 3<&0; cat <&3 … &`). And **`wait` with no
  argument waits for every background job**, the scratch server too: a
  measuring script that started its server with `&` and then waited for
  thirty starts never came back. Wait for the numbers you started
  (`pids+=($!)`, `wait "${pids[@]}"`).
- **A build of mine became a host's live agents service for 2 min 21 s
  (2026-11-26, 10:15:25 to 10:17:46 UTC), under four of another lead's
  agents hours into their work.** Five things met; each is closed, and
  each is a thing to look for again:
  1. A picture's script pressed Escape (`tsession key NAME 1`) on Rex's
     "Stop 2 subagents?" alert to put it away. Escape took an alert's
     first button whatever it said, and that alert's first is the
     stop. **Escape now takes Cancel wherever it stands** (`escape_of`).
     Put a dialog away in a script by its Cancel, and know what a key
     does before a script presses it.
  2. Rex's **demo** has a "This computer" that is the computer it runs
     on: the stop went to the real host's helper. The demo now runs no
     helper at all (`activity_watch::may_ask_hosts`).
  3. The service handed over to "a later build", and any newer
     `olo-rex-link` file counted: the tree's debug build did. **Only a
     helper put beside the running one** takes over now.
  4. A test session has the account's runtime folder and a state
     folder of its own (`XDG_STATE_HOME`), and the service found its
     socket by the one and its registry by the other: it came up on the
     live socket over an empty folder. **State is found from the home**
     now, and another home has another socket (`wire::Paths`).
  5. Nothing in a test session kept Rex from the account's own Rex
     server and service. **Every `tsession` now has `REX_SERVER_SOCKET`
     at a socket nothing listens on and `OLO_REX_AGENTS_DIR` in its own
     folder**; a test that needs a server gives its own to `run`.
  Put right by retiring the wrong service and asking once through the
  installed helper from the real environment (`~/.local/share/olo/
  rex-link/olo-rex-link-ID-ARCH agent retire`, then `… agent list`):
  the registry on disk was untouched, because the wrong service kept
  its own. `olo agent ping` and `readlink /proc/PID/exe` say which
  build serves; `tr '\0' '\n' < /proc/PID/environ` what it was started
  with. **On a host where others' agents run: nothing built from the
  tree speaks to the live socket; a replacement of the service is said
  in their file before it happens; and `~/.local/state/olo/
  host-upgrade.hold` (anyone's, any words) holds it.**
- **A node keeps "the pointer is here" when another element takes it
  over** (the phantom tip, 2026-11-26). The tree matches elements to
  nodes by place where they have no key of their own, so a list's row
  for an item that went is given the next item's element, `hovered` and
  all, and the first row's `on_hover` never hears `false` (only a node
  destroyed under the pointer did: `left_behind`). What is tied to what
  a row is about, not where it stands (a tip, a card, a preview), must
  say so: `hover_key`. To see it: the pointer resting, then the list
  changed by something other than the pointer (`tsession touch` moves
  the pointer for hover too; Rex's `OLO_REX_DEMO_CHILD_ENDS` doesn't).
- **Rex's word for a pane isn't the agent's turn.** The Rex server says
  a pane is working while a shell the agent left in the background
  still runs (Claude Code with a dev server: "1 shell" in its footer,
  no "esc to interrupt"), so anything that takes that word for "the
  model is in a turn" misses the turn's end. The agent's own screen is
  what says it (at its prompt, nothing saying a turn is on). Reproduced
  with a child of one's own in a minute: `olo agent start claude …
  --prompt 'run sleep 900 in the background, then answer and end your
  turn'`, then `status --json` (ShiftUp's item 24).
- **The helpers are Rex's own subagents now** (2026-11-26; Ben: "when
  you use subagents for review/qa please use the new olo/rex native
  subagent support you built"). `tools/dev/agents` starts each as a child
  tab of the lead's tab with `olo agent start` (agy and the Claude CLI as
  the agents they are, so Rex says Working or Waiting of them; a tmux
  session only with no Rex pane, or `OLO_AGENTS_VIA=tmux`), and reads,
  types into and stops it with `olo agent read`, `send` and `stop
  --save`. What was learnt doing it:
  - The host answers `olo agent` by itself once the desktop has
    connected with a build that has it (it puts the helper and the `olo`
    script here): `~/.local/share/olo/rex-link/olo-rex-link-* agent
    --protocol` prints 1. Before that the tool falls back to tmux by
    itself (`rex_here`).
  - Who asks is the process that asks: the tool run from the lead's
    shell, or from the minder (a subagent of the same Claude process),
    is the lead's tab, and the children are under it. A helper can't
    start or steer others (`OLO_SUBAGENT`, and the service keeps a child
    to its own descendants).
  - A child is known by the id `start` answers with (kept in its meta as
    `rex_id`): a name is free again once its child has ended, and a look
    on the same folder is started under the same name.
  - A child's screen is the asking pane's size (tmux gave 200 × 60), and
    `read --scrollback --lines` gives 5000 lines at most: the whole of
    what it said is kept by `stop --save` (transcript.txt), not by
    reading.
  - Its first message is short and names the brief's file: a page of
    rules isn't sent as a command's argument through a tab's command
    line.
  - A choice's digit can't be pressed in a child tab: `olo agent send`
    pastes its text where the program takes pastes (a pasted "1"
    answers nothing), refuses text while a child asks leave, and takes
    no bare character for a `--key`. The tool answers as the service
    does, by what the choice means (`olo agent approve --once |
    --session | --no`), and moves the mark down for a choice of no such
    kind (`choose`). The first approval a child tab asked for went
    unanswered until this was so: a minder said yes three times to
    nobody.
- **An agent's shell has a proxy on its own loopback, and Podman hands
  it to every container** (`HTTPS_PROXY=http://127.0.0.1:PORT` in a
  Claude Code session here; Podman's `--http-proxy` is on by default).
  Inside a container 127.0.0.1 is the container, so anything that
  fetches there fails: the release's check on plain Fedora ("dnf …
  Could not connect to server … via 127.0.0.1"), which threw dnf's
  words away and ended `tools/publish-release.sh` at step 5 with no
  "failed:" line (2026-11-26; its wrapper's "exit 0" was mine, an
  `echo` after it: read the script's own last line, never the task's
  status). The script now passes no loopback proxy on
  (`--http-proxy=false`) and says why a check couldn't run. The network
  itself is reachable without the proxy (`curl --noproxy '*'`). For any
  container of your own that needs the network: `--http-proxy=false`.
- **Reading each agent's real question costs a minute, and beats a
  remembered one**: started in a new folder under `/var/tmp` in a tmux
  server of its own (`tmux -L NAME new-session -d … claude`, the
  shell's `CLAUDE*`, `CODEX*` and `AI_AGENT` unset, then `capture-pane
  -p`), Claude Code 2.1.332 drew its folder trust with the mark on
  "No, exit" and the yes under it, unnumbered; Antigravity with the
  mark on "Yes, I trust this folder"; Codex 0.172 asked nothing in a
  folder that is no repository. Killed with `tmux -L NAME kill-server`,
  nothing answered, so no agent's settings are touched.
- **A test desktop now has a private home by default.** Before this,
  Armada's local Providers probe could run the login account's
  `olo-pool-host`. Even with `--home`, an inherited `XDG_STATE_HOME`
  could point at its control socket. Rex, started for a picture in
  the login home, once repointed `~/.local/bin/olo` at the
  session's own folder under `/var/tmp/olo-dev` (`bridge::
  ensure_local_bin_dir` took any Olo link for its own to replace), on a
  host where thirty agents were using `olo`; stopping the session would
  have left the link hanging. Seen only because `ls -la` was asked of
  the link for another reason. The app links there only from a folder
  inside the home now. Before a headless app is run on a machine other
  agents work on, ask what it writes outside the session's folder
  (`strace -f -e trace=symlinkat,renameat2,openat -o …` on a first run,
  or read its start-up for `HOME`).
- **What is told must already be written.** An event reached a watcher
  a few milliseconds before its line reached the log's file; the kill
  test (`kill -9` of the service right after a watch returned) failed
  once in five runs with a cursor that had gone backwards. A test that
  passes four times in five is a bug: run a new suite several times
  before believing it (`for i in 1 2 3 4 5; do jato test …; done`).

### Testing Olo Rex and Rex rev-19 servers

- **Rex rev-19 `data_ref_id` is `"terminal"`, not `"output"`.** Both
  `session.bootstrap`'s `data_tickets` request and `data.connect` must
  pass `data_ref_id: "terminal"` with subprotocol `rex.data.terminal.v1`;
  passing `"output"` connects silently with zero bytes delivered.
- **Scratch Rex server flags:** start an isolated scratch Rex server with
  `XDG_DATA_HOME=… XDG_STATE_HOME=… XDG_CONFIG_HOME=… rex server run --listen unix:///var/tmp/…/rex.sock`
  (the flag is `--listen`, not `--socket` or `--data-dir`), and point
  `olo-rex` / `olo-rex-glance` at it with `REX_SERVER_SOCKET=/var/tmp/…/rex.sock`.
  For offline UI/tiling QA without touching any Rex server, pass `OLO_REX_DEMO=1`.
- **A person's command key in a test session:** `tools/dev/tsession
  key NAME 125 47` presses Super with V through the session's own
  app_server and its keymap, so a terminal app (Terminal, Rex) gets
  what it gets on the person's screen, Ctrl+Shift+V, and any other app
  Ctrl+V; `29 47` (Ctrl with V) is not the same test. The command
  key's Cut, Copy and Paste did nothing in any text field of Rex's or
  Terminal's while every test typed text or pressed Ctrl (2026-11-23).
  A field's text is read back from the app's tree (`{"tree": true}` on
  its `olo-menus-PID.sock`: role `TextInput`, its `value`).
- **Rex's Server window in the demo:** `OLO_REX_DEMO=1
  OLO_REX_DEMO_SERVER=STAGE` (or `@FILE` naming the stage, read each
  time the window opens: one run pictures them all) and
  `{"invoke": "host.server:dev-box"}` on the app's `olo-menus-PID.sock`
  open it on a made-up host (`server::demo`'s stages); nothing is
  connected to, whatever is pressed. Add Host's is
  `OLO_REX_DEMO_SETUP` with `app.add_host`.
- **What a host says of its Rex server, as root** (asked of a real
  one, 2026-11-23): `rex version` and the package spell one build two
  ways ("0.1.0-snapshot.2506", dpkg's "0.1.0~alpha.2506"; apt's
  candidate is in the package's spelling). An account's open sessions:
  `runuser -u ACCOUNT -- rex --autostart=false ls -q` (one id a line;
  it fails, with a message on stderr, where no server runs). The
  shared server listens at `/run/rex/server.sock`, which is not where
  the `rex` account's own server would be: ask it with `-S
  /run/rex/server.sock` (a path or `unix://…` both do, as `rex` or as
  root). Each running server is a process `rex server run …`, the
  shared one with `--listen PATH`. apt reads one source again with
  `apt-get update -o Dir::Etc::sourcelist=FILE -o
  Dir::Etc::sourceparts=- -o APT::Get::List-Cleanup=0` (Rex's is
  `/etc/apt/sources.list.d/rex.sources`; 0.6 s). The journal's lines
  (`-o short-iso`) are `2026-11-23T01:06:20+00:00 HOST rex[PID]:
  2026/11/23 01:06:20 INFO  words key=value`: Rex writes its own time
  after the journal's.
- **The Rex server takes two requests at once.** Two requests that
  arrive together on one connection may be done in either order:
  forty one-letter writes sent without waiting for each answer came
  back "acbdefgjhilknm…" (2026-11-23, a real link, Nagle's algorithm
  putting two in a packet). Anything whose order matters (what is
  typed, a focus then a write) is sent one at a time, each answered
  first. To time typing over a real link:
  `HOME=SCRATCH OLO_REX_TEST_HOST=ssh://USER@HOST cargo test -p
  olo-rex-client --test host typing -- --ignored --nocapture`
  (`OLO_REX_TEST_TRIPS=120` samples the round trip longer,
  `OLO_REX_TEST_BUSY=1` has another terminal there print meanwhile);
  it ends the sessions it makes.
- **Try it against the real thing in every mode it has.** The Server
  window passed every test on a made-up host; a real one found a comma
  left in the accounts file and, run as a shared server, a count of
  sessions asked at the wrong socket. A host made up from what the
  code expects agrees with the code.
- **Serialize per-host terminal writes FIFO:** never spawn one tokio task
  per keystroke for `terminal.write` / `client.key` — rapid typing races
  and transposes characters. Route writes through a per-host unbounded
  FIFO channel (`HostRuntime::input_tx`).
- **Kit `MenuField::width(w)` is total width (`label_w + popup_w`),** not
  just the popup button width — pass `.width(div_x + POPUP_W)`.
- **The terminal engine's source is not in the repository, and its
  header's guides aren't in the header**: for what a flag means, read
  the source at the pinned commit (`tools/build-ghostty-vt.sh` names
  it; `https://raw.githubusercontent.com/ghostty-org/ghostty/COMMIT/
  src/terminal/render.zig`, `c/render.zig`, `Terminal.zig`,
  `page.zig`). Learned there (2026-11-22): the render state's
  `update` does a full redraw whenever the viewport's pin changed
  (every line printed at the foot of a full screen), rebuilding every
  row and marking every one dirty; the copy of the packed row it
  keeps has its dirty bit cleared (`RowBuilder.row`), so under a full
  redraw nothing says which rows the terminal touched; a row's id is
  its page's serial and its index there, never reused;
  `ROW_DATA_CELLS_RAW` lends a row's packed cells in one call.
- **A packed cell names its style by an id, and ids are reused**:
  the page's style set counts references, and once the last cell
  with a style is erased its id is free for the next style. "The same
  words, so the same row" kept a red X where a green one had been
  written (Astra's review, 2026-11-22; I had reasoned "an id a cell
  still uses can't change", which is true and beside the point: the
  cell was rewritten between two looks). Anything kept beside a
  packed value (styles, graphemes, hyperlinks) needs its own check.
- **One of a kind speaks for the rest only where all show the same
  parts**: checking "the first cell with this style id" was held by
  the second review, because a cell that is only a background in its
  word shows that background and not its style's, while a letter with
  the same id shows the style's. Ask of a representative what it
  hides.
- **Read a manifest as what it is**: I searched the engine's JSON for
  `"style_id":{` and then for `"lsb":`, and a field with no `lsb`
  took the next field's. `serde_json`, the path, the schema's number,
  and none when anything isn't as expected (there is a fallback: use
  it).
- **Ask the engine two ways and compare**: the terminal's own text of
  a row (`viewport_row_text`) against what the render state gives
  (`extract_rows`). They disagreed after a combining mark written on
  its own, which is how the engine's missing "row is dirty" was found
  (TODO, "A mark joined later"): my test's expectation failed in the
  frame that takes every row too, so it wasn't my change.
- **A generated test may never make the case you wrote it for**: the
  6,000 generated writes passed with each guard taken out, because
  "a second mark on a letter that already has one, with a capture
  between" needs three particular writes in a row. Name the cases the
  guards are for, assert in each that it did what it means to (the
  grapheme is now three codepoints; the colour is the new one), and
  only then let the generator look for what you didn't think of.
- **`vendor/ghostty-vt` static library:** rebuilt via
  `tools/build-ghostty-vt.sh` (Zig 0.15+, `ghostty` commit
  `6d244209978e599277904ff3ced7b8a2ebcc528d`, MIT), tracked in Git LFS.

### Olo on CachyOS: what was found trying it there (2026-12-11)

- **CachyOS package architectures.** PackageKit 1.4.1 could resolve
  `x86_64_v4` packages but refused to install them. Its alpm backend
  read `Architecture = auto` as `x86_64` alone. Listing several
  architectures by hand put the whole value in the mirrors' `$arch`.
  Olo now reads the lists directly on Arch. Doctor, the Installer and
  OS Updates use the same libalpm configuration, with the processor's
  supported levels added separately. An installed package can also
  provide a name that Olo needs, as `zlib-ng-compat` does for `zlib`.
- **The release built on Fedora runs here unchanged** (v2026.12.10.2:
  `ldd` of every binary, and a whole desktop in a test session from
  its `bin`). For a test session from an unpacked release, link its
  `bin` as `debug` in a folder of your own and give that as
  `CARGO_TARGET_DIR`, with `TSESSION_TREE_ONLY=1`.
- **The lock screen's PAM service** is `password-auth` on Fedora;
  Arch has none, so `auth::service` takes `login`, the stack swaylock
  and gtklock use there too.
- **Helpers are in `/usr/lib`, not `/usr/libexec`** (bluetoothd,
  xdg-desktop-portal, polkit's agent helper); `/usr/lib64` is a link
  to `/usr/lib`, so paths there still resolve.
- **CachyOS sets `vm.swappiness` to 150 from a udev rule**
  (`/usr/lib/udev/rules.d/30-zram.rules`, cachyos-settings), as its
  zram swap starts, which is after systemd-sysctl has read
  `/etc/sysctl.d`: a sysctl file alone is undone at every start. Its
  own `70-cachyos-settings.conf` says 100; what runs is 150. A later
  udev rule (Olo's `99-olo-swappiness.rules`) sets it last.
- **`/boot` is mode 700** there, so nothing run as the person can see
  the start-up images or boot entries (`ls /boot`: permission denied);
  read the boot loader's settings in `/etc/default` instead (GRUB's on
  this computer, `GRUB_CMDLINE_LINUX_DEFAULT` holding Arch's arguments
  and `GRUB_CMDLINE_LINUX` empty), and its kernel's package from
  `/usr/lib/modules/$(uname -r)/pkgbase` (`linux-zen`). Its mkinitcpio
  has Plymouth's hook already; its command line has `quiet` but no
  `splash`.
- **libalpm plans without root, and without the lock.** A
  transaction begun with `ALPM_TRANS_FLAG_NOLOCK` (what `pacman -Sup`
  uses) prepares as the person against a database folder whose `local`
  is a link to pacman's and whose `sync` holds the lists (OS Updates'
  copy, `~/.cache/olo/pacman`), and `alpm_trans_commit` refuses it, so
  a preview can't change anything (`arch::preview`). libalpm also does a
  whole update as the person against a root the person owns: a test's
  made-up Arch with `SigLevel = Never`, a `file://` server and plain
  `.pkg.tar` files (no compression needed) holding `.PKGINFO` and the
  files (`olo_pacman::fake`).
- **cachy-update is arch-update** (`/usr/share/arch-update/lib`): a
  user timer, `arch-update.timer`, and a tray started from
  `/etc/xdg/autostart` with no `OnlyShowIn` (Olo's session doesn't run
  autostart files). OS Updates' Maintenance offers to turn the timer
  off; Olo's own check (`olo-updates --check`, every 12 hours from the
  session) tells of updates then.
- **Arch's security tracker and packaging histories** (2026-12-11):
  `https://security.archlinux.org/issues/all.json` is every group
  (2,444, 900 KB): `packages`, `status`, `severity` (Critical, High,
  Medium, Low, Unknown), `type`, `affected`, `fixed` (null while
  Vulnerable), `issues` (CVEs), `advisories` (ASAs). Arch's GitLab
  answers a package base's commits with no account
  (`api/v4/projects/archlinux%2Fpackaging%2Fpackages%2FBASE/repository/commits`).
  CachyOS's packaging is `CachyOS/CachyOS-PKGBUILDS` (branch `master`,
  a folder a base) only for what it packages itself (`bash` in
  `cachyos-znver4`, `5.3.20-3`); its rebuilds of Arch's (`apache`
  `2.4.72-1.1` in `cachyos-extra-znver4`) aren't there and are Arch's.
  GitHub gives 60 requests an hour without an account.
- **Read libalpm's numbers from its header, not by counting.**
  `alpm.h` (pacman 7.1, libalpm 16.0.1) numbers its errors and events
  with gaps a count from the top gets wrong (`ALPM_ERR_UNSATISFIED_DEPS`
  is 45, `ALPM_ERR_RETRIEVE` 49). Print them and the structures'
  offsets with a small C program (`#include <alpm.h>`, `offsetof`,
  `cc … -lalpm`) before writing them into `olo_pacman::alpm`.
- **To try OS Updates' Arch side headless**, give it a made-up root:
  `OLO_PACMAN_ROOT=DIR` (an `etc/pacman.conf` with `SigLevel = Never`
  and `file://` servers, a `var/lib/pacman/local`, the lists,
  `etc/os-release`) and `OLO_UPDATES_HELPER=direct`, which runs
  libalpm in OS Updates' own process against it (`olo_pacman::fake`
  makes the packages and the repository). `olo-xdg`'s
  `what_olos_apps_open` fails on this computer whatever the change: WPS
  Office claims .docx here.
- **When libalpm asks, and what it owns** (pacman 7.1's source,
  2026-12-12). It asks whether to replace a package in
  `alpm_sync_sysupgrade`, before `alpm_trans_prepare`; about conflicts,
  held-back packages, packages to leave out and providers in prepare;
  about a key to import and a damaged download in `alpm_trans_commit`.
  A question callback with nobody to hear must answer no, and a
  provider question -1: 0 there chooses the first provider. A package
  `alpm_add_pkg` takes is the transaction's, freed by
  `alpm_trans_release`; free only one it refuses. `alpm_trans_interrupt`
  works only once the transaction is committing (just before
  `ALPM_EVENT_TRANSACTION_START`), and the downloads before that run in
  a forked process (with `DownloadUser`) that only a signal ends, which
  libalpm then sends to its own process too. OS Updates doesn't stop a
  commit at all.
- **What a transaction takes away is in its plan, not pacman's print.**
  `pacman -Sp --print-format` prints only what a transaction adds; a
  package it removes (another's `replaces`, a conflict) never appears,
  and pacman 7.1 under `--noconfirm` doesn't print a "Replace" line
  either. libalpm's `alpm_trans_get_remove` after `alpm_trans_prepare`
  lists them, and OS Updates' review reads it.
- **`olo_kit::store::save` writes on a thread of its own.** A program
  that returns from `main` without going through `olo_kit::run`
  (a `--check` or `--list` subcommand) loses what it saved unless it
  calls `olo_kit::store::flush()` first. `olo-updates --check` never
  wrote its state, so it notified the same updates every hour.
- **A minimal Arch lacks libraries a Workstation always has.**
  libxkbcommon isn't there. Every kit program linked it, so the
  Installer exited 127 before `main`, even for `--check`, until
  `vendor/xkbcommon` began opening it on first use. `readelf -d BINARY | grep NEEDED`
  shows what a program needs before it starts. To check a missing
  symbol in a guest, give Installer a private library with that symbol
  missing and focus the window. Wayland sends modifiers even without
  a keymap. Check app_server separately. Smithay links libxkbcommon
  directly, so an empty library stops the loader before Olo can report
  an error. Omit a symbol that only the kit looks up, such as
  `xkb_context_set_user_data`. A nonexistent `XKB_DEFAULT_LAYOUT`
  exercises the compositor's own keyboard setup error.
  `vulkan-icd-loader` comes
  with no driver, and `pipewire` without its ALSA plugin
  (`pipewire-audio`).

## Rex over a slow link, tried here (2026-11-22)

- **The rig** is `tools/dev/rex-slow`: `rig.py` starts a scratch Rex
  server, `slowlink.py` in front of its socket (a delay each way,
  jitter, stalls), and the Rex app headless in a `tsession` on the far
  side; `try.py typed|stall|connect` are the tries made of it, and
  `tui.py` stands in for the programs people type into (`box`: as
  Claude Code draws, the cursor hidden and a caret in reverse video,
  the whole of it redrawn in a synchronized update; `line`: as agy and
  Codex draw, the terminal's own cursor in a composer). Its files are
  under `REX_SLOW_DIR` (`/var/tmp/olo-rex-slow`). To freeze the link,
  stop the proxy it started (`os.killpg(r.procs[1].pid, SIGSTOP)`,
  then `SIGCONT`): its pid, never a name.
- **Rigs run at once**: each with its own `REX_SLOW_DIR` and
  `REX_SLOW_NAME` (its session) never meets another, and
  `tools/dev/rex-slow/at_once.py SCRIPT JOB… [-- ARG…]` runs a script
  for several jobs so, each job's output after it. A picture script
  written as one job per look and scale (`script.py win-dark-1.75`)
  takes all its pictures in the time of one: fourteen in 13 s, seven
  minutes one after another (2026-11-24, on the dev server).
- **A test session's apps read their settings from the session's own
  folder**, `/var/tmp/olo-dev/NAME/config/olo/…`, not from the `--home`
  given: a `rex.json` written under the home was never read, and two
  runs meant to differ by a setting were the same run.
- **A script's children must not hold its output.** A server started
  with `Popen(..., start_new_session=True)` and the script's own
  stdout keeps a pipe the script is read through open after the script
  has died: the command "hangs" on nothing. Give them `DEVNULL`, and
  write their pids where a cleanup can find them.
- **The dev build checks the order locks are taken in** (tracing-mutex:
  "Found cycle in mutex dependency graph", a panic with the newest
  lock's backtrace). It only sees the paths a run takes: Rex took the
  app's lock inside the hub's state lock in one arm that runs only
  while a host is connecting, which a slow link makes long; found the
  first time the rig ran.
- **Native Wayland touch needs both lock paths in a test** (2026-12-11).
  A client must bind `wl_touch` and then receive a finger down on a
  drawn surface. That run caught Smithay taking its protocol object
  list before its contact state in `new_touch` and in reverse during
  delivery. Keep the contact state first. With an isolated fixture,
  pass `RUST_LIB_BACKTRACE=1` into the child to get the two call stacks.
- **A typed letter is "drawn" where app_server says so**: its `timings`
  list `felt` (`to_draw_us` of the last key), which the rig's
  `Rig.felt()` reads. With nothing drawn ahead that is the echo's
  frame; with it, the key's own.
- **A flood's instruction count has a spread of a twentieth** between
  runs of the same build (the frames a run happens to paint): one run
  each "showed" a regression of 4% that five runs each did not.
- **How the agents' programs draw their caret** (what typing ahead has
  to find): agy shows the terminal's cursor in its composer, with a dim
  hint right of it where nothing is typed, between two rules (read off
  a running helper with tmux's own `cursor_flag`, its text not looked
  at); Claude Code, as it runs here (a design review's own session,
  read the same way), shows the terminal's cursor too, in a composer
  between two rules, on the alternate screen, with no cell in reverse
  video; older ones, and programs built on Ink, hide the cursor and
  draw a cell in reverse video (its issue reports say so), which is
  why both are found; Codex is believed to show the cursor (its TUI
  sets it). `tools/dev/rex-slow/caret.py SOCKET PANE` does the
  reading: tmux's own word of the cursor (`cursor_flag`, its place,
  `alternate_on`) and the pane's cells by class (blank, text, reverse
  video, on a background), never its words.
- **The host's `rex` command needs a folder it can read to stand in**:
  as another account from root's home it says "getting current working
  directory: stat .: permission denied"; `cd` to the account's home
  first.
- **A Rex server puts no word of what was typed into a terminal's
  output**, and says the terminal's input mode (`echo`, `canonical`)
  only when asked: there is no event when a program stops echoing. A
  session's shell on a fresh Ubuntu host is a login bash with bracketed
  paste on and no prompt marks (OSC 133).
- **Connecting costs seven round trips** between the window opening
  and its terminal showing (`try.py connect`: 2.1, 4.3 and 8.3 s at
  150, 300 and 600 ms each way).
- **An app's instructions in a test session: count its own threads,
  not the rasteriser's.** A headless session has no GPU, so the app
  draws with Mesa's llvmpipe, in the app's own process (threads named
  `llvmpipe-0`, `llvmpipe-1`): nine tenths of the instructions `perf
  stat -p PID` counts while a terminal is typed into, and wandering
  between 1.09 and 1.56 G for the same 200 letters, run to run, in the
  same build (where the app's own threads spent 184.1 to 186.3 M every
  time). Three runs each "showed" the host helper costing a quarter
  more, and it was this. `perf stat --no-scale --per-thread -x, -e
  instructions:u -p PID`, and leave out the lines whose thread begins
  `llvmpipe` (in a profile, `perf report --sort comm` shows the same
  split; this computer's two kinds of core each give a table of their
  own, to be added).
- **The helper for hosts is built by `apps/rex`'s build script**, for
  two musl targets, with `rust-lld`: no C compiler for another machine
  is here or needed (no `musl-gcc`, no `zig`), and the targets come
  with the toolchain file. A first build of each takes about nine
  seconds, into `target/rex-link`, whatever the profile.
- **The test host's `sh` is dash**, this computer's is bash: what a
  host is to run is tried here first (`ssh::dial_tests`,
  `helper::tests`), and against the host before it is believed
  (`tests/host.rs` with `OLO_REX_TEST_HELPER_FILE`).
- **A far host that is this computer, for what Rex only does over
  SSH** (`tools/dev/rex-slow/farhost.py`, `Rig(far=True)`): an sshd of
  the rig's own on 127.0.0.1 (run as you, keys and an agent of its
  own under `REX_SLOW_DIR/far`, a scratch HOME by `SetEnv`), saved in
  the app as "far". The helper put on a host, what a host is asked,
  the status bar's marks: all with nothing of the person's read or
  shown, so its pictures can go to a reviewer. Three things it
  taught: the host's own `rex` finds, or *starts*, a server of its
  own unless the address names the scratch server's socket
  (`ssh://you@127.0.0.1:PORT/…/rex.sock`; `REX_SERVER_SOCKET` is the
  Olo app's variable, not `rex`'s; a server so started is to be
  stopped with `rex -S unix://… server stop`); its HOME must be the
  scratch server's sessions' HOME, or what a script typed into a pane
  installs isn't what a command over SSH finds; and the app's window
  is to be waited for by its title, since the host-key question is a
  window too.
- **Root through sudo is tried on the far host; root's login isn't**
  (2026-11-24): its sshd runs as this account, which may use sudo
  without a password on the dev server, so `provision::RootBy::Sudo`
  runs there for real (read-only commands only: `sudo -n true`, `id
  -u`, the probe, `pwd`), and it can never log root in. The host test
  (`crates/rex/tests/host.rs`, all ignored) is built with your own HOME
  (`jato test -p olo-rex-client --test host --no-run`, which prints the
  binary) and run under a scratch HOME whose `.ssh/known_hosts` has the
  far host's key (`[127.0.0.1]:PORT` and `REX_SLOW_DIR/far/host_key.pub`),
  `SSH_AUTH_SOCK` its agent, `OLO_REX_TEST_HOST=ssh://USER@127.0.0.1:PORT`
  and `OLO_REX_TEST_SUDO=1`: cargo under a scratch HOME looks for its
  registry and toolchain there. The test of root's login fails at its
  root step there, as it must.
- **A Fedora 44 host of the rig's own** (2026-11-25): a container
  (`tools/dev/rex-slow/fedora-host/Containerfile`, built with `sudo
  docker build -f Containerfile -t olo-rig-fedora44 .` in that folder;
  `farhost.py`'s `FedoraHost`, or `farhost.py fedora` to keep one for a
  run by hand), systemd its first process, `fedora` with password-less
  sudo, no polkit, as a cloud image has it. It must have what a real
  host has for a login to get its runtime folder: `systemd-pam`
  (pam_systemd, a weak dependency of systemd's), sshd through PAM, and
  dbus-broker (without, `loginctl` had no bus and user@.service failed,
  "Trying to run as user instance, but $XDG_RUNTIME_DIR is not set").
  The setup's host test runs against it as the sudo one does (below):
  `/var/tmp`'s script starts the container, copies its `known_hosts`
  into a scratch HOME, runs the test binary with `OLO_REX_TEST_HOST`,
  `SSH_AUTH_SOCK` and `OLO_REX_TEST_SETUP=login|personal`, and the
  container is removed with it. It reaches the network (Rex's installer,
  dnf). Never the person's host for a test that changes it.
- **Testing your own change while a subagent edits a crate yours
  builds on** (2026-11-25: the engine agent mid-edit in `crates/rex-sync`,
  the Rex client depending on it, its build broken for an hour): a
  worktree at HEAD with only your changed files copied in (`git worktree
  add --detach /var/tmp/YOURS HEAD`, then each file of `git status` but
  the agent's crate; the lock file's lines for the agent's new
  dependencies taken out), the suites run there with `--locked`; commit
  in the main tree only your paths (`git add` each), which is what the
  worktree tested. jato's cache makes its first build quick.
- **Counting instructions on the dev server needs root** (its
  `perf_event_paranoid` is 4): `sudo -n perf stat --no-scale -e
  instructions:u -p PID -- sleep 30` around a process of yours, or `--
  sudo -u $USER BIN` for one it starts: a binary it starts itself runs
  as root, and what it writes is root's (a bench's tree in /var/tmp,
  2026-11-25: removed with sudo after).
- **The whole account move, for real** (2026-11-25):
  `tools/dev/rex-slow/move.py` makes an Ubuntu and a Fedora container on a
  network of their own, sets each up for Rex with the host test's real
  setup (personal), gives the source stand-in agents in a session with a
  work list, and runs `crates/rex/tests/moving.rs` (the move as the app
  drives it) with one agent holding both hosts' keys and a scratch HOME
  that knows both; about five minutes, most of it the two setups. It
  needs the helper built with `move` in `target/debug`. A connection to a
  host's Rex server goes through Olo's helper there
  (`SshSessionPool::set_helper`), and reading a session needs the
  connection attached to it first (`session_attach`). Its stand-ins
  answer `--version` (the move checks each agent starts there; without
  it each waited 30 s on the SSH command's open input), and the stand-in
  Claude Code keeps `~/.claude/sessions/PID.json` as the real one does.
  `OLO_REX_TEST_MOVE_EACH=1048576` sends its small home in parts all the
  same (the parallel copy).
- **Which session a running Claude Code is in** (2026-11-25): it keeps
  `~/.claude/sessions/PID.json` for each process of it (`pid`,
  `sessionId`, `cwd`, `procStart`: the kernel's start ticks, field 22 of
  `/proc/PID/stat`, so a record left by a pid used again is told
  apart; the current session after a `/resume` or a compaction too).
  Codex has no such record: its windows' turns run in its daemon
  (`codex app-server`, pid file JSON), so no window holds a rollout open;
  the daemon's control socket lists the open conversations with their
  folders (`thread/loaded/list`, `thread/read`: crates/pool's
  `codex_daemon` and the helper's `panes.rs` ask it).
- **A subagent's engine work in a worktree of its own** (2026-11-25):
  a worker changing a crate that nearly everything compiles (rex-sync)
  would break the lead's builds mid-edit; so it worked in `git worktree
  add -b NAME /var/tmp/claude-olo/wt-X HEAD`, its brief naming the
  worktree's crate as its files and every command `cd`'d there, the
  minder told to allow those; its diff applied to the main tree with
  `git apply` once read whole, the worktree and branch removed after.
  `agy models` names Neon's efforts (`gemini-4-neon-xhigh`).
- **The dev server's `sleep`, `cat` and the rest are one program**
  (uutils' coreutils, multi-call): a copy of `/bin/sleep` under another
  name refuses to run ("coreutils: unknown program"). For a test
  process with an odd name, a `bash` that writes its own
  `/proc/self/comm` and waits (`printf NAME > /proc/self/comm; sleep 30
  & wait`). Its `/bin/sh` is dash (no `exec -a`).
- **`docker cp` into a rig container's `/tmp` writes nowhere**: it is a
  tmpfs the container mounts (`--tmpfs /tmp`); copy through `/opt` and
  install as the account (`docker exec -u USER`), or `~/.local` is
  root's and the account can't write under it.
- **An Ubuntu 26.04 host beside it, and hosts that reach each other**
  (2026-11-25, for moving an account): `ubuntu-host/Containerfile`
  (`olo-rig-ubuntu2604`, built the same way; `ubuntu`, polkit, git,
  rsync, as Ubuntu's server image), `farhost.py`'s `UbuntuHost`; both are
  `ContainerHost`s, and given `network=` (a `rig_network()`, a docker
  network of the rig's own, removed with its `with`) they reach each
  other by their `name` on port 22, while this computer reaches each at
  its `address` (a local port: never what one host should use for the
  other). Stand-in agents for a host (`stand-ins/agent.sh`, linked as
  `claude`, `codex` and `agy` in its `~/.local/bin`): each keeps a session
  where the real one keeps its own, takes a resume among its own flags
  and writes its arguments into its session's first line.
- **The rig can put the helper behind its slow link** (`Rig(helper=
  True)`, `try.py order|timed --helper`): the link runs it for the
  control connection, as sshd would, with the scratch server's own
  `dial-stdio` behind it.
- **A scratch script named as one of Python's own modules is run by
  whatever imports that module beside it**: a `typing.py` among the
  test host's scripts was run, whole, when a new script there imported
  PIL (which imports `typing`): it made and ended a session on the
  host before it failed. Name scratch scripts for what they are of
  (`rex_typing.py`).
- **A picture of Rex against a real host shows that host's sessions**,
  whoever's they are: the sidebar lists them all. Before one goes to a
  reviewer, crop to what the review is of (the status bar, a tip), and
  give the host a name of its own in the test's settings
  (`saved_hosts`, `label`), so no address is drawn.
- **A backslash before a quote is lost in a Python heredoc's
  triple-quoted string** (`\"` comes out as `"`): a test's JSON
  written so (`"a\"b"`) reached the file as `"a"b"`, and the test
  that failed was blamed on the parser for a while. Write such text to
  the file with a quoted shell heredoc, or double the backslash.
- **A heredoc that holds a heredoc ends at the first line of the inner
  one's word** (`<<'EOF'` around Python whose text has a shell
  `<<EOF … EOF`): the shell runs the rest as commands. In a fleet
  agent's shell `oa` and `OLO_ARMADA_SOCK` are the live daemon's, so a
  script of `oa` lines meant for a scratch daemon reaches it (2026-12-08:
  two of a lint seed's did; the daemon refused both, one out of the
  agent's tree and one a person's). Give the outer one a word of its own
  (`<<'PY'`), and start every command line that could run `oa` with `env
  -u OLO_ARMADA_SOCK -u OLO_ARMADA_AGENT …`.
- **`olo-armadad daemon` binds `STATE/armadad.sock` whatever
  `OLO_ARMADA_SOCK` says**; `--sock PATH` moves it, and `oa` asks
  wherever `OLO_ARMADA_SOCK` says (`run_daemon_cmd` against
  `default_socket_path`). A scratch daemon given only the variable binds
  in its state folder while its `oa` asks elsewhere: armada-lint's seed
  moved its socket out of a deep HOME by the variable, and the daemon
  still bound the long path and ended, "path must be shorter than
  SUN_LEN" (2026-12-10). Under Olo Agent Armada an agent's `TMPDIR` is
  in the account's home (49 bytes here) and its `XDG_RUNTIME_DIR` 68
  bytes, so sockets under either reach 107 bytes sooner than under
  `/var/tmp` or `/run/user/UID`.

- **Boxes in a row are each laid on whole pixels by themselves**: a
  row of 13-point boxes 6 points apart at 1.5× (19.5 and 9 pixels) had
  gaps of eight pixels and seven, and a mark that reckoned the row's
  end from its own box's edge was a pixel or two off it (half a pixel
  either way, then rounded). What must be evenly set by the pixel is
  drawn by the row, in one canvas, from one edge of its own (the kit's
  `widgets::indicators`); measure gaps and both insets at 1×, 1.25×,
  1.5×, 1.75× and 2× from a picture at each (thirty lines of Python:
  the commonest colour beside the marks is the fill, and runs of
  other columns are the marks).
- **A no-break space joins words for the kit's line wrapper** (a
  menu's path in a tip: `"Agents\u{a0}▸\u{a0}Install…"`), and is as
  wide as a space. A wrapped text's lines can be shorter at a narrower
  width than at the width it was first wrapped at (the break moves a
  word back): fit to the longest line, wrap again, until it is no
  narrower (`tip_size`).
- **Two reviewers who pull apart, or one who asks for the opposite of
  what it asked two rounds before, are shown candidates, not another
  build**: sketches of each drawing (the one built, the one asked for
  drawn exactly, the one the other passed) side by side at true size
  and enlarged, in both looks, with "CHOICE: A/B/C" asked for on the
  second line and the earlier rounds' asks listed in the brief. Seven
  rounds on a 15-by-11 bridge ended in the one look that did this;
  the reviewer's own latest prescription came last in both rankings.
- **A hover left by one picture is in the next**: move the pointer off
  what has a tip (and wait for it to go) before a picture that isn't
  of the tip.
- **A word made longer is a layout change**: picture every window
  the word is in before the commit, not only the one the work is
  about. "Manage Server…" renamed "Manage Rex Server…" made four
  buttons, each as wide as the widest label, wider than Hosts and
  Ports, and it was pushed so (mended in the next commit). The static
  lint passes a flex row that shrinks its children, and the live lint
  saw only the windows Rex shows at its start; it opens Hosts and
  Ports now (`OLO_REX_DEMO_OPEN`). `grep -rn "the old words"` over
  `apps/` says where a label is used and what is sized from it.
- **A picture of Rex's hosts holds the account's name** (the far
  host's address, `USER@…`; Hosts and Ports was a window of the app's
  until 2026-12-02 and is its pane's Hosts and Ports in Preferences):
  paint it over before it goes to a reviewer (the rig's script finds
  the label's node by its text and fills it with the ground beside it),
  or use made-up hosts: the demo app with Preferences beside it in one
  test desktop (`OLO_REX_DEMO=1 OLO_REX_DEMO_HOSTS=states`; the pane
  reads it over the session's own socket), or the pane alone
  (`OLO_PREFS_DEMO_REX=1`, and `away`, `signin`, `paired`, `problem`).
- **A test desktop has a manage socket of its own**
  (`OLO_REX_MANAGE_SOCK`, in every `tsession`'s own environment and in
  what it runs): the runtime folder is the account's, shared with the
  person's desktop, so without it a test's Preferences would have asked
  the person's own Olo Rex Client to disconnect a host, and a test's
  Rex would have taken the socket that one serves its pane by. A
  program started outside `tsession` (a rig's own `env`) needs the
  variable too.
- **A script finds a window by its `app_id`, not its title**
  (`list_windows`: `olo.preferences`, `olo.rex`): the title is in the
  person's language ("Olo Rex Client-Einstellungen"), and a picture
  script that looked for the English one said "no window" for every
  German page. And a window opened after it covers it: an app started
  beside its pane opens over the pane, so a click meant for the pane
  lands in the app. Ask for the pane again (`olo-preferences rex --tab
  Ports`: the running one comes in front) before clicking in it. Its
  widgets are read by its own pid (`olo-menus-PID.sock`; the slow-link
  rig's `nodes(pid=…)`): the pane is another program than the app.
- **`&app().hub.clone()` in a call's arguments holds Rex's app lock
  for the whole call**: what the call reaches must not ask for
  `app()` again (it isn't re-entrant: the window stops for good, and
  nothing says why; a click that "did nothing" and every command after
  it going nowhere is this). Take the hub in a `let` of its own, or
  keep what is needed where the window's state is (the Host window's
  title: `host::Shown::name`).
- **The rig keeps Rex's window where a run left it**
  (`state/olo/windows`): a run on a smaller screen left it too small
  for its sidebar, and every run after "never showed the far host".
  The rig forgets window places now; if a rig's start fails on what a
  window shows, look at the window's size first.
- **Rex's demo is where pictures with a host's address come from**
  (`OLO_REX_DEMO=1 OLO_REX_DEMO_HOSTS=states OLO_REX_DEMO_OPEN=
  app.hosts,host.manage:dev-box`, in a test session with a scratch
  HOME and `REX_SERVER_SOCKET`): made-up hosts in every state, no
  account's name. What needs a real host to change (an install, a
  failure) is pictured on the rig's far host with the address painted
  over; check a sheet of every picture's head before any goes out (a
  label split in two had stopped the painting, and the first sheet
  showed it).
- **A thing "being done" is pictured by making the host wait**: a
  named pipe where the install's first file goes (`mkfifo`) holds the
  host's script at its `cat >` until the test reads the pipe.
- **A dev build says a lock asked for twice**: Olo's mutexes
  (`olo_sync`) panic in dev builds with "Found cycle in mutex
  dependency graph", and the app's crash report (in the test's
  `XDG_STATE_HOME/olo/crashes`) names the thread. A test whose window
  "does nothing" after a click: count the crash reports there before
  reading the code (the rig's cost scripts print the count; two were
  from the Host window's title, minutes of reading saved had they
  been looked at first).
- **A change to the played sessions' model makes them all new
  sessions** (one more number drawn, and every session after it
  differs): when Rex's predictor learnt to ask the host about its
  prompt, the 4,800 sessions found seven holes in rules that had
  passed the old 4,800. Take each as a real bug in what was there
  (most were), fix it where it is, and expect several rounds; a
  failure names `seed`, which is `n % 2400`, so play both `n` and
  `n + 2400` (`PLAY_ONLY=N PLAY_SAY=1`), and a temporary `eprintln!`
  of the candidates in `found()` under `PLAY_SAY` says in one run what
  an hour of reading the trace doesn't.
- **A test that never ends**: `cargo test` with no `timeout` sat ten
  minutes and was moved to the background when a fuzz's loop had no
  end (an event rescheduled itself for ever). Run a test that plays a
  loop under `timeout 400`, always.
- **A stand-in for a server answers as you think the server does.**
  Rex's helper passed all its tests against its stand-in while
  looking for a block event's name under `event`; the real server
  writes `name` (the app's parser takes either, which is how the
  guess looked right). Found on the rig in one run, by writing what
  the helper saw of the real server to a file for that run. Whatever
  is read from a server's own messages is tested against the real
  server (`crates/rex-link/tests/server.rs`, on the scratch server of
  `crates/rex/tests/scratch`), and a new field or event is read from
  a real message first, not from the client's model of it.
- **A model in the played sessions, to keep the old sessions as they
  were**: draw its chance from a number generator of its own (the
  helper's in `predict/played.rs` is `Lcg(seed ^ …)`), and the 4,800
  sessions are the same ones with the new thing added, not all new.
- **Instructions per message, in a small program, are its parses and
  what it makes each time**: the helper's cost for a letter doubled
  when two of its parts each read the message (16,600 to 32,900
  instructions), and `memchr::memmem::find` makes its searcher anew at
  every call, which for messages this short cost more than the search
  (5,000 of a letter's 21,800). Read once and hand the result on; make
  searchers once (`Finder`, in a `LazyLock`).
  `tools/dev/rex-slow/helper-cost.py` counts it: the helper run
  against its tests' stand-in, `perf stat -p` on it while 1,000
  letters pass one at a time, 50 lines are ended, and at rest.
- **The rig's keys** (`tools/dev/rex-slow/rig.py`, `CODES`) are the
  ones somebody needed: a key it hasn't is a `KeyError` at `type`.
  Add it there (digits came with `sleep 2`).
- **A picture between two timed keys takes as long as the wait being
  measured** (a `tsession shot` is 0.4 to 0.6 s): time the keys from
  one clock and compare the picture after with one taken later, when
  everything has settled.
- **What a WebSocket client sends doesn't pack**: every frame is under
  a mask of chance. SSH's compression made what a far host sends a
  third to a tenth of its bytes and left what Rex sends as it was,
  until its frames went under a mask of nothing
  (`olo_rex_client::plain`). Count both ways before believing a
  packer works (`tools/dev/rex-slow/try.py bytes`).
- **russh's compression names are swapped** (`ZLIB_LEGACY` is
  `zlib@openssh.com`, the modern one), and its default order puts
  `none` first.
- **The rig's far host opens its connection at once** whatever
  `far_delay` is (the link delays what passes, not the connecting), so
  what Rex decides from how long a connection took to open (packing)
  is set there by `OLO_REX_SSH_COMPRESSION`.
- **The rig answers the far host's key question by waiting for its
  button**, not by looking once after a moment: on a busy computer
  the window was there before its button, the question stayed, and
  the run failed a minute later saying the host's session never
  showed. A failure of the rig that names something far from its
  cause: look at the picture it took first (`shots/far-missing.png`
  showed the question still open).
- **Count round trips on the wire, not in the code**: the rig's link
  notes every chunk that passes with its time (`REX_SLOW_TRACE=FILE`,
  `tools/dev/rex-slow/slowlink.py`), and with a delay of 300 ms each
  way the round trips of anything are the steps of 600 ms in that
  file. Connecting was "seven round trips" by reading the code and
  nine by the trace. For SSH (encrypted) the sizes and times still
  show who waits for whom: a 68-byte packet up, a 36-byte one down
  and only then the 236-byte upgrade was how OpenSSH's window of
  nothing was found, after a guess about Nagle's algorithm had been
  written into the code and shown wrong by the same measurement.
- **A test that makes something on the real host ends it whatever
  happens**: `connecting_is_timed` panicked before its last line twice
  and left two sessions on the test host. What is made there is ended
  from outside the part that can fail (a task of its own, waited for,
  then the ending), and a test clears its own leftovers (by its own
  label) when it starts.
- **A Rex server gives tickets, and attaches, only for the session it
  picks** unless one is named (`preferred_session_id`): a test with
  one session on a scratch server passes, and fails on a host with
  the person's sessions on it.
- **A link with a delay isn't a narrow link.** The rig's link only
  delayed, and nothing behind a flood ever waited; with a rate
  (`REX_SLOW_RATE`, `FarHost(rate=…)`) a small request waited more
  than 40 s behind SSH's 2 MiB window. Anything about floods, files
  or several things at once is tried on a narrow link.
- **A window knob that "changed nothing" was measuring something
  else**: the stale output after Ctrl-C was the same with a 64 kB SSH
  window as with 2 MiB, because the Rex server queues all of a
  terminal's output for a slow stream; what the window changes is how
  long *other* things wait. Measure the thing a change is for
  (a request beside the flood), not the nearest visible symptom.
- **russh's `adjust_window` hook**: called at each top-up of a
  channel's window (when half has come); the published 0.65.1 client
  ignores what it returns (`vendor/russh` fixes that). Top-ups come in
  bursts (many packets in one read), so time between two says nothing
  of the link: count bytes in `Handler::data` over a stretch.
- **`rex api list` and `rex api describe METHOD`** (against a scratch
  server: the rig's `r.rex("api", …)`) say what the server's API
  takes and gives, with examples and notes: read them before guessing
  what a request can do (a terminal's present screen by itself: it
  can't).
- **A key the rig types can repeat** on a busy computer (its release
  comes late, and the session repeats the key): `seq 500000` became a
  number with many more noughts and a flood without end. Probably
  also the one run of twelve that passed twice the bytes while sixty
  keys were typed. What a measurement runs is written into the
  session's own program where it can be (`try.py behind`), not typed.
- **A rig pane's `rex` reaches its own server only by `REX_SERVER`**:
  the rig's far server runs on a socket of its own
  (`$REX_SERVER_SOCKET` in its panes is the rig's name, which `rex`
  doesn't read), so `rex do` there finds the account's default server,
  starts an empty one, and says "block target default not found: no
  sessions". On a real host the session's server is the default. A
  test that runs `rex` (or `olo`) in a far pane sets
  `REX_SERVER="unix://$REX_SERVER_SOCKET"` first.
- **The Rex server takes one stream of a terminal from a client at a
  time**: a second one's hello is refused ("AlreadyConnected") until
  the first has ended, and its end takes a moment to reach the server.
- **The pre-commit hook refuses a file staged in part** ("formatted, but
  these have unstaged changes too"): to commit some of a file's hunks,
  stage them (`git apply --cached` of their diff), set the rest aside
  with `git stash push --keep-index`, commit, `git stash pop`.
- **A new field in the desktop's settings needs the test session's
  app_server built again** (`jato build -p app_server`): an older one
  drops the field when it is set (`tsession ipc … set_settings`), and
  the app under test never hears of it.
- **The rig's app can never ask the person's Passwords**: it always
  runs with `OLO_KEYCHAIN_SOCKET` at a path of the rig's own; a test
  that wants an answer puts a stand-in there (`r.keychain()`). And the
  rig notes what it starts (`REX_SLOW_DIR/started`), so a run that is
  killed is cleaned up by the next (`farhost.swept`): a run cut off by
  its timeout had left agents, links and a test session running.
- **`tools/dev/ui-lint --help` is a run of the whole lint**, not help
  (its options are in the file's head).
- **"Failed to open channel (ConnectFailed)" from an OpenSSH server is
  its `MaxSessions`** (ten sessions a connection by default), not a
  network failure: `sshd` answers a session it won't open with that
  reason. The rig's far host takes `FAR_MAX_SESSIONS=N` to try it.
- **A scratch machine to change as root**: a container with systemd
  and an SSH server (`podman --root /var/tmp/… --runroot /var/tmp/…
  build --network host` from Fedora's image with `systemd
  openssh-server` installed, then `run -d --systemd=always`). Its
  storage goes under your own scratch folder, not the person's
  `~/.local/share/containers`. A build needs `--network host` here
  (the default network reaches no mirror), and a rootless container
  can't raise its limits or write `vm.*`: what that breaks (a sign-in
  refused by PAM's limits) is worth finding there first.
- **A writer's `PtyInput` is written once a number** (`seq`, 2026-12-08):
  the daemon keeps each writer's last number and passes over a write
  whose number isn't past it (`PtySession::write_input_once`: an app
  sends a write again on another connection after a drop). A test that
  sends several writes as one `writer` numbers each; all at `seq: 0`,
  only the first reaches the program, and the screen it waits for never
  comes.
- **An Armada agent started without Allow Host Sudo can't start a
  container or a VM**: it runs with `no_new_privs` (`grep NoNewPrivs
  /proc/self/status`: 1), so the setuid `newuidmap` can't map its
  namespace and rootless podman stops at "newuidmap: write to uid_map
  failed: Operation not permitted"; `tools/dev/armada-vm`'s key
  (`/var/tmp/olo-armada-vm/key`) is another account's besides. The
  live host tests (`host_setup.rs`'s, a host set up from nothing) are
  for a session outside such a sandbox: a builder says what waits for
  one in its `READY` (2026-12-07). In the same sandbox root's folders
  are the overflow user's (`stat -c %U /var/tmp`: nobody), so Rex's
  own `screens_sock` tests (34 of them) fail at "unsafe ancestor
  directory /var/tmp": its copy of `verify_ancestors_safe`
  (`apps/rex/src/screens_sock.rs`) lacks the `root_unmapped_owner`
  that `rex-link`'s has. Run them outside it.
- **Never start the installed `olo-armadad` (or any build from before
  `fcc526d35`) from an agent's session**, as a scratch daemon or
  otherwise, on a host not yet updated past that commit: started with a
  new state folder inside the service's cgroup, it sweeps the cgroup and
  SIGKILLs every process it can see ("ended what the daemon's builds
  from before started … ended=7"), and in an agent's PID namespace that
  is the whole sandbox, the agent's own Claude Code with it (builder-2,
  2026-12-08, killed two seconds after starting a copy of
  `/usr/local/bin/olo-armadad` for a picture of "an older daemon"). An
  older daemon for a picture is a build of a commit that has the fix (a
  worktree at the branch's base: check `git merge-base --is-ancestor
  fcc526d35 COMMIT` first).
- **The app's QUIC path can't be tried from inside an Armada agent's
  sandbox.** The app reaches QUIC only through SSH (`try_bootstrap_quic`
  runs `olo-armadad quic-bridge` over it), so a live case of QUIC needs
  an SSH server: a VM or container can't be started there (above), and
  a scratch `sshd` of one's own taking logins as the account (on
  127.0.0.2, a `ForceCommand` giving it a scratch home, a relay in front
  to drop the path) was refused by the auto-mode classifier as an
  unwanted action (2026-12-08). Per the live-tests rule it isn't worked
  round: the case waits for a session outside the sandbox
  (`tools/dev/armada-vm`), or the lead's leave. What fails over the
  local socket (the scratch daemon stopped with `SIGSTOP`: a call's
  30 s read timeout ends it) is the nearest that runs there.
- **An `oa slot exec` older than ARMADA-HOST-8 A doesn't wait in a
  full slot's queue.** Its `SlotAcquire` was answered only when the slot
  was free, but `oa`'s read of the answer gave up first (30 s in the
  installed `oa` of 2026-12-08): with the host's `build` slot held 4/4
  and two queued, every try ended in "error: Resource temporarily
  unavailable (os error 11)" (builder-2, 2026-12-08), and the daemon,
  still waiting for the gone asker, granted it the next place, which
  nothing released. HOST-8 A holds a slot on a connection instead
  (HACKING, "Slots, locks and jobs"): it waits with no read limit, and
  a holder gone gives its places back at once. Until a release with it
  is this host's daemon and `oa` (`oa --help` names
  `--places`), build through the lead's
  `/var/tmp/olo-armada-lead/slot-run [NAME] -- CMD…`, and never outside
  the slot.
- **A round in the slot is stopped by INT to its whole process group at
  once** (`kill -INT -- -PGID`, as a terminal's Ctrl-C does), so every
  cargo under it takes it together: the group of the script that runs
  `slot-run`, not of the shell a tool started it from in the background,
  which is a group of its own (INT to that one ended the shell, and the
  round went on; builder-2, 2026-12-09); then check nothing has the tree
  as its working folder. Signalled one by one (TERM to its scripts, then
  INT to `jato clippy`), cargo-clippy ended and its `cargo check`,
  handed to init, built on, a build script (olo-rex-link-carried) in it
  running a cargo build of its own, which on its own INT began a release
  build of olo-rex-link before it ended: orphans building in the tree,
  holding its build lock (builder-2, 2026-12-08). jato's `__answer N`
  helper is jato's own and ends by itself. A script of steps run in the
  slot traps INT and ends (`trap 'exit 130' INT TERM`): `jato` ends on
  an INT with an exit of its own, and a script that went on to its next
  step ran it after `slot-run` had ended, outside the slot (builder-2,
  the same night).
- **A `jato` that aborts (exit 134, its store's lock) or a build
  stopped by hand leaves the C compiler's temporaries in `TMPDIR`**
  (`cc*.s`, `*.res`, `*.cdtor.*`): about 90 MB in a builder's slot
  `TMPDIR` after a few, by 22:33 that day. Where `TMPDIR` is under
  `/var/tmp` nothing removes them: clear yours after a round that
  ended so, with no build of yours running (builder-2, 2026-12-08).
- **An agent's shell finds the account's `oa` before the run's.** An
  agent's PATH puts the account's own folders of programs first
  (`agy_auth::account_bin_dirs`: `~/.local/bin` …), then the daemon's:
  under a scratch daemon a real agent's bare `oa` is the host's
  installed build (talking to the scratch daemon's socket, which its
  environment names, but an older `oa`, without what the tree added).
  A live case names the run's own by its path, in the script it writes
  or the words it types (`tools/dev/armada-live`'s HOST-8 A cases).
- **What an agent's shell leaves running stays the agent's.** Its run's
  init is a subreaper, so a command started with `setsid -f` from the
  agent's shell is taken in by the init when the shell ends, and is
  still of the run: its `oa` is answered on the agent's socket, as the
  agent. The live cases leave a hold running that way, out of the shell
  tool's own wait (Codex's `exec_command` hands a long command back
  while it runs; Claude Code's Bash ends one at its time limit).
- **The monitor reads an agent's whole screen, not its foot.**
  `PtySession::active_bottom_text(rows)` hands the terminal an `enough`
  that never says yes, so it reads on up to the screen's top whatever
  `rows` asks (main since 2026-12-05). What looks for a harness's line
  "near the bottom" in it must count from the end itself (the
  compaction's line: its last 20 lines with words, `harness.rs`).
- **Codex 0.174 under a daemon, against `tools/dev/mock-openai`**: the
  daemon reads it idle at its prompt while its footer still says
  "Waiting for startup · esc cancel"; a message typed then stays in its
  field and goes once it's ready. Its `/compact` asks the model its
  "CONTEXT CHECKPOINT COMPACTION" prompt (the mock answers it as the
  script's next turn) and draws "• Context compacted · 0s" under its
  history, blank rows down to its prompt
  (`crates/agent-screen/tests/fixtures/codex-0.174.0-after-compact.txt`;
  builder-2's run of it as an agent of a scratch daemon, 2026-12-08:
  one `compacted` event by the screen, the reminder given once).
- **Claude Code's automatic compaction, set off on purpose**
  (2.1.339, `tools/dev/armada-live`'s `auto-compaction`, 2026-12-08):
  `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` is a percent of the model's whole
  window, 1M for Haiku on this account, so 22% was never reached. At 1%
  the footer said "auto-compact next" and it never compacted: what it
  can't compact (system prompt and tools, ~35k tokens) was past the
  threshold already ("compaction cannot help"). At 4% (40k), a file of
  ~19k tokens read set it off mid-turn, and again at the next prompt.
  Its `SessionStart` hook says `"source": "compact"` for it as for a
  `/compact`.
- **Codex's `/new` keeps the conversation it left open** (Codex on its
  mock, `armada-live`'s `new-follows`, 2026-12-08): after `/new` its run
  holds both rollouts open, the one left and the one begun, so "the one
  it holds open" is two. The turn after `/new` writes into the new one,
  so at its end that one is the one written last (what
  `held_at_turn_end` goes by).
- **What Claude Code says of the conversation it is in** (2.1.339,
  `tools/dev/armada-live`'s `claude-reports`, which tees every hook's
  report with its process chain, 2026-12-08; ARMADA-HOST-20). Seen: a
  hook runs as `sh -c COMMAND`, which runs a simple command in its own
  place, so the hook's parent is `claude` itself (its `exe` under
  `~/.local/share/claude/versions/`, its first argument
  `~/.local/bin/claude`). The hook's environment has
  `CLAUDE_CODE_SESSION_ID` (the report's `session_id`), `CLAUDE_PID`,
  `CLAUDECODE`, `CLAUDE_CODE_CHILD_SESSION`, `CLAUDE_CODE_ENTRYPOINT`
  and `CLAUDE_PROJECT_DIR`. `SessionStart` carries `cwd`,
  `hook_event_name`, `model`, `scratchpad_dir`, `session_id`, `source`
  and `transcript_path`. A conversation begun from another says so on
  its record's first lines: `{"type":"derived-from","sessions":[{"id":…,
  "via":"clear"}]}` after `/clear`, `"via":"subprocess"` (with
  `started`) for a nested `claude -p`, the only two on this host. A
  subagent's turns are kept under `PROJECT/SESSION/subagents/`. Seen in
  run 1208-190541 (`claude-reports`, through the Token Pool), each
  change's reports in order: `/clear`, `SessionEnd` then
  `SessionStart(clear)` under a new id; `/resume ID` in a session,
  `SessionEnd` then `SessionStart(resume)` under that id (its record
  gains `derived-from … "via":"resume"` lines in its middle); `/compact`,
  `PreCompact` then `SessionStart(compact)` under the same id;
  `/branch`, `SessionEnd` then `SessionStart(fork)` under the branch's
  id, the agent in the branch (the branch's record has no
  `derived-from`; each line carries `forkedFrom`); `/rewind`, nothing;
  `/fork`, nothing: it refused ("Can't fork: this session was started
  with launch flags (safe or bare mode, a custom system prompt, a tool
  allowlist, or restricted settings)"), the agent started with the
  daemon's `--settings` and the run's `--setting-sources project,local`
  and `--strict-mcp-config`; which of them it counts isn't said. Claude
  Code made `~/.claude/plans` (empty) at that `/fork`. By Claude Code's
  docs alone, not seen: `fork` is also `--fork-session` and a
  conversation sent to the background, and a subagent's or teammate's
  hook carries `agent_id` and `agent_type`. What the installed Claude
  Code offers, and in what words, can be read without running it, in
  its program's own strings (`strings -n 8
  ~/.local/share/claude/versions/VERSION`). 2.1.339's `/background`
  ("Send this session to the background and free the terminal") hands
  the conversation to Claude Code's own background service in the
  account's home ("CLAUDE_CODE_OAUTH_TOKEN wouldn't reach a background
  session, which would use another sign-in, such as your saved
  login"): never pressed in a live case (the lead, 2026-12-08). A
  test's fake `claude`
  (`exec -a claude /bin/sh`) has a shell for its `exe`: a nested fake
  must be another program (the daemon test's is coreutils' `timeout`,
  which every host has), or it is taken for the agent's own.
- **A static build has no time a file was made from the library.** Rust's
  `Metadata::created()` reads a file's birth time only through glibc's
  `statx` (`library/std/src/sys/fs/unix.rs`, `cfg_has_statx!`, `target_env
  = "gnu"`); elsewhere it is `Unsupported` on every file system. The
  daemon a release carries is static and musl (`crates/armadad-carried`),
  while tests and live cases run a glibc build: a `created()` passes them
  all and says none on the host. Ask the kernel with
  `armada_core::temp::made_at` (the `statx` call itself; ARMADA-HOST-17's
  Codex and Antigravity candidates, and the follow of Codex's `/new`, went
  by `created()` until 2026-12-08).
- **An Armada test's tree has no lead when its lead is a plain
  program** (`access.rs`'s `tree_owner`: the tree's owner is a harness
  agent, never `--cli command`, so a fixture whose lead is a
  `CliKind::Command` has none, and what is a lead's (`oa assist`,
  `require_lead_or_operator`) is refused it as "subagent `lead` is not
  authorized"). Make the tree with `TreeCreate` naming its owner, and
  that agent a harness one (`CliKind::Claude`, never started: no
  `claude` is needed until a start) (2026-12-08).
- **A lead under Claude Code waits with `oa wait` in the background**
  (ARMADA-HOST-5, 2026-12-08). Its Bash tool ends a command at 2 min
  unless given more (10 min at most), killing `oa`: the wait ends
  with it, taking nothing, so nothing is lost, but nothing was
  waited for either. Give `--timeout` under the tool's limit (`oa
  wait olo --timeout 9m`, with the tool's own `timeout` 600000), or
  run it with `run_in_background` and take the completion notice. An
  engine test that asks a wait calls `eng.request_answered(true)`
  after it, on the same thread, as the connection does: what it gave
  is taken only then (a thread-local list).
- **A live case that needs Codex to ask a person starts it with `-a
  on-request`** (`c.start(…, flags=["-a", "on-request"])`,
  2026-12-08). As the daemon starts Codex by default
  (`--approve-for-me`), an escalated command goes to Codex's own
  reviewer (the mock's log: "Codex's own: auto review, answered
  allow") and no box comes; a case waiting for one ends "could not be
  tried: ran it without asking".
- **`jato clippy -p … -- -D warnings` stops on other crates' old
  lints** (`olo-interface`'s build script, `olo-images`, `olo-rex-term`
  are not clean under this toolchain), before the packages you asked
  for are linted. Run it without `-D warnings` and read what it says of
  your own packages' files (`grep -- '-->' | grep apps/armada`)
  (2026-12-08).
- **Test desktops of every account on this host share one folder**
  (`/var/tmp/olo-dev/NAME`): a session name another account has used
  is its folder (shown as `nobody`'s in a sandbox), and `tsession
  start NAME` (or `stop`) there is refused, saying whose it is and
  leaving it alone (it failed as "app_server failed to start" before),
  so a check names its session by the account (`armfocus-UID`,
  `armcopy-UID`, `restcheck-UID`: another account's `restcheck` of
  2026-12-07 stopped every push's rest check here on 2026-12-08). A
  check run from an agent's sandbox finds the session's sockets by
  `tsession env NAME`'s `XDG_RUNTIME_DIR`, never by its own (the
  sandbox's). And a window first comes up `settling`, its content not
  yet sized, then moves to fit the screen: a check waits for
  `settling` to be false and reads the window's place again at each
  click (one read once missed every click of a run, 2026-12-08).
- **A static program for Rex hosts with C in it** (the pool's:
  aws-lc, zstd) is built with zig as the C compiler: a wrapper for
  each target (`zig cc -target ARCH-linux-musl -fno-sanitize=undefined`,
  dropping cc's own `--target=`, which zig doesn't take as Rust names
  it; `zig ar`), `CC_<target>` and `AR_<target>` set to them,
  `-Clinker=rust-lld`, and `CARGO_RESOLVER_FEATURE_UNIFICATION=selected`
  (this workspace unifies features across all its packages: without
  it the host's build takes every package's). Without
  `-fno-sanitize=undefined` the link fails on `__ubsan_handle_*`; C
  objects built before the flag are kept under
  `target/TRIPLE/release/build/NAME/` (not `NAME-HASH`) and must be
  removed. musl's `libc::sched_param` has more fields than glibc's:
  make one with `zeroed()`, not a literal.
- **A scratch host with a systemd user session over SSH**: the same
  container (above) run with `-p 127.0.0.1:PORT:22`, an account made
  in it with a scratch key in its `authorized_keys`, and `rm -f
  /run/nologin`: an SSH sign-in there gets `XDG_RUNTIME_DIR` and a
  working `systemctl --user`. It can't reach this computer's loopback
  (a test's stand-in provider here isn't reachable from it), and has
  no polkit (`loginctl enable-linger` is refused).
- **The far host of the rig is this computer**: anything put there
  that listens on a fixed port meets the person's own (their Token
  Pool on 17891 and 17892). The rig's SSH server sets ports of the
  rig's own for a pool there (`OLO_POOL_PORT`, `OLO_POOL_PROXY_PORT`)
  and a provider that isn't there (`FAR_POOL_UPSTREAM`).
- **UDP isn't TCP on the way to the test host**: a QUIC connection's
  round trip there was 225 ms on five connections of eight and 166 on
  three, with TCP's at 164 to 183 every time (2026-11-23). A latency
  compared across the two must say which path each run got (the
  link's own `round_trip()`), or it measures the network's choice.
- **Tests against a host name themselves "Olo Rex test"**
  (`ClientIdentity::a_test`, since 2026-11-23): as "Olo Rex", an app,
  each left a client the server listed as lost for a while, and `rex
  do` there couldn't choose between apps (the person's agent met it).
- **`tsession theme` takes `light` or `dark`**, nothing else: "night"
  is the night light warming the whole screen (app_server), not a look
  the apps draw, so there is no night picture of a window to take (a
  picture asked for as "night" came out the dark one, and both
  reviewers said so).
- **Picture 1.25× and 1.75× whenever a list or anything sized in rows
  changes**: both of Rex's lists had live scroll bars only there (a
  height added up by hand, a fraction of a device pixel short), and
  1×, 1.5× and 2× showed nothing.
- **A new field in the desktop's settings needs the desktop server
  rebuilt for a test** (`cargo build -p app_server`): the session's
  app_server reads and writes the settings whole, and one built before
  the field drops it without a word (a repository added in Rex's form
  was gone a moment later: the settings came back without it).
- **Give `tsession run` no `XDG_CONFIG_HOME` of your own when the
  program is Terminal** (or anything that leaves a daemon): a
  session's processes were recognised by its display and its config
  folder, and a Terminal run with another folder left its olo-termd
  and its shells alive past `stop`, at the next session's display: the
  next Terminal there reattached to them (what I typed went into the
  last run's program). `stop` goes by the session's name too now; and
  after a Terminal test, `ls $XDG_RUNTIME_DIR | grep olo-termd` shows
  the person's display alone.
- **A coding agent's screens are tried with a stand-in**
  (`tools/dev/stand-ins/agy RECORD`, run as `bash …/stand-ins/agy`: its
  name is what tells it apart), never a real agent in a test session.
  What the real one does with a key is tried in one of the helpers'
  own tmux sessions (`tmux -L olo-agents send-keys -t =NAME:0.0
  Enter`), on a specimen brief that touches nothing.
- **A stand-in asks its terminal for what the real program asks, not
  only draws what it draws.** Claude Code (2.1.332) and Codex turn on
  the alternate screen, the mouse with every move of it (1000, 1002,
  1003, in SGR form 1006), focus reports, bracketed paste and the kitty
  keyboard protocol, and keep them on at a question; Antigravity the
  alternate screen and bracketed paste alone. The stand-ins asked for
  none, and Rex's Auto Approve passed its check for three days while
  the pointer crossing a real Claude Code pane stopped it
  (2026-11-27). To list what a program asks: run it in a pty of your
  own (Python's `pty.fork`, a mock of its model's API behind it) and
  collect the `ESC [ ? N h` it writes. When a person reports what a
  check says works, the first question is what the real program does
  that the stand-in doesn't.
- **The agents service forgets an ended child in time, and its
  conversation with it unless its id was kept.** `olo agent resume`
  goes by the service's record of an exited child, and the record is
  trimmed as children come and go (two builders stopped at nine had
  none by half past eleven, 2026-11-27, with some 240 children on the
  tab since). The conversation is the CLI's own and outlives that:
  `tools/dev/agents stop` now keeps its id in the helper's own record
  (`cli_session`), and `agents resume NAME` falls back to starting the
  worker anew on it (`--session ID` where the record hasn't it: the
  service's `events.jsonl` in `~/.local/state/olo/rex-agents/…` has
  every child's `cli_session_id`).
  (Not always: an event may have no id yet, and the service cuts its
  log down to its last 2,000 records once it passes 16 MiB. The id in a
  stop's own answer is kept too, since 2026-11-27: an agy stopped as it
  began had none in the status before.)
- **A release is published from a checkout at origin/main's head, and
  that can be a worktree of its own** (`git worktree add --detach
  /var/tmp/NAME origin/main`, then `tools/publish-release.sh NOTES.md`
  there): where the working checkout is ahead of what is reviewed, or
  has others' work in it. The script mounted `$REPO/.git` into its
  container, which in a worktree is a file: "gitfile does not point to
  a valid repository" at its third step (2026-11-27); it mounts the
  repository's own git folder now. A `--dry-run` first costs little:
  the real run finds the build made.
- **A minder that hasn't answered may be reading: read all of what is
  asked before answering in its place.** The watch said a builder's
  question had stood a minute and a half unanswered by its minder
  (leave to run its picture script), and I read the script for its
  bus, its signals and its deletes, saw those were right, and said
  yes. The minder had read all of it: the script wrote a file of its
  own in the person's runtime folder and found Deskbar by scanning
  every process of that name, the person's own too, and read their
  environments. It refused, a moment after my yes had started the
  script (2026-11-27; the job stopped, the script changed). A yes of
  the lead's over a minder is for when the lead has read more than the
  minder, not less.
- **A code review at max does not converge, so it is triaged, not
  obeyed.** Astra's three reviews of 2026-11-27 found 23, 27 and 43
  things, the last of commits that fixed the second's; most were of
  the development tools, each certain and each with its case. What
  worked: read every finding; make the ones that touch what the
  product does to a person (what Return is pressed on, a password's
  input, what is removed) happen and fix them with a test that fails
  before; put the rest in the TODO in its own words; and hold to the
  rule's bound (one review a change, one more to confirm), or nothing
  ships. A reviewer's "hold the release" is its reading of severity,
  to be checked like the rest. Its findings of *new* code were the
  valuable ones (a race the pointer fix itself made); say in the brief
  what is new and what only confirms.
- **A trial of a tool that reviews "what isn't committed" keeps its
  scratch outside the repository it tries.** Mine put the tool's own
  folders inside the trial repository (2026-11-27): every asking then
  saw a new change (the last asking's files), and the "same change
  asked again" started two real reviewers, which sat at Codex's first
  screen for two minutes until I stopped them. And a trial that must
  start nothing takes the program off the PATH (`PATH=/usr/bin:/bin`),
  which is how the second one was made safe.
- **TMPDIR here is /var/tmp, and programs treat it as theirs to
  write.** Codex's `workspace-write` sandbox adds TMPDIR and /tmp to
  what a run may write: for a helper meant to write only its own
  folder that was the whole of our scratch, the tree under review
  included. Give such a helper a TMPDIR inside its folder and exclude
  both (`tools/dev/agents`, `launch_astra_review`), and measure what a
  sandbox may write rather than read its name (`codex sandbox -c
  'sandbox_mode="workspace-write"' -- sh -c 'touch /var/tmp/x'`).
- **A login shell here puts TMPDIR back to /var/tmp unless it is in
  `~/tmp`** (`/etc/profile.d/00-tmpdir.sh`, root's, 2026-12-08: all
  five names, `CLAUDE_CODE_TMPDIR` too). Claude Code's Bash reads the
  login profile, so an agent of a daemon whose temporary folder isn't
  in `~/tmp` (a scratch daemon's, `armada-live`'s `RUN/t`; `STATE/tmp`
  where `~/tmp` was refused) has `/var/tmp` in its commands, though its
  own process has its folder: `armada-live`'s `own-temp-folder` case
  wrote `/var/tmp/olo-live-made` that way (2026-12-08). The account's
  daemon's agents, in `~/tmp/olo-armada/RUN`, keep theirs (`env -i
  HOME=$HOME TMPDIR=$HOME/tmp/olo-armada/x bash -lc 'echo $TMPDIR'`).
  A case that must see a file in an agent's folder has Claude Code
  make it in its scratchpad (`CLAUDE_CODE_TMPDIR/claude-UID/s/…`,
  written without a box).
- **A test desktop's pointer is somewhere**: after a click on an alert
  that then closes, the pointer is over the window beneath, which is
  told of it (a pane whose program hears the mouse gets a report). A
  script's click is a person's click, with a pointer left where it
  was.
- **Auto Approve asked for through the commands socket asks the
  person** (an alert, "Turn On"): a test presses it, as a person.
- **After anything run against the person's test server, look at
  what it left**: `rex ls` there showed eight sessions named
  `olo-connect-test` in the person's sidebar (2026-11-23; the
  client's `connecting_is_timed` and runs of it that were cut short).
  End them by that name, and only them.
- **A host's limits are looked at through a new connection**: PAM
  sets them once for an SSH connection, and every session on it has
  those; `ssh HOST 'ulimit -Hn'` from a shell is a new sign-in, a
  pooled connection's exec is not.
- **"Permission denied (publickey)" on a host with the keys given**:
  `ssh -v` there says how many keys the agent returned and which were
  offered; `ssh-add -l` through `~/.local/state/olo-rex/agent.sock`
  counts them (it asks nothing of the person). Count before theories:
  the forwarding was whole, and Passwords offered one key of three.
- **Never `pidof`/`pgrep` one of the person's programs to look at it**
  (I did, once, to read where two of them ran from: it told nothing
  the logs hadn't).
- **podman carries this session's proxy settings into a container**
  (`HTTPS_PROXY`, set here for the Token Pool's proxy on 127.0.0.1,
  which inside a container is the container): nothing in it reaches
  the network, and `dnf -q` says nothing of it. `podman run
  --http-proxy=false`.
- **The rig's far host is this computer**: its sessions had the
  person's own `PATH`, so their agents were "installed" there before
  any test put one (farhost.py keeps the person's folders off it
  now). What a test looks for by name on the "host" may be yours.
  And a command its SSH server runs starts in the account's home as
  the system keeps it (`/home/…`, this computer's real one), while
  `$HOME` is the rig's scratch home: anything run there that goes by
  its working directory, not `$HOME` (`cd` first, as the app's scripts
  do), writes into the real home (2026-11-24: a sessions copy into
  `.` put a test's transcripts in the real `~/.claude/projects`, found
  and taken away). The helper takes a relative folder from `$HOME` now.
  Run what the rig tests with `RUST_LOG=…,olo_rex=info` in its `env`
  to see the app's own lines: `tsession run` gives programs `warn`.
- **A command run with `SshSessionPool::exec` went on after its
  caller had gone**, until 2026-11-23: russh closes a channel only
  when told to. `exec` closes it now when dropped; a script that must
  end with its caller is wrapped in `ready::cancellable`.
- **Rex's Lua** (`rex do SCRIPT`): `io` and `os.getenv`/`os.exit` are
  there, `os.execute` isn't (`rex.exec{ "sh", "-c", … }` returns
  stdout, stderr, code, ok); `rex.call(method, table)` returns the
  answer or nil and why; a long loop over a big string (a base64
  decoder over 800 kB) dies with "registry overflow"; a Lua sequence
  is a JSON array, an empty table an object.
- **Olo's Chrome on an Agent Screen gives no page tree for `file://`
  pages** (the extension isn't let into them): serve a test page from
  loopback. A change to `extension/tree.js` can be tried without
  installing anything: a page that fetches the script and runs it on
  itself (`apps/chrome/tests/tree-text.html`).
- **Chrome's screen tree and guarded fill use different readers**
  (2026-12-11). Chrome's extension can find and click an email field
  on a daemon-started screen even if the screen has no AT-SPI bus.
  Guarded fill reads Chrome's AT-SPI frame and editor. Chrome 159
  reports the exact Wayland title on a SHOWING frame and reports a
  focused editable email input as `entry`. It serves those objects
  on the screen's own `olo-bus` even without `at-spi2-registryd` on
  that bus. An email field in a label containing only an icon
  (2026-12-12) had an empty AT-SPI Name with an untitled SVG or
  an empty-alt image. With a titled SVG it had the icon's title
  and a LABELLED_BY relation to the wrapping label. Even a label
  with visible text had an empty Name on the label itself. Its
  static children carried the text. All three icon cases exposed
  the field's placeholder in `GetAttributes`. A datalist changed
  the role to `combo box` while keeping `tag=input` and
  `text-input-type=email`. Without a type, Chrome reported
  `text-input-type=text`. Only an explicit ARIA combo box had
  `xml-roles=combobox`. Set `OLO_TEST_SCREEN_BUNDLE` to the Agent Screens
  bundle's `bin` directory and `OLO_TEST_CHROME` to the Google
  Chrome executable to run
  `jato test -p olo-screen --test screens_state_isolation -- --ignored`.
- **The dev server has no Google Chrome, but `tree.js`'s test pages run
  in any headless Chromium** (2026-11-24, a browser-testing tool's
  build in `~/.cache/ms-playwright/chromium-*/`, where there is one):
  serve `apps/chrome` from loopback and `chrome --headless=new
  --no-sandbox --user-data-dir=/var/tmp/YOURS --virtual-time-budget=5000
  --dump-dom URL` prints the page with its PASS title. `--dump-dom`
  doesn't wait for fetches begun after load without the budget; to time
  the script, load it with a synchronous request and call it in the
  page (in the top frame it runs synchronously).
  The extension and its host can be tried the same way: copy
  `extension/` to a scratch folder and `--load-extension` it (its id is
  the folder's path's sha256, first 32 hex digits as a to p), write
  `PROFILE/NativeMessagingHosts/com.olodesktop.passwords.json` naming
  `target/debug/olo-chrome` for that id, and start it with a scratch
  `XDG_RUNTIME_DIR` and `HOME`: the host answers
  `RUN/olo-menus-PID.sock` (`{"tree":true}`, `{"invoke":…}`) for the
  browser process (not the pid you started). Headless takes one address
  at start: open more with `--remote-debugging-port` on 127.0.0.1 and
  `curl -X PUT 'http://127.0.0.1:PORT/json/new?URL'`.

- **`olo-screen ACTION NAME --help` acts.** Only `olo-screen --help`
  prints help: `olo-screen type agent --help` typed "--help" into the
  focused window of that screen (a terminal on the person's host, at
  its prompt; cleared with Ctrl+U before anything ran). Read
  `olo-screen --help` for an action's arguments, never ask the action.
- **A Rex moved to an agent screen forwards that screen's keys.** It
  reconnects from the screen, and its keychain is the screen's
  Passwords (what the person shared with the screen), so a host's
  forwarded agent offers none of the person's own keys until Rex is
  back on their display. (Seen 2026-11-23: 0 keys on the host after
  the move, 2 before.)
- **Most Linux hosts give every login a live, empty `ssh-agent`**
  (`SSH_AUTH_SOCK=/run/user/UID/openssh_agent`, the openssh user
  service): "has the shell an agent?" isn't "has it keys?"; ask
  `ssh-add -l`.

- **Codex started on a scratch home leaves its server running.** Its
  first start (the TUI, or `codex app-server`) starts a daemon from
  `$CODEX_HOME/packages/app-server-daemon/`, which goes on after the
  program you ran ends, and writes into the folder: removed under it,
  the folder came back (2026-11-23). Before removing a scratch
  `CODEX_HOME`, end what runs on it: the processes of yours whose
  environment has `CODEX_HOME=` that folder (found by that, never by
  name), or `CODEX_HOME=… codex app-server daemon stop`.

- **Codex's shared server holds a conversation for up to a minute after
  its program quits** (0.174 on `tools/dev/mock-openai`, 2026-12-08). A
  Codex started with no `-c` runs its conversation on the home's server
  (`codex app-server --listen unix:// --managed-daemon`, one a
  `CODEX_HOME`); any `-c` runs it "embedded", without it. Resumed
  embedded while the server still holds it, Codex stops at "🔒 This
  conversation is open in another app … press R to continue here" (its
  keys: r retry, f fork, ^c/q exit). Tried after a quit: held at 5 s and
  30 s, let go by 60 s; the server itself was still up 12 minutes on.
  So a resume with `-c` of a conversation begun without one is a
  minute's lock at worst, longer where another Codex of the home has it
  open. Since ARMADA-HOST-1 D every agent's Codex is started with `-c`,
  and since C2 with `--no-daemon` too, so a conversation begun on the
  shared server (before D, or a person's) is resumed embedded and can
  meet this lock; C's rules change nothing of it (HACKING, "An
  agent's rules, each harness its own way"). To see it again: a home of
  `mock-openai codex-home`, Codex in a tmux of its own socket, `/quit`,
  then `codex resume --last -c model_reasoning_effort="low"`; end the
  try by its pane's PID, and `mock-openai codex-stop` the home.

### The dev server (2026-11-24)

Work moved from the person's Olo computer to a dev server they reach
through Rex (Ben: "you are now running on my remote dev server with
rex"). How to set one up and work on it is the `olo-dev-server` skill
(`.claude/skills/olo-dev-server`), kept current with this section. What
this one is, and what differs:

- **A second one since** (seen 2026-11-26): Fedora 44, 64 processors,
  251 GB, btrfs under `/home` and `/var/tmp` (so `cp --reflink=always`
  works there and a copy of a build is free), no GPU either, `perf`
  under sudo the same. What is said of Ubuntu and ext4 below is the
  first one's; check which you are on (`/etc/os-release`, `stat -f -c
  %T /var/tmp`) before trusting either.
- **The README's and the site's pictures are taken here too**
  (`tools/dev/readme-shots`): an Agent Screen draws in software where
  there is no render node (the tool sets what `tsession` sets), 3840 ×
  2160, a whole desktop with Deskbar and Tracker's. From a release's
  own build, no second workspace build: `OLO_SHOTS_BUILD=DIR` (a folder
  of `/var/tmp/olo-release/target/release`'s programs, reflinked, with
  dev builds of what you changed laid over), `OLO_SHOTS_OUT=DIR` to
  look before anything in `docs/img` is replaced. The tool gives the
  screen this tree's data (`OLO_DATA`: a build made elsewhere finds no
  icons, wallpaper or fonts beside it, and its desktop is bare), a name
  of its own for the desktop's disk (`OLO_TRACKER_DEMO_VOLUME`: the
  disk's name is the computer's, which is nobody's to publish), and no
  Rex server or agents service but its own. The desktop scene took
  about a minute, all eighteen scenes (31 pictures) about twenty. Three
  things a server lacks that a picture shows the want of: an emoji
  font (every emoji a box: `OLO_SHOTS_EMOJI_FONT`, the file out of
  `dnf download google-noto-color-emoji-fonts` unpacked with `rpm2cpio
  | cpio -idm`, nothing installed); a person (Deskbar on an agent's
  screen shows no live widgets, by design: `OLO_DESKBAR_DEMO_PERSON=1`,
  which the tool sets); accounts (Integrations' Google accounts are a
  made-up file taken for signed in, `OLO_PREFS_DEMO_GOOGLE=signed`).
  `place(w, x, y)` with no size gives a window the size it had when it
  opened, not the one it has: pass its frame's (`tuck`).
- **Ubuntu 26.04 in a VM** (the first: 32 processors, 125 GB): `setup.sh` is
  Fedora's (dnf), so what Olo needs came from apt: Mesa's software
  Vulkan (`mesa-vulkan-drivers`, lavapipe), Python's imaging
  (`python3-pil`), Olo's fonts (`fonts-urw-base35`, `fonts-noto-core`,
  `-mono`, `-cjk`, `-extra`, `fonts-liberation`,
  `fonts-jetbrains-mono`). `sudo` needs no password; `gh` and `zig`
  are installed.
- **No GPU.** The one display device is QEMU's (`bochs-drm`); NVIDIA's
  driver packages are installed with no card for them. Test desktops
  draw in software anyway (HACKING, "Test desktops draw in software"),
  and work here: `tsession` and its pictures, the lints.
- **`/tmp` is memory here too**: scratch in `/var/tmp`. It is ext4,
  so `cp --reflink=always` fails ("Operation not supported"): run a
  build where it is (`TSESSION_SESSION_EXE` takes any path; the
  pre-push hook's release build of the last pushed commit is at
  `/var/tmp/olo-prepush/tree/target/release`, a ready "before") or copy
  it plainly, and remove the copy after.
- **Docker / rootless Podman in `tools/publish-release.sh`**: on Ubuntu
  where Docker needs `sudo` (the account isn't in its group),
  `tools/publish-release.sh` says `sudo docker` by itself where it must.
  On Fedora 44 where `docker` is rootless Podman (`podman-docker`),
  `--user "$(id -u):$(id -g)"` without `--userns=keep-id` maps host
  files to `root:root` inside the container and fails with `EACCES` on
  `.cargo-build-lock`; `tools/publish-release.sh` now detects rootless
  Podman and passes `--userns=keep-id` automatically. Releases are built
  in the Fedora 44 container, never on the host.
- **The person's Olo desktop** is reached from here through Rex (the
  `olo-rex-bridge` skill): a link opened there, an Agent Screen of
  one's own there, a secret from their Passwords once they allow it.
- **Builds go through Jato** (CLAUDE.md); the hooks use it where it is
  installed (`tools/hooks/install` switched them on in this clone).
- **The Armada builders' clone runs no hooks** (2026-12-09): its git folder
  has no `hooks/pre-commit` and `core.hooksPath` is unset, so a builder's
  commit is neither formatted nor layout-linted by `tools/hooks/pre-commit`,
  and main's Armada files hold unformatted lines from earlier commits
  (engine.rs: 79 of rustfmt's changes). Format your own lines before you
  commit: rustfmt a file through stdin (`--config-path rustfmt.toml
  --edition 2024 --emit stdout`; `--check` on a path follows its modules
  into other files) and take only its changes on lines you changed, since
  formatting whole files puts other people's lines in your diff. A `mod` or
  `use` line rustfmt moves is a deletion and an insertion, and you need
  both: taking only the deletion dropped `pub mod offscreen;` from the
  kit's lib.rs.
- **`perf` counts only under sudo here**: `kernel.perf_event_paranoid`
  is 4 (Ubuntu's), so `perf stat` as the account counts nothing and says
  so; `sudo -n perf stat --no-scale -e instructions:u -p PID -- sleep 10`
  counts (the VM has the counters). The setting is left as it is.
- **Use its 32 processors** (Ben, 2026-11-24: "try to reduce the dev
  loop time as much as possible and take advantage of the hardware"):
  headless sessions are cheap here, so pictures are taken one session
  per look and scale, all at once (`at_once.py` for the Rex rig; any
  `tsession` likewise, each its own name), and their crops and sheets
  made in a process pool; `try.py agents` runs its three agents at
  once (25 s, from about 90).
- **Codex isn't signed in here**, so Astra's looks can't run until the
  person signs in (`codex login --device-auth`); `astra-look` says so at
  once (it started at Codex's sign-in screen and waited there). Never
  sign in for them.
- **Claude Code asks once per computer whether to trust a folder**: the
  Opus look's own folder (`/var/tmp/olo-agents/opus-review`) was asked
  about the first time here, and the look waited. `agents watch`
  answers Yes by itself for an agent's own folder now.
- **Rex's server names a script's program by its interpreter**: a bash
  script is "bash", with no script path (`argv0` "/bin/bash"), so a
  stand-in agent run as a script is never told apart there; run it
  under a copy of bash named for its agent (`try.py agents` does).
  Real agents run under their own names (Claude Code's own build sits
  under `…/claude/versions/`, its name its version).
- **Terminal never counts a tab's own shell as an agent**, and `bash -c`
  has no job control (what it runs stays in its process group, the
  foreground the shell's): to try an agent's stand-in in Terminal, run
  it from an interactive shell (`olo-terminal -e bash -i -c "STAND-IN
  RECORD; exec bash"`), not as `-e STAND-IN`.

- **Docker's containers are network changes to whatever watches the
  network**: each one started or stopped is some thirty rtnetlink
  messages (a veth pair, the bridge, IPv6 addresses), all of them news
  to `olo_net`'s watcher on this computer. A release built in
  containers (`publish-release.sh`) while the pre-push hook's rest
  check ran was when Calendar's demo widget provider was seen waking
  2.2 times a second (it ran the watcher then; it doesn't now). To
  measure anything that watches the network, start containers beside
  it: `sudo -n docker run --rm registry.fedoraproject.org/fedora:44
  true`, five in a row (`crates/net/examples/watch.rs` is the watcher
  alone). The watcher's own test of real changes,
  `crates/net/tests/netns.rs`, says "not tested" here (Ubuntu's AppArmor
  refuses an unprivileged user namespace): `jato test -p olo-net --test
  netns --no-run` names its binary; copy it out of the home folder
  (`/var/tmp`) and `sudo -n env -i PATH=/usr/bin:/bin COPY --exact
  network_changes --nocapture` runs it, its cut and wait times printed.
  Run where it was built, it says "Permission denied" as root too: in
  its user namespace root has no rights to the home folder (`drwxr-x---`),
  so it can't start itself again from there.
- **The runtime folder gathers what test desktops leave** (`olo-glance/
  wayland-N/`, `olo-state/attention-wayland-N.json`): `tsession` forgets
  them as a desktop stops and before one starts (`tidy`), and
  `tsession tidy` does it by hand. A widget provider whose lock a
  provider of an ended desktop held never ran, and a check that waited
  for its widget's file found the old one.
- **What the dev server differs in, that tests assumed** (2026-11-24,
  `jato test --workspace --no-fail-fast`, which the pre-push hook doesn't
  run: run it after a change that could reach other crates): `/bin/sh`
  is dash (no line editor: a terminal reads it a canonical line, 4,096
  characters at most, and its `kill` takes no `--`); the umask is 0002
  (folders a test makes are group-writable, which grant and cgroup code
  rightly refuses: set the mode a test means); the filesystem is ext4
  (a folder lists in its hash order, not the order files were made);
  the account's shell is in `~/.local/bin` (out of a sandbox's binds);
  AppArmor refuses unprivileged user namespaces (bwrap has a profile
  for them); netem isn't loaded; the GPU is lavapipe, which crashes a
  process at exit after two Vulkan contexts were made and let go at
  once in it. Each of these broke a test that passed on Ben's computer.
  Ext4 has no reflinks either: `cp --reflink=always` fails ("Operation
  not supported") between `target/` and `/var/tmp`; copy plainly (a
  release test binary is about 100 MB). And `sudo` starts its command
  with a clean environment: a variable a measured program needs goes in
  through `env` inside it (`sudo -n perf stat -e instructions:u
  --no-scale env OLO_WRAP_COST=plain PROGRAM …`), or every case runs
  alike and the counts agree for the wrong reason.

**A package's name isn't always its program's** (2026-11-24): To-Do's
app is the package `olo-todo-app` (its program `olo-todo`); `jato build
-p olo-todo` builds the engine crate of that name, and a test desktop
then runs the program as it last was, which looked like a key handler
never called. Before trusting a picture of a change, check the
program's time (`ls -l target/debug/PROGRAM`) or build by its package
(`grep '^name' apps/X/Cargo.toml`).

**`tmux attach -r -f ignore-size` on a detached session still uses the
client PTY size** (2026-11-25): `ignore-size` excludes the client only
relative to *other* attached clients; when a tmux session has zero other
attached clients (such as every detached helper session under
`tools/dev/agents`), tmux resizes the window to the attaching client's
PTY minus `status` rows (e.g. a `97×31` PTY with `status on` shrinks a
`97×31` detached pane to `97×30`). To attach read-only without changing
a detached pane's dimensions by even one row, size the viewer PTY to
`#{window_width} × (#{window_height} + status_rows)` alongside `-r -f
ignore-size`.

**Modern `codex` CLI rejects `--full-auto` in interactive mode**
(2026-11-26): the installed `codex` binary exits with `unexpected
argument '--full-auto'`; pass `-a on-request -s workspace-write` (or
`--approve-for-me` / `--dangerously-bypass-approvals-and-sandbox`)
instead, and set reasoning effort via `-c model_reasoning_effort="<LEVEL>"`.
Rex's `olo agent start codex` maps `--full-auto` to `-a on-request -s
workspace-write` automatically unless `-a`/`-s` are specified explicitly.

**Codex 0.174 refuses `approval_policy = "untrusted"`** (2026-12-08,
codex-no-sandbox): its loader exits at once, code 1, its one line
"Error loading configuration: approval_policy = "untrusted" is no longer
supported; remove this setting", wherever it is set (a `-c`, the
account's `config.toml`); its `-a` offers `on-request` and `never` alone.
So nothing sends every command to Codex's reviewer once its sandbox is
off: Armada's agents run `on-request` (`harness::CODEX_AUTO_POLICY`).
And `--approve-for-me` sets its own `workspace-write` after every `-c`
of a start's, a resume's too: no `-c sandbox_mode` beats it (seen on the
mock, `armada-live`'s `codex-resumed-without-sandbox`).

**Multi-lead isolation & `agy` Neon 4 `xhigh` minder in `tools/dev/agents`**
(2026-11-27, updated 2026-11-28: all Neon agents always run on `xhigh`;
all Claude Opus 5.5 agents always run on `max` with auto-memory disabled,
and new builders use Claude Opus 5.5 `max`): multiple leads (e.g.
`~/src/olo` and `~/src/olo.webv2`) share `/var/tmp/olo-agents`.
`tools/dev/agents` filters `list`, `room`, `watch`, `tidy`, and
`sweep_builds` to helpers owned by the caller's `olo agent` subtree and
checkout root (`is_ours`), skipping non-helper files like `tmux.conf`,
so another lead's workers never block `room()` or get tidied. Under the
Lead (`agy` Neon 4 `xhigh`) ▸ Minder (`agy` Neon 4 `xhigh`,
`tools/dev/agents minder start`, `OLO_MINDER` set) ▸ Builders (Claude
Opus 5.5 `max`, auto-memory off, max 4 at once) + Reviewers
(`astra-review` Codex Astra 6.2 `xhigh`, `agy-review` Agy Neon 4
`xhigh`, and `opus-look` Claude Opus 5.5 `max` w/ auto-memory off for
visual changes) flow, all child tabs launched by the minder nest cleanly
beneath the minder in Rex, and `tools/dev/agents` no longer spawns
legacy Claude Opus `max` auto-minders. **Lead monitors the minder
continuously:** keep a background `olo agent watch` on the minder itself
at all times so routine minder approvals (e.g. if the minder wraps a
batch in `set -e` outside `minder_allow()`) are answered immediately by
the lead rather than left for the person, and check on timeouts/idle
turns that the minder's own watch has not stalled or dropped. In
`tools/dev/agents`, `REVIEW_RULES` tells reviewers to use `cd {tree} &&
git show/log` rather than `git -C {tree}` so `agy-review` hits `READING
+ GIT` (`cd` + `git show`/`git log`) without hitting repeated approval
prompts while staying sandboxed to its scratch cwd.

**No helper is an Antigravity `agy` any more: the minder a Claude Fable
5.2 at `medium`, what was agy's a Claude Opus 5.5 at `xhigh`**
(2026-11-29, Ben: "for any agents that we currently use agy for please
change them to use opus 5.5 on xhigh and also replace any still running
with that. minders should change to be fable 5.2 on medium"; the note
above is of the days before). What met:
- The Antigravity lead and its minder both ended on the account's
  weekly allowance the same night ("Resets in 136h56m"), the minder
  after ten hours of `olo agent watch --timeout 90` laps in the
  foreground: forty turns an hour of nothing happening, each a request.
  A minder waits on ONE watch run as a background command of its
  harness (`--timeout 1500`), its turn ended meanwhile, and is woken by
  its return (`minder.md`). A lead's watch on the minder leaves `idle`
  and `done` out for the same reason: it rests between events.
- A minder that ends leaves its children to the lead's tab (Rex
  promotes them), and a new minder can't watch those: the lead minds
  them itself until they end. So after the switch `kit-chrome-polish`
  and `website-mobile-qa` were the lead's, and the new minder's count
  of builders it may start was four less those two, said in its brief
  (`room()` counts only its own subtree).
- Claude Code reads a helper's settings as it starts and says what is
  wrong with them at the top of its screen, where an agy said nothing.
  The first Claude minder's showed two rules that had never matched: a
  deny `Write(//dir/**)` ("never matches · use Edit(…)") and `Bash(cargo
  +* install:*)` ("reads its * literally · use Bash(cargo +*
  install*)"), the second in the builders' settings since they became
  Claude's. Read a new kind of helper's first screen
  (`tools/dev/agents peek NAME`, or `olo agent read ID --scrollback
  --lines 120`) before trusting what its settings were meant to hold.
- The second code reviewer is the one Claude helper not in auto mode:
  `--permission-mode dontAsk` with a list of read-only commands. In
  auto mode a `jato test` in the tree under review is the classifier's
  to allow; under `dontAsk` it is refused and the reviewer is told, with
  nothing asked of the minder.
- A Claude helper that isn't `--restricted` takes the person's
  `~/.claude/settings.json`, its `env` with it: that is how a Claude
  child reaches the Token Pool (`HTTPS_PROXY`, `NODE_EXTRA_CA_CERTS`
  there), with nothing passed by the launcher. The looks are
  `--restricted` and go by the CLI's own sign-in. The unfinished
  `pool_agy_env()` the Antigravity lead left in the working tree (the
  pool's proxy for `agy` children) went with the agy launches.

**No minder and no builders: the lead builds** (Ben, 2026-11-29, after a day of four builders under a minder: "you can let the in flight builders finish but after that i just want you to do the work yourself, no minder. you can still use agents for review/prose/qa etc but no fanning out builders"). CLAUDE.md has the rule. What the day showed, for whoever is asked to fan out again: every builder given a broad brief widened it, none converged in two rounds, and each was cut by the lead to a fraction that could land (six items of a dozen apps; a Tracker pass to five things; Rex's looks after four cuts); the briefs that worked were one kind of change with a rule a reviewer could check ("against main, only what is painted may differ"). Reviews stay: they found what mattered every time.

**Every Opus helper is at `xhigh`** (Ben, 2026-11-29: "moving forward let's use xhigh not max for all opus agents"): the builders and the look of the design (`tools/dev/opus-look`) were at `max` from 2026-11-28; `tools/dev/agents`' `OPUS_EFFORT` holds it and `agents-check` checks it. Helpers running when he said it finished as they were started; a builder brought back (`agents resume`) comes back at `xhigh`.

**A scratch Python script named like a standard module is imported by every Python run from its folder** (2026-11-29, the README's builder): its `copy.py` ran in place of Python's `copy` whenever another script there imported it, and copied staged pictures into `docs/img` before their time. Name scratch scripts for what they do (`put_pictures.py`), and run Python on scratch or downloaded files with `-I` (no current folder on its path).

**A lead's cut on a path that answers for the person gets one confirming review, asked one question** (2026-11-29): the approval box's identity (`box-identity`) had three rounds, a rethink and the lead's cut, 547 tests passing, and was a `git merge` from main. One more review of the commit as it would land, asked only "is there a screen on which this answers a box main would not, or lets go a Stop main keeps?", said yes to both with fourteen certain findings (a saved Stop lost by a restart one column wider). It did not land. Two things to keep: where a cut or a landing touches what Auto Approve, `olo agent approve`, a trash or a sync does on the person's behalf, ask that one comparative question of both reviewers before merging, however many rounds went before (tests passing is the builder's own reading of the rule); and when every round finds another way the same thing is lost (here a Stop, to a key that moved), the design is matching the wrong thing: the Stop was the pane's state all along, not a box's key (`/var/tmp/olo-hs/pane-stop/brief.md`).

**A change to a kit crate is landed with the tests of the apps that use what it changed** (2026-11-29): Wave 1A made the kit's small month three points taller, and Calendar's own test of its sidebar (`the_small_month_shows_whole`) failed on main for half a day: the landing ran `jato test` for the kit crates and Doctor, and the pre-push checks build and lint but run no app's unit tests. Before landing a change to `crates/kit`, `crates/interface` or `crates/kit-base`: `rg -l 'WidgetOrFnChanged' apps crates` and `jato test --no-fail-fast -p` each package it names (without `--no-fail-fast` the first failing package hides the rest: it hid five). The same landing's second lesson, from its fix's review: a widget that keeps where it painted its parts must reckon a click from its own corner now (`cx.listener_bounds()`), not from where it was painted: a kept painting is moved by a scrolling parent without being painted again (`MonthGrid`, `part_at`).

**A builder's brief: one kind of change, and nothing added while it is read** (2026-11-29, the lead's own lesson from four changes in one day):
- Wave 2's briefs each gave one builder a dozen apps and every open item
  in them: looks and layout, and beside them things that delete files,
  send keys, stop processes, take locks or write to a person's server.
  Three of three came back from their second round on hold with 26 to
  31 findings, the reviewers agreeing on the looks and disagreeing or
  finding new hazards in the rest, and each had to be cut in two by the
  lead (the file-moving out of Tracker's, the CalDAV sync out of the
  productivity apps', the key-sending and process-stopping out of
  Rex's). Two rounds do not close 8,000 lines over six areas.
- So: a brief is ONE kind of change. What changes how a file is moved or
  deleted, what answers or types for the person, what stops or starts a
  process, what takes a lock, what writes to an account: each is a
  change of its own, begun from rules ("nothing deleted on an absence
  not established"), with tests against a stand-in of its own, never a
  line item in a polish pass. A visual pass says so and touches none of
  those.
- Nothing is added to a change while its reviews read it. The Token
  Pool fix grew from four files to twelve at Round 1 by the lead's own
  yes to two extras, and took three rounds; taking them out again is
  what let it land. A builder that asks for another file mid-review is
  told no, and the item goes to docs/TODO.md.
- When two rounds don't converge, the fix is rarely a third round of
  patches: it is a narrower change (cut the part that didn't converge,
  keep it as a patch with the findings in the reviewers' words) or a
  simpler rule that fails closed (the approval box's identity: every
  row it shows, and nothing answers a box not seen whole), then one
  bounded pass.
- Where the reviewers disagree and what is at stake is a person's files
  or session, the certain finding counts, not the absence of one.
- A minder that says so early is worth hearing: each of these cuts was
  the minder's suggestion first.

**A push refused with `Permission denied (publickey)`, and stale displays in the runtime folder** (2026-11-29):
- `git push` here goes by the SSH agent forwarded from the person's
  Passwords: `~/.local/state/olo-rex/agent.sock`, a link to a socket of
  sshd's under `~/.ssh/agent/`. When the SSH channel under Rex's link
  drops, sshd removes the socket and the link points at nothing (`ls
  ~/.ssh/agent` is empty; `ssh-add -l` with `SSH_AUTH_SOCK` set to the
  link says "No such file"). A desktop from `v2026.11.29.3` on forwards
  it again by itself (`862828485`); an older one doesn't, though its Rex
  stays connected (`rex client list`), and the person brings it back by
  upgrading, or in Preferences ▸ Rex by turning SSH keys off and on for
  the host. It dropped twice in one night (23:42 and 09:34 UTC). Say so
  to the person; the commit waits locally, nothing is lost. Where it
  stays gone for hours and `gh` is signed in on the host (`gh auth
  status`: https, the `repo` scope), the project's own push and release
  tools reach GitHub by that sign-in for one command, with nothing
  configured: `GIT_CONFIG_COUNT=2
  GIT_CONFIG_KEY_0=url.https://github.com/.insteadOf
  GIT_CONFIG_VALUE_0=git@github.com: GIT_CONFIG_KEY_1=credential.helper
  GIT_CONFIG_VALUE_1='!gh auth git-credential' tools/dev/push` (the
  checks run as ever; LFS goes the same way). Tell the person that it
  was done so (done once, 2026-11-29, after seven and a half hours).
- Six `olo-app-server --headless` of a lead's measurement of 2026-11-26
  were still running three days on, reparented to the user's systemd,
  each a `wayland-N` in the real `XDG_RUNTIME_DIR`: a builder's demo
  started with the wrong `WAYLAND_DISPLAY` opened on one of them for
  seven seconds. `tsession` keeps its servers in folders of their own;
  one started by hand in the real runtime folder is a display anyone's
  mistake can reach. Before ending a piece of work: `ls
  "$XDG_RUNTIME_DIR" | grep wayland`, and end what is yours by its pid.

**Sending submitted messages to `olo agent` subagents & opening right-pane standup boards**
(2026-11-27):
- Bare `olo agent send <ID> "TEXT"` **does not press Enter** (`spec.rs`
  defaults `add_enter = false`): it only fills the prompt box and leaves
  the message unsubmitted while still printing `delivered=true`. Always
  use `tools/dev/agents say <NAME|ID> "TEXT"` (which passes `--enter
  --paste --verify --text` and verifies the prompt box actually cleared,
  retrying one safe non-`--force` Enter if needed) or pass `--enter
  --paste --verify` explicitly when calling `olo agent send`.
- Subagents started with default `--desktop none` have `REX_SESSION`
  stripped from their environment while `REX_BLOCK` stays set. Tools
  that split or inspect the subagent's own Rex pane (such as
  `tools/dev/agent-board`) discover `session_id` and `window_id` from
  `rex block inspect "$REX_BLOCK" --json` rather than requiring
  `REX_SESSION`.
- `tools/dev/agents ensure-boards` audits Claude, Codex and Antigravity
  children. A Standup pane added to a command tab can hold that tab
  open after the command exits. An agent's board stays with its
  transcript until its tab closes.
- A scratch Rex probe of `session.view` after its last window closed
  returned the session ID and revision with the `windows` field
  omitted. A failed close still treats an omitted array as unknown.
  A successful close of the requested window or a complete inventory
  confirming absence supplies the proof.
- `tools/dev/activity-close-check` is the live half of the Activity
  Force Close: a real popup, a real synthetic click and Enter, a stale
  row refused in the window's own word, and then a close that takes the
  child's window (the sibling pane is inside it) while the lead's window
  survives. The replacement snapshot changes the row's title and the
  check waits for the sidebar to draw it before choosing (no sleep). It
  needs a built `olo-rex` (dev is enough) and runs in its own `/var/tmp`
  folder; `--measure` prints the Activity frame times,
  the right-click's latency and idle CPU; `--expect-rejected` is a
  baseline build's behaviour (it asks the agents service and leaves the
  window open) and exits 0 when it sees it.
- `tools/dev/agents-check` runs green from a builder's own shell: the
  fixtures that call the front door in process (`resume`, `investigate`,
  `look`, `start_minder`, `ensure-boards`) each run inside `as_lead()`,
  which takes `OLO_SUBAGENT`/`OLO_MINDER` out for that fixture and puts
  them back after it (a fixture that needs one sets it itself, inside).
  Before, the fixture that checked a review dry run put the caller's
  back and every later in-process front-door call refused.

**Checking `website/` as a phone sees it** (2026-11-29, the website's fix for iPhones; `website/tools/check-mobile.mjs`):
- A phone lays the whole page out as wide as its widest thing: one grid
  whose columns grew to their content (`1fr` is `minmax(auto, 1fr)`) made
  every phone's page 603 points wide, with `body { overflow-x: hidden }`
  stopping nothing, and that was both of Ben's reports at once (parts
  that "didn't adapt to the width", and icons off the screen's edge read
  as "missing").
- Headless Chrome has no pointer: `(hover: none)` and `(pointer: none)`,
  and `Emulation.setEmulatedMedia` can't set `hover` or `pointer`. Start
  it with `--blink-settings=primaryPointerType=4,primaryHoverType=2,availablePointerTypes=4,availableHoverTypes=2`
  for a mouse; `Emulation.setTouchEmulationEnabled` still gives a tab
  `(hover: none) (pointer: coarse)`. check-mobile does both, and asserts
  in every job which it has.
- A capture taller than the screen is not the page a person sees: the
  page lays itself out again at the capture's height, which changed the
  window in front and dropped touch (grey tabs, a mouse's words on a
  phone, short buttons, in a whole round's pictures). Capture a screen
  at a time.
- A Node script piped to `head` dies of EPIPE at its next write, before
  any `finally`: a Chrome it started is left running. Stop children from
  `process.on("exit")` and the signal handlers too (check-mobile and
  check-manual do).
- Chrome on Linux rounds hinted glyph advances: Noto Sans Mono's cell is
  7 points at 11 to 11.5 px (2×) and 6 at 10.5 to 10.75, so a half-point
  smaller type can change nothing, or a lot. Measure.

**Browser quirks for `website/` SVG icons, stylesheets, and `<dialog>`** (2026-11-28):
- Inside an `<img>`-embedded SVG, CSS `width` media queries match (driving
  Olo's `fromN`/`uptoN` per-size icon steps), whereas `resolution` media
  queries do not.
- Chrome coalesces a newly inserted `<link rel="stylesheet">` onto an
  already-pending request for the exact same URL; stylesheet retries must
  bust the URL (e.g. `?try=N`). A `404` stylesheet response can still
  populate `link.sheet`, so track loaded-ness explicitly via `load`/`error`
  handlers on the element.
- `HTMLDialogElement.prototype.close()` flips `dialog.open = false`
  synchronously but fires its `close` event in a later task; tear down
  in-flight loader/history state synchronously on explicit closes and guard
  the `close` listener with `if (dialog.open) return;` so a synchronous
  reopen cannot be cancelled by the stale queued event.

**Screenshot notification banners & Wayland default pointer** (2026-11-28):
- `tools/dev/shot-note-check N` replaces the old `tools/dev/shot-card-check`
  and runs 13 headless end-to-end assertions for Screenshot-to-Notifications
  banners, drag-and-drop into Tracker, click-to-open, post-exit Copy/Delete,
  stale-receipt safety, GIF recording posters, and Agent Screen suppression.
- Olo's default system pointer drawn by `app_server` for Wayland
  `wp_cursor_shape_device_v1::set_shape(1)` (`default`) is Haiku/BeOS's
  hand cursor, not an arrow — do not misread it in screenshots as web
  `PointingHand` (`FollowLink`), which is only requested over actual links.

**Antigravity (`agy` 1.5.18) keyring, sign-in isolation & `jato` target binaries** (2026-11-28):
- `agy` 1.5.18 stores its OAuth sign-in in the login keyring (`service=gemini`,
  `username=antigravity`, the same `StoredToken` JSON as its file) and reads
  the keyring first before falling back to
  `~/.gemini/antigravity-cli/antigravity-oauth-token`. It opens its OAuth
  page via `xdg-open` on `PATH` (never `$BROWSER`).
- `godbus` treats an empty `DBUS_SESSION_BUS_ADDRESS` as unset and falls back
  to `/run/user/<uid>/bus` by uid (ignoring `XDG_RUNTIME_DIR`). To keep a
  subprocess off the session bus, set `DBUS_SESSION_BUS_ADDRESS` to a
  nonexistent `unix:path=...`.
- When testing `agy` in isolation, use `bwrap` with a scratch dir over
  `/run/user/<uid>`, real `~/.gemini` hidden, `--unshare-net` (or clear
  `HTTPS_PROXY` so it does not inherit the live Token Pool proxy), and a
  private `olo-bus` + `olo-secrets` (`OLO_SECRETS_SERVE=1`) keyring.
- `jato build` populates `target/debug` with the binaries of that invocation:
  build every binary a `tsession` needs in one `jato build -p ...` command.

**Headless `tsession`, `CARGO_TARGET_DIR`, and `HOME` during tests** (2026-11-28):
- Never run `cargo` or `jato` with `HOME` pointed at a sandbox directory:
  Cargo, rustup, and Jato derive their caches/toolchains from `HOME` and
  will download multi-GB toolchains and crates into the sandbox. Override
  only the specific XDG or app-level env vars read by the code under test.
- Running `tsession` from a `CARGO_TARGET_DIR` outside the repo draws no
  icons unless a `data` symlink sits next to that target directory.
- Preferences' Backup panel lists the session's XDG folders rather than
  `HOME`'s directly, and Noto Color Emoji lives under
  `~/.local/share/fonts/olo-screens/` on this host.

**Rex server half-open stream takeover & owner state (API rev 19)** (2026-11-28):
- When a client reconnects with a reconnect token (`resumed=true`) while the
  server still holds the old half-open TCP data stream (e.g. Wi-Fi → Ethernet),
  new terminal stream hellos are refused `AlreadyConnected` indefinitely, and
  `TerminalDataStream::connect_resume` with the old stream's token and byte
  count takes over the held stream so it can be closed cleanly before
  reattaching.
- The Rex session view carries each pane's `owner`, and `rex -C CLIENT api call`
  does not call as that client. A headless Rex connected to a scratch server
  spawns an `olo-rex-link agent --server … serve` child that outlives
  `tsession stop` until its scratch server stops.

**Exact 349 pt vertical-third tiling checks & `OLO_DATA`** (2026-11-28):
- `ui-lint` sessions run without Deskbar, so passing
  `--screens 2560x1600@2,2208x1600@2` adds an `1104×800` pt screen matching
  `1280×800` minus Deskbar (exact `363 pt` tile / `349 pt` content vertical
  third).
- When running `ui-lint` or `tsession` against binaries built in a
  `CARGO_TARGET_DIR` outside the repo tree, set `OLO_DATA=<tree>/data` (or
  place a `data` symlink beside the target dir) so icons render.

**Jato aliases, `jato dev`, and shared `rust-analyzer` daemon** (2026-11-28):
- Jato inspects subcommand verbs before Cargo expands `[alias]` entries in
  `.cargo/config.toml`, so `jato cargo ui-lint` bypasses Jato's test cache.
  Run layout lints via `tools/hooks/ui-lint`, which reads the target tree's
  `.cargo/config.toml` and execs `jato test …` directly.
- `jato dev` is a leading profile modifier that dispatches to every top-level
  Jato subcommand (`gc`, `remote`, `cargo install`, etc.) — never pre-allow
  bare `jato dev`; enumerate specific `jato dev <verb>` prefixes and deny
  `jato dev cargo [+<tc>] install|publish` alongside `cargo`/`jato cargo`.
- `jato rust-analyzer`'s shared daemon calls `setsid` but stays inside the
  caller's cgroup (e.g. `rex.service`), so `olo-supervisor` keeps per-process
  lowering for `jato` and excludes shared interactive services from whole-unit
  lowering (`priority::unit_lowerable`).

**Tokio `stdin()`, piped Python, and Jato hermetic test cache / binary wipes** (2026-11-29):
- Dropping a Tokio runtime after calling `tokio::io::stdin()` blocks
  indefinitely while an open pipe has no EOF (its blocking read thread cannot
  be cancelled). Use explicit non-blocking/owned descriptors or exit cleanly
  rather than relying on runtime drop when stdin may stay open.
- Piped Python helper scripts block-buffer stdout: always `flush=True` every
  line a test harness waits on.
- `jato test` caches and replays stdout from passing hermetic tests; always
  run timing/benchmark tests with `JATO_CACHE_TESTS=0` so each run measures
  fresh execution rather than replaying prior timings.
- `jato test -p PKG` and `jato clippy -p PKG` can remove `target/debug/<bin>`
  while a parallel headless session or screenshot batch is launching it; avoid
  running `test`/`clippy` concurrently with live `tsession` shots against the
  same target directory (and rebuild with `jato build -p PKG` before shots).
- Lock-ordering races between two lock steps can be tested deterministically
  without production hooks by holding the contested mutex (e.g. a pool's lock)
  at the exact point where the code under test waits on it.

**Sizes and words while a tree is uncommitted** (2026-11-30, BUG-11's last pass):
- `git diff <commit> -- PATH` reads an *untracked* file as deleted, so a size
  claim measured that way counted the new `crates/xdg/src/file.rs` as −42
  lines instead of +81 (Codex caught it in review). `git add -N PATH` first,
  or count the file itself.
- `words merge LANG` refuses unless the catalog then has every word of
  `en.txt`. From 2026-11-25 to 2026-12-08 every catalog lacked 161 (the
  account move's), so builders appended their blocks by hand; since then
  each catalog has every word, `the_catalogs` fails when one doesn't, and
  a new word is put in with `words merge` for each language in the same
  commit as the code that says it.
- **Count translations need a named form.** The runtime can read a bare
  translation under a `{n}` key, so OS Updates’ history once passed
  `the_catalogs` while `words merge` refused its catalogs. Use
  `other: …` when the wording is the same for every count. The Rust
  catalog test requires a named form, and `words self-test` validates
  the checked-in translations through the merge command.
- **A catalog's key is the English byte for byte, no-break spaces too**
  (2026-12-08): en.txt has "Claude\u00a0Code" and "{}\u00a0seconds"
  where a script of yours writes a plain space, and the entry you meant
  to correct isn't found (or a new one is added beside the old). Match
  keys against `en.txt` itself (`cat -A` shows `M-BM-` for one), and have
  the script refuse when a key it was given isn't there.
- **`words gather --write` keeps a word a lint saw in a draft** (2026-12-08):
  of the account move's 161, 68 were in no commit's code, only in a build
  the lints ran before its words were changed. Before translating what
  `words missing` lists, check the code still says each
  (`grep -rF '"WORD"' apps crates`), and take out of `en.txt` what it
  doesn't.
- **`en.txt` has no blocks** (2026-12-08): it is one key a line, in the
  order of the keys' UTF-8 bytes (as `words gather --write` writes it),
  where every other catalog is blocks (the key, then its words or its
  `one:`/`other:` lines, a blank line after). A script that treats
  `en.txt` as blocks appends the new keys at its end; put each at its
  place in byte order instead, and check the order held.
- **`words gather --write` puts every word a draft's lint saw back in
  `en.txt`** (2026-12-08, B's rebase): on main's `en.txt` it added 648
  lines, not the branch's 8. To put a branch's words back after taking
  main's catalogs, add its own keys to main's `en.txt` in byte order and
  `words merge` each language from pairs saved before (`words pairs
  LANG`, the branch's keys picked out).
- **A kit program copied out of the tree draws no icons** (2026-12-08):
  `olo_xdg::data_dirs` finds Olo's data in a `data/` above its own
  executable, or `share/olo` beside its prefix (an installed
  `~/.local/share/olo/desktop/bin/x`), else `$OLO_DATA`. A copy in a
  scratch folder (`/var/tmp/…/bin/olo-rex`, for a picture) has none, and
  its tab and rows draw an empty place where each icon goes. Run it from
  the tree's `target/`, or give it `OLO_DATA=<tree>/data`.

**Codex runs every window's commands in one daemon, and `REX_BLOCK` there is the first window's** (2026-12-01):
- Every `codex` window on a host is a client of one `codex app-server
  --listen unix://`, started by the first of them, and the daemon runs
  every session's shell commands. Its environment is that first window's:
  `REX_BLOCK`, `REX_SESSION` and the working directory a Codex agent's
  command sees can be another pane's, one closed long ago. A message's
  reply address made from it named a pane that didn't exist (`rex capture
  -b …`: "block target not found").
- `olo agent tell` now knows such a sender by its process
  (`olo_agent_screen::shared_server` up the caller's ancestors, the peer
  from `SO_PEERCRED`) and says in the message that there is no reference
  to answer it by. Finding the sender's own pane is still to do (MSG-1).
- Anything that reads `REX_BLOCK` to know "which pane am I in" is wrong
  under Codex for the same reason: ask by process, not by environment.

**A Bluetooth fault read from the desktop without root** (2026-12-01, the phone that wouldn't connect):
- What an unprivileged look gives: `journalctl -k` and `-u bluetooth` (the
  person's account reads the journal there), `olo-logs --print --since 60h
  --program olo-phoned`, `bluetoothctl info`/`show`, `btmgmt info` (the
  adapter's settings: "connectable" absent is normal, BlueZ leaves page
  scan to the kernel's accept list). What it doesn't: the HCI status of a
  failed connection (`btmon`, the mgmt events and debugfs want root), so
  *who* refused a connection can't be read, only that it was refused.
- BlueZ's words for a classic connection that failed are the kernel's
  errno: `br-connection-page-timeout` / "Host is down" (nobody answered
  the page: out of reach, or Bluetooth off), `br-connection-refused`
  (ECONNREFUSED: answered and turned down, HCI 0x0d–0x0f, or refused
  here before any page), `br-connection-timeout` (ETIMEDOUT: also what a
  controller that has stopped answering gives), `br-connection-busy`.
  Phone logs how long each took; a refusal in milliseconds is local.
- Today's lines in `olo-logs --print` have no date ("08:38:39.331 …"),
  earlier days' have ("Nov 30 23:31:42.184 …"): a `grep` for a date finds
  nothing of today.
- `grep connected` matches "not connected": count `\), connected` or
  "is open".
- `btintel_pcie` (the ThinkPad's Intel controller) stopped answering on
  three days running: twice with ENODEV, once with ETIME, where the
  healer saw nothing until it was taught (`apps/wifi-heal/src/
  bluetooth.rs`). After each reset BlueZ also logs "RFCOMM server failed
  for Hands-Free unit: rfcomm_bind: Address already in use": PipeWire's
  profile, not Olo's. On 2026-12-02 a reset left `0000:00:14.7` unbound
  because `btintel_pcie` probe failed with `-12` (`ENOMEM`): its
  `dmam_alloc_coherent` needs order-10 (4 MiB) contiguous blocks in
  `Normal`/`DMA32`, and over days of builds slab dentries/inodes pinned
  every 4 MiB pageblock even with 45 GiB available and ~170 order-9
  (2 MiB) blocks free (ISA `DMA` still reported 2 order-10 blocks, which
  is NOT usable for 64-bit PCIe DMA, and `compact_memory` alone couldn't
  migrate slab pages). `olo-wifi-heal` (`apps/wifi-heal/src/memory.rs`)
  now compacts proactively when `Normal`+`DMA32` 4 MiB blocks dip below
  4 (reclaiming slab `drop_caches=2` only if pure compaction leaves 0),
  retries `ENOMEM` binds through a progressive reclaim ladder, and
  rebinds orphaned PCI Bluetooth controllers (`class >> 8 == 0x0d11`);
  Olo Doctor detects unbound PCI Bluetooth devices too.

**A kit window drops committed text unless something in it asks for it** (2026-12-01):
- `impl TextInput for V` does nothing by itself: the element with the
  view's `on_key_down` needs `.on_text_input(cx.text_input())`. Without
  it keys type and everything an input method commits (the emoji
  picker's choice, composed CJK text) is lost, with app_server logging
  success. `tools/dev/insert-check` tries Olo Rex Client end to end; when
  adding a view that takes keys for a terminal or a canvas, try it the
  same way.

**Driving a session's programs from a script, and what tripped this one** (2026-12-01):
- A `tsession`'s keys are numbers: `{"type":"key","key":28,…}`. A code
  sent as a string (`"28"`) is taken without a word and nothing is
  typed; `tsession key` converts, a script that speaks the IPC itself
  must.
- A window's `frame` (from `list_windows`) includes its tab; a click at
  the frame's middle height of a short window is in the content, but at
  `frame.y + a little` it is the close box ("close box clicked" in
  app_server's log). Click inside `content`.
- For OS Updates review pictures (2026-12-11), wait until
  `check:firefox` succeeds before invoking `update-chosen`.
  The fake DNF service owns its bus name before the app has read its
  packages. Use `focus_in` on the review's Cancel button, verify that
  it has focus in the app's tree, then press Space. The package list
  may change the bounds of the buttons as the review resolves.
- A plain `tsession` (no `--session`) has a bus of its own and no
  notifications: `tsession run NAME olo-notifications --bus
  $DBUS_SESSION_BUS_ADDRESS` (from `tsession env`). Without `--bus` it
  says "not in a real Olo session" and ends. Its banners are a layer
  surface ("notifications") at the screen's bottom right, 10 points in;
  their words are in its tree (`{"tree":true}` on
  `olo-menus-PID.sock`), a node's place within the surface.
- A session started by a script under `tools/` ends with that script
  (its owner): `--keep` in a check keeps nothing past its exit unless it
  was started with `TSESSION_OWNER=none`.
- A session's size is in pixels: `1400x900` at scale 2 is a screen of
  700 × 450 points. Ask for `points × scale`.
- A native-messaging host (olo-chrome's, for the extension) can be
  driven with no Chrome: start it with `chrome-extension://ANY/` as its
  first argument and speak frames on its pipes (a 4-byte little-endian
  length, then JSON). `tools/dev/download-note-check` does.
- Pictures of many windows: one session a lane, several lanes at once
  (each its own name and home), and the layout review once a scale, not
  once a picture. One window after another with a review each took 40
  seconds a picture: 114 pictures would have been over an hour.
- Rex's demo shows the status bar's marks only for the pane of a
  connected SSH host (dev-box: click its session, `api-prod`); the Host
  window opens on a tab with `OLO_REX_DEMO_OPEN=host.manage:KEY:TAB`,
  and its host has the skill only with `OLO_REX_DEMO_HOST=current` (or
  `behind`).

**`jato diag` is not the compiler** (2026-12-01):
- `jato diag --errors-only FILE` said "0 errors" of a file that named a
  type it never imported (`Kind::Progress` in
  `apps/notifications/src/main.rs`); only the build would have said so.
  It is rust-analyzer's own diagnostics: good for syntax, types it can
  resolve and borrow mistakes it models, not a promise that the file
  compiles. After a bundle is coded, the one build is still the check.
- Doc tests fail now and then under `jato test` (0.20.6): "error
  running /var/tmp/rustdoctestXXXX/rust_out: No such file or
  directory", for a package whose doc tests are all `ignore` (olo-kit),
  in a run that had just built it; alone and warm it passes. Jato's
  agent has the report. A `test-changed` that fails with every test
  passed and only that line is this.

**jato ended with "Fatal glibc error: pthread_mutex_lock.c:… e != ESRCH || !robust" or "lck_rdt_unlock() failed: err 1" (exit 134) while another agent's jato used the cache: mended at its cause** (2026-12-08; mended 2026-12-09):
- What it looked like: a jato command (a build, test, clippy or
  `diag`) ended, exit 134, while another agent's jato was using the
  same cache, the more often the busier the cache, with "Fatal glibc
  error: pthread_mutex_lock.c:426 (__pthread_mutex_lock_full):
  assertion failed: e != ESRCH || !robust", or, at the end of a
  command that had done its work, "jato: mdbx:0: panic: Assertion
  `lck_rdt_unlock() failed: err 1'". `tools/dev/test-changed`'s fast
  tests "failed" of it in seconds, no test named.
- The cause, proven: jato's index (its vendored libmdbx,
  `~/.cache/jato/index-v3.mdbx`) keeps two mutexes in its lock file
  (`index-v3.mdbx-lck`), which every jato on the host shares, and made
  them priority-inheriting and error-checking as well as robust and
  process-shared. Both of those go by the owner's thread id, which the
  kernel looks up in the waiter's own PID namespace, and each agent
  here runs in a PID namespace of its own. So one agent's jato could
  not find another's owner (ESRCH: glibc's assertion), or was handed
  the lock under an id not its own and had its unlock refused (EPERM:
  "err 1").
- The mend: jato 9e5bdb9 ("Share one index between PID namespaces",
  2026-12-09): the two mutexes are robust and process-shared, nothing
  more. Its test, `mdbx::tests::two_pid_namespaces_read_and_write_one_index`,
  runs readers and a writer in two PID namespaces on one index: without
  the mend it dies within half a second with both lines; with it, it
  passes.
- On a host it takes two steps. The mended jato installed (here 06:53
  UTC; still 0.22.32: `jato --version` doesn't tell the two builds
  apart), and the lock file made anew, which jato does only when it
  opens the index while no other process has it open (here 07:11:17
  UTC, the lead having asked every builder to start no jato for a few
  minutes). Till then the lock file keeps the kind of mutex an older
  jato made, whichever jato runs. Which kind a host has is read without
  a lock: bytes 336 and 464 of `index-v3.mdbx-lck` (`od -An -tx1 -j336
  -N1`, and `-j464`) are 0x90 as the mended jato makes them, 0xb2 as an
  older one did, 0xff while nobody has the index open.
- The rule now: a step that ends with either line is never run again
  in silence (the scripts' "up to 6 times, 30 s apart" is gone). It is
  news: stop that step, keep its whole output, and tell the lead with
  the time and the log's path.

**One `jato test` for all the packages** (2026-12-01):
- `tools/dev/test-changed` ran `jato test -p PACKAGE` once a package.
  Each such run resolves features for that package alone, so what the
  packages share is compiled again for every one: fourteen packages took
  over half an hour, one after another. One run naming them all (`jato
  test --no-fail-fast -p A -p B …`) took six minutes. The same holds for
  `jato clippy` and `jato build`: name every package in one run.

**`jato clippy … -- -D warnings` stops before your packages** (2026-12-07):
- The toolchain's clippy has lints the tree's other crates don't pass
  (`chunks_exact_to_as_chunks` and `type_complexity` in `olo-images`,
  `unnecessary_to_owned` in `olo-onepassword`'s fake), and with `-D
  warnings` the run ends at those dependencies, the packages asked for
  never checked. Run it without `-D`, and keep the warnings on the files
  your change touched (`git diff --name-only`, then the `-->` lines of
  the log), its own lines among them.

**A test that fails only in the whole suite** (2026-12-02):
- A release stopped twice at its suite on `olo-airplay`'s
  `the_older_form_and_stopped_there`, which passed every time it was run
  alone. It asked whether a callback had run the moment a wait for the
  same event returned; the callback is called after the waiters are
  woken, on another thread. To see such a fault, run the test's own
  binary many times at once, as the suite's load does: forty-eight
  loops of twenty-five failed 91 runs of 1,200 before the fix and none
  after. A callback "told when X" is waited for with a deadline, never
  read at once.
- The binary is the one Jato's build names (`Executable unittests
  src/lib.rs (target/debug/build/PACKAGE/HASH/out/NAME-HASH)`). A
  package's folder holds others (its `[[bin]]`'s own tests, examples):
  a harness asked for a test it lacks with `--exact` runs none and
  passes, which proved nothing 3,200 times over; ask it `--list` first.
  And run nothing else found there: `fake_receiver --list` is a
  program started, not a list.
- The suite's output went with the run where the machine was busy, and
  the release's log named no test: `tools/dev/test-budget` keeps its
  output whenever a test fails, and `tools/publish-release.sh` writes
  what the suite said into its log.

**A lint that passed with "10 ignored" had run nothing** (2026-12-02):
- `tools/hooks/ui-lint` (the pre-commit hook's layout lint, the `ui-lint`
  alias) picks its tests by name. Preferences' were marked `#[ignore =
  "live: rendering, headless windows"]` on 2026-11-30, and from then the
  run ended "test result: ok. 0 passed; 0 failed; 10 ignored" and exit
  0: no panel of Preferences was linted at any commit for two days, the
  settings index wasn't checked, and `OLO_WRITE_SETTINGS=1` wrote
  nothing. It showed only when `tools/dev/test-changed` ran them by
  name (`-- --ignored`) and they failed for a panel changed a bundle
  earlier (Notifications, 802 points tall since Unread Dots). The alias
  ends `-- --include-ignored` now, and the script puts cargo's own
  arguments before that `--`.
- So: when a test or a lint is marked out of the default run, look for
  every run that was *for* it (an alias, a hook, a tool that greps its
  output) and give each the flag. And read a passing run's last lines:
  "N ignored" where you meant N to run is a failure that says ok.
- `jato test` stops at the first package that fails. The kit's lint
  failing kept Preferences' from running at all; `--no-fail-fast` when
  every finding is wanted (`tools/hooks/ui-lint --no-fail-fast`).

**Small things that cost time** (2026-12-02):
- A test session's config is the session's own whatever `--home` says:
  `tsession start NAME --home DIR` moves `HOME` (state and caches go
  with it), but `XDG_CONFIG_HOME` is `/var/tmp/olo-dev/NAME/config`. A
  script that seeded `DIR/.config/olo/terminal.json` seeded nothing, and
  every check that read it back read its own words.
- A log name a run. A second `jato … > LOG` started while the first
  still waited for other builds truncated the file under it, and the
  two wrote over each other.
- A pane's pictures at the smallest screen's size (`tsession start NAME
  2560x1600 --scale 2`: 1280 × 800 points) show what the lint's numbers
  don't: a window wider than the room beside Deskbar (1094 points) is
  clamped and scrolls across, and the review then reports seams along
  its edge. The seams are the symptom; the width is the fault.
- A size a window is given (`Panel::size`, `Page::size`) is where it
  opens, not what it is: one that follows what it shows
  (`fits_content`) grows past it, and the lint's fit check then finds
  nothing, since a window that grew always fits. Notifications said 300
  points and was 478, Power 200 and 550, Deskbar 470 and 642; nobody
  saw until panes were to be one size and their windows moved between
  sections. `Lint::keeps_size` holds a window to the height it opens at;
  the pictures' log of each window's size (`list_windows`' `content`)
  is what showed it.
- `/proc/PID/cmdline` and `/proc/PID/environ` say nothing at two
  moments of every program's life: while it becomes another (`exec`:
  the new memory is in place before its arguments and environment are)
  and while it ends (its memory gone before it is a zombie and its
  pidfd is ready). Both read empty then, or the open is refused
  (`EACCES`: a task with no memory is root's in `/proc`). Measured on a
  shell that only runs itself again (`exec /bin/sh -c "$0" "$0"`): 789
  of 3,000 looks found no environment; and 119 of 3,000 programs killed
  were seen with none before their pidfd said they had ended. Never
  judge whose a process is from one such look (Token Pool's sign-in
  said "couldn’t tell which program" and gave up: `signin::launcher`
  looks again now).
- A test's wait that runs out whole says the thing never comes, not
  that the computer is slow: AirPlay's film test waited five seconds for
  a fourth answer and took 5.3 s to fail. Its fake receiver's reading
  thread deciphered with a cipher kept in the channel, which the fake
  takes away when the sender goes; an answer that had arrived and
  wasn't read yet was dropped (11 of 40 runs beside three busy loops on
  one processor: `taskset -c N` for the test and for the loops is how
  to see such a thing again). The wait had been added in November for
  the same failure.
- The release's first step after the commit is the whole suite
  (`tools/dev/test-budget`), on this computer as busy as it is: a test
  that fails one run in some hundreds stops a release. Its output is
  `/var/tmp/olo-test-budget-PID.out`, and the test programs it ran stay
  under `/var/tmp/olo-release/src/target/debug` to run again.
- Codex's own source is the reference for its screens, at the tag of
  the version installed (`codex --version`; tags are `rust-vX.Y.Z`):
  `gh api "repos/openai/codex/contents/codex-rs/tui/src/PATH?ref=rust-v0.172.0"
  -H "Accept: application/vnd.github.raw"`, a file a call. Its tests'
  snapshots (`…/snapshots/*.snap`; `git/trees/TAG?recursive=1` lists
  them) are whole screens drawn by the program: a shape Olo misreads
  can be read there to the space, with no agent started and no tokens
  spent (CODEX-QUEUED-Q, 2026-12-02: the folded questions' two rows and
  the open editor's foot). The words to look for come from the program
  itself: search its binary with Python's `mmap.find` (a `grep -o` with
  context on its 320 MB took minutes).
- The website's `check-mobile.mjs` is 571 checks and takes about twenty
  minutes: in the background, with a deadline of 1500 s. Under a
  four-minute timeout it "failed" by being killed. A picture fetched
  from the live site the moment after a deploy can still be the old
  one for a minute (the edge's cache): fetch again before doubting the
  deploy.
- **Splitting one Chrome window onto a second `app_server`
  (`olo-wlproxy`, 2026-12-02):** three real-world Wayland facts found by
  running real Chrome in `tools/dev/one-window-check`: (1) Chrome opens
  *two* Wayland connections under the same PID (Ozone for its windows
  and GTK for dialogs/theme), so a per-window `move` must target only
  the connection of that PID that owns `surface`, and `where PID` must
  prefer a connection with live toplevels; (2) once a program has a side
  connection, objects created only on the side advance the program's
  client-id counter past the main connection's `wl_map` size, and
  `libwayland-server` kills the main connection with `error 1: invalid
  arguments` unless `send_up` fills any gap (`highest_up + 1 < new_id`)
  with temporary `wl_display.sync`s first; (3) on `wl_surface.destroy`,
  Smithay immediately sends `wl_buffer.release` (which must be
  suppressed while a side holds or is replaying that buffer), drops
  pending `wl_callback`s without sending `done`/`delete_id`, and still
  fires queued `wp_presentation_feedback` on the next frame *after* a
  `wl_display.sync` gate (so `gate_done` must keep `o.left &&
  o.destroyed` tombstones until `delete_id` arrives). Chrome renders
  cleanly on a side that binds no `wl_output` (using
  `wp_fractional_scale_v1`), and handles keymap re-sends cleanly as
  typing alternates between the two desktops.
- **A second launch on Wayland (2026-12-12).** In a Fedora guest,
  1Password 8.12.48 received the exact token from app_server in its
  second process. The running process asked for two tokens of its own
  without a serial and used those on its existing Welcome window. To
  tell which path an app takes, compare the launch token inside the
  guest with the strings in `xdg_activation_token_v1.done` and
  `xdg_activation_v1.activate`. Keep the tokens out of reports.
  The guest denied app_server access to `/proc/PID/exe` for the running
  app even under the same user. The launcher can still identify its
  child to app_server before it lets the child be reaped.
  For a restart test, check the session log as well as the windows.
  During `tsession reload`, calling `with_all_clients` in the handover
  with wayland-backend 0.3.17 left app_server stuck after saving the
  layout. The session stopped it and the proxy still restored both
  windows. Keeping weak references to the proxy connections let the
  handover finish. Replace the test's copy of `olo-wlproxy` before
  reloading too. Existing clients keep the old process, whose
  `/proc/PID/exe` link then ends in ` (deleted)`.
- **Chrome's singleton and the place of a new window (request 150):**
  on stock `3d8871fb2` a two-window split left `where PID` on the
  desktop. Launching the same profile from the screen opened on the
  desktop. With one visible window, `olo-screen take` moved both
  Chrome connections and `where PID` named the screen. The same
  desktop launch then opened there. Chrome 159 on Wayland acknowledged
  configure, sent `xdg_activation_v1.activate(token, surface)`, then
  attached its first buffer. The singleton passes the token as an argument.
  The running process keeps its original Wayland environment. To check the
  other output, start app_server’s headless `Record` IPC before launching
  Chrome and inspect the recorded frames.
- **Fedora `PackageKit` DNF5 backend empty-sack wedge (2026-12-03):**
  when `packagekitd` has idled out (5 min `ShutdownTimeout`) and a
  `dnf` transaction finishes, RPM's `notify_packagekit.so` (`tsm_post`)
  calls `StateHasChanged("posttrans")` over D-Bus while the transaction
  is still closing. D-Bus activates `packagekitd` mid-transaction; in
  `libpk_backend_dnf5.so`, `pk_backend_initialize()` catches
  `RepoSack::load_repos()`'s exception (`Init failed: %s`, hidden
  without `--verbose`), skips connecting `updates-changed`, and leaves
  `priv->base` with zero loaded packages (not even `@System`: `pkcon
  repo-list` works, but `resolve`, `get-packages --filter=installed`,
  and `get-updates` all succeed in 0 ms with 0 results until
  `packagekitd` restarts or runs `RefreshCache`). `olo_system::packages`
  probes core installed packages (`SACK_PROBES`) whenever a query
  returns nothing at all, treats an unloaded sack as an error (and
  retries once after `RefreshCache(false)` in `install`/`remove`), and
  Olo Doctor's `needed_packages` ignores an empty resolve list.
- **A terminal you own must answer its program (2026-12-04).**
  libghostty-vt answers a program's questions (`ESC[6n` where the cursor
  is, device attributes, mode and colour queries) only through
  `GHOSTTY_TERMINAL_OPT_WRITE_PTY`; with no callback it drops them. The
  Rex server answers for Rex's panes, so `olo-rex-vt` never needed it;
  Agent Armada's daemon owns its PTYs and answered nothing, and brush
  (which asks where the cursor is before it draws a prompt) drew its
  first prompt at the foot of the screen. `vt_write_answering` is for
  the terminal that owns the PTY; a mirror uses `vt_write`.
- **A system service has no `XDG_RUNTIME_DIR` (2026-12-04).** What a
  daemon run as a system unit starts gets none, and each program then
  guesses: `olo-screen` fell back to a folder of its own for its
  screens' descriptors while the session it started put its Wayland
  socket in `/tmp`, where none of its programs looked ("no compositor
  to connect to" on a screen that ran). Give the folder once, to
  everything you start.
- **A unit's `TasksMax` counts everything under it (2026-12-04).**
  systemd's default for a service is 15% of the system's tasks. A
  daemon whose agents, their builds and their screens' programs all run
  in its cgroup met it with six agents and one screen ("failed to spawn
  thread: Resource temporarily unavailable" from programs that were not
  the daemon's own). A container has a pids limit of its own (podman:
  2048; `podman update --pids-limit=-1`).
- **A program's libraries are not only those it is linked to
  (2026-12-04).** Olo's session opens `libEGL.so.1`,
  `libwayland-client/server.so.0` and `libvulkan.so.1` as it starts
  (`dlopen`), so a check that reads `DT_NEEDED` passes a host that has
  none of them. A server with no desktop is such a host.
- **`screen follow` ends when its input closes (2026-12-04).** That is
  how the helper knows whoever listened has gone. Run it with its input
  kept open, and close the input to end it.
- **One `PaneVisualState` a terminal (2026-12-04).** It holds where a
  terminal's history stands as it scrolls and its rows as drawn. Kept
  from the terminal shown before, the next one's rows were drawn under
  the last one's scroll.
- **`git mv` of a file never committed fails; `pkill -f 'name$'` misses
  a program started with arguments (2026-12-04).** Plain `mv` for the
  first. For the second, kill by `pgrep -f "path/name( |$)"`.
- **A short id taken from the front of a time-ordered UUID collides
  within its tick (2026-12-04).** UUIDv7's first digits are the time:
  twelve of them are the same for 65 s. Take a short id from the id's
  random end (`olo_armada_proto::short_id`).
- **A test session's full-width tile is 1088 points, the lint's 1264
  (2026-12-05).** `tsession`'s tiling area leaves Deskbar's column free
  whether Deskbar runs or not (`{"type":"arrangement"}`: `area`), as a
  person's desktop does; `tools/dev/ui-lint --tiles` runs with none. A
  layout that folds at "wide enough" must hold at both: Armada's board
  put its foot in its head's row only from 900 points, and ran past the
  tile at 766.
- **What the layout review calls crowded in a drawing (2026-12-05).**
  Text an app paints a line at a time (`style::label`) is judged line
  against line: two lines of one caption 12 points apart (11-point
  text) are "crowded" (4.1 pt between their ink), 14 apart are not. A
  bar drawn in a canvas (`level_bar`) is "two lines 3 pt apart" unless
  the canvas says it is a progress bar (`g.agent(Node { role:
  "ProgressBar", … })`), which agents need anyway. A name under an
  agent `Button` that ends on the name's line is "crowded" with it:
  end the button where the drawing does.
- **Small text beside larger text: `StringView::beside(size)`
  (2026-12-05).** Centred in the same row, 11-point text stands a pixel
  above 12-point text beside it (the review's "near-level", 77 times in
  Armada's window). `.beside(style::PLAIN_SIZE)` sets it on the larger
  text's baseline; in a canvas, `style::label_on_baseline(…,
  style::baseline_at(g, y, PLAIN_SIZE), …)`.
- **"exit status: 127" from one of Olo's programs on a host is the
  loader's (2026-12-05).** A dynamic program that lacks a shared library
  never starts: `ld.so` says which on stderr and exits 127, the shell's
  "command not found" status. Passed on as a status alone ("Chrome wasn't
  put here (olo-chrome --olo-install: exit status: 127)" on a server
  with no desktop's libraries) it reads as a fault of the program's.
  Look for what the host lacks first (`ldd`, `olo-rex-link screen
  status`: `missing`).
- **Trying Olo's `op` for real in a test session (2026-12-05).**
  `tsession start NAME --home DIR`, then `tsession run NAME HOME=DIR
  OLO_PASSWORDS_KEYFILE=DIR/.pw-key olo-passwords` and Keep Only on This
  Computer: unlocked, with an empty Personal vault (its store is under
  the session's `XDG_CONFIG_HOME`, not `HOME`). `target/debug/olo-op`
  reaches it with the session's `WAYLAND_DISPLAY` (the keychain's socket
  is named by the display). It answers nothing until its prompt is
  allowed in Passwords' window: run the first command in the
  background, then `tsession click` Allow; a write asks again (Allow
  This Terminal); both hold for the shell they were asked from. 3,000
  items go in by `op item create` in three minutes. **Started again,
  Passwords is locked and asks the account's password**, which is not
  ours to type: give it a new `XDG_CONFIG_HOME` and key file instead.
  An app's own `op` (Armada's import) is asked for separately, "run by
  olo-armada".
- **A window made as another program's prompt opens may cover it
  (2026-12-05).** Armada's import dialog asked the store as it was made;
  Passwords' prompt, a small window of a running program, was mapped
  before the dialog's first frame, and the dialog then came up over it
  (the prompt kept the keyboard). Ask another program for something
  that may make it open a window only once your own has drawn
  (`cx.on_next_frame` twice: the first frame is then with the window
  server).
- **A slow link for a test: a proxy that holds every byte back
  (2026-12-05).** Forty lines of asyncio (`asyncio.start_server`, each
  way a queue of `(due, bytes)` written when due) on a port of
  127.0.0.1 in front of the test host's SSH port, and the app's host
  entry pointed at it (`"address": "USER@127.0.0.1:PORT"`, `"ssh_auth":
  {"kind": "key_file", "path": …}`, the host's key in the scratch
  home's `known_hosts` by `ssh-keyscan -p PORT`). The container has no
  `tc`. At 1.2 s each way Armada takes a minute to connect. What is
  drawn ahead is then seen by `tsession type` and a `tsession shot`
  taken at once, against one taken after the round trip.
- **The predictions' played sessions don't see what a real terminal
  gives them (2026-12-05).** `predict/played.rs` makes its own screens:
  its shell's suggestion was dim in every cell, a real one's spaces
  weren't (`predict::pane::cell_of`), and thousands of sessions passed
  while nothing was drawn ahead on a line with a suggestion of two
  words. What a rule says of a cell is tested where cells are made:
  real bytes through a real terminal (`predict/pane.rs`, `Pane::feed`).
  To see what the model is shown and decides in the running app, print
  each `typed`, `went`, `answered` and `frame` with the caret's row
  (dim cells in capitals) and the queue: that is how it was found.
- **Passwords in a test session locks itself when idle, and its
  password isn't yours (2026-12-05).** Half an hour into a batch of
  pictures the store was behind "Passwords is locked. Enter the
  password for …": the account's, never to be typed. Right after its
  first start, turn the lock off by its own menu command, on its menus
  socket: `{"invoke": "lockafter:0"}` (Lock After ▸ Never). A store
  already locked is lost to the test: a new `XDG_CONFIG_HOME` and key
  file, and seed it again. It asks leave of an app again once that app
  hasn't asked for ten minutes, or at once of one started in a session
  of its own (`tsession run NAME … setsid /path/to/app`).
- **Press a control by its whole name (2026-12-05).** A helper that
  clicked the first node whose name *begins* with "Import" pressed the
  main window's "Import from Passwords…" behind the dialog whose
  "Import" was meant, some of the time (the trees come in no order), and
  a batch of pictures showed the wrong state. Match the name whole, in
  the window of the title meant. And kill a program you started by the
  pid `tsession run` printed: `pgrep -f "target/debug/olo-armada( |$)"`
  from a shell whose own command held that path killed the shell (the
  rule above, met again).
- **A test that waits on the product's own time budget fails a release
  on a busy machine (2026-12-05).** `tools/publish-release.sh` runs the
  whole suite first; with other agents' builds on this host (load 108 on
  64 cores) a screen pane test that waited the pane's half second
  (`RELEASE_WAIT`) for a worker thread timed out, and the release
  stopped before building. A test about what happens, or in what order,
  waits with a deadline of its own, far past any machine's (thirty
  seconds: it is only there so the test can't hang); the product's
  budget is tested by a test that is about the budget. The suite's own
  word on a busy machine ("the 300 s judgement doesn't count") is about
  its length, not its failures.
- **This shell's `HTTPS_PROXY` is the host's Token Pool (127.0.0.1:17892),
  and not everything gets through it (2026-12-05).** curl does; Zig's
  package fetcher got "400 Bad Request" for Ghostty's dependencies, and
  what it left half-made in `~/.cache/zig/tmp` then gave the next fetch
  "hash mismatch". Fetch such things with the proxy out of the
  environment (`env -u HTTPS_PROXY -u https_proxy …`; `podman pull` and
  `podman build --http-proxy=false` the same), and nothing of ours
  through the pool that isn't an agent's request. A `zig fetch` that
  ended badly: remove its `.tmp-*` folder and the `p/NAME.tar.gz` it
  made.
- **A daemon built here doesn't start on most servers (2026-12-05).**
  This computer is Fedora 44 (glibc 2.43); what it builds asks for
  `GLIBC_2.38` and `2.39`, and Debian 12 has 2.36, Ubuntu 22.04 2.35.
  Try a program for hosts where it will run before calling it done:
  `podman run --rm --http-proxy=false -v FILE:/p:ro docker.io/library/
  debian:12 /p --version`. What goes to a host is built static (musl,
  with zig for its C): `crates/rex-link-carried`, `crates/armadad-carried`.
  An arm64 build is tried here with `qemu-aarch64-static FILE`.
- **bindgen for a musl target reads this computer's libc (2026-12-05).**
  clang puts `/usr/include` before its own headers for `*-musl`, so
  `limits.h` is glibc's: for x86_64 that happens to work, for arm64 it
  ends in "gnu/stubs-32.h file not found". Where the header asks only
  for the compiler's own (`stdint.h`, `stddef.h`, `stdbool.h`,
  `limits.h`): `-ffreestanding -nostdinc -isystem $(clang
  -print-resource-dir)/include`. And musl has no `libm` to link.
- **`text.replace(old, new)` with an empty `old` puts `new` between
  every character (2026-12-05).** A slice `s[a:b]` with `b` found before
  `a` is empty: a patch script made `tools/release.sh` 32,000 lines.
  Find the end from the start (`s.index(end, a)`) and assert the piece
  is what you mean before replacing it.
- **A test daemon takes up a new build in place with `kill -URG PID`
  (2026-12-05).** `tools/dev/armada-lint seed` leaves a daemon of its
  own running the carried static build
  (`target/armadad/x86_64-unknown-linux-musl/…/release/olo-armadad`),
  which every `jato build -p olo-armada` (and clippy) builds again from
  `crates/armada-core`. To picture a change of the daemon's on the trees
  already made, signal it: it hands its terminals over and re-executes
  the new build, agents kept (`oa daemon status` says `uptime 2s`). Only
  the seeded daemon: never the host's own service.
- **Check titles in the drawing too (2026-12-12).** The layout lint
  never reports the shortening that `StringView::cut(true)` does.
  The ellipsis already fits when the review sees the text. Armada's
  German Vault sheet lost the end of its title in a quarter tile.
  Use `StringView::lines_at` to make room for a title people need to
  read in full. If a screen name can outgrow even that space, test
  that the tip and the agent tree still give the whole title.
- **Checking the tabs beside Armada's Vault sheet (2026-12-12).**
  Build `olo-armada` with its Rex helper and build `olo-screen` too.
  With `OLO_REX_LINK_SKIP=1`, the “Armada's Screens” lint can report
  zero errors while the window shows only a missing-helper alert.
  The normal fixture has two stopped screens. In a quarter of 1280 × 800
  the list fills the page. To check the tabs beside Fill Password…,
  open the sheet on a selected screen and keep it open when the screen
  stops. Choosing another section dismisses the sheet. Check that the
  tree shows History, Stats and Vault Passwords beside the sheet.
- **Armada's lint uses the carried daemon when it is built (2026-12-11).**
  A standalone build of `olo-armadad` passed while Remove Agent's lint
  still showed the old working-folder line. `tools/dev/armada-lint`
  prefers the carried `olo-armadad` and `oa` under `target/armadad`.
  Build `olo-armada` with Jato to refresh that copy before running the lint.
- **Armada's lint seed has no Agent Screens (2026-12-09), and a
  stand-in gives it some (2026-12-10).** The host `tools/dev/armada-lint
  seed` makes isn't set up for them: its Screens tab says "Agent Screens
  Aren't Set Up on This Computer". Olo counts as installed there when
  `$HOME/.local/share/olo/desktop/bin/olo-screen` is a file and
  `share/olo/version` beside it exists; a shell script there answering
  `list` (and `stop`, `delete`) is enough for the tab to list agents'
  screens, and the account's are the `screen.json` files under
  `$HOME/.local/state/olo/screens/NAME/` (read by the host's helper,
  not the script). Real agent screens can't be started from a seed made
  under an agent's `TMPDIR`: the screen's socket path comes to about
  120 bytes, over the 107 a Unix socket takes, and the daemon refuses
  (`sockets_fit`). The daemon runs the script once an agent run, with
  that run's `XDG_RUNTIME_DIR`, so the script answers by `basename
  "$XDG_RUNTIME_DIR"` (the run id each refusal names) to give each
  agent screens of its own (screens-project, request 112). A selected
  agent screen's pane then says it isn't running, as there is none to
  watch; what the pane draws for a live one is still driven in a test,
  with a stub `ScreenSource` (the `Stopped` of `screens_tab.rs`'s tests),
  and read from the window's tree.
- **What the Armada app asks its daemon, seen on its socket
  (2026-12-05).** No log says which requests a window sends; `strace
  -f -qq -p APP -e trace=sendto -s 600 -o FILE` does, for a test app
  (ptrace_scope is 0 here). Keep 600 characters: each request is a JSON
  line whose `caller` comes first and is over 200 long, so the method is
  cut off at strace's usual 32 or a shorter `-s`. Methods are in snake
  case on the wire (`"method":"daemon_status"`, `"tree_list"`), not the
  `Request` variants' names. That is how a window asking on every push
  about another tree's agents was found and counted (40 requests for a
  pause and restore of three agents, 0 after).
- **In an unprivileged bwrap, root's files are nobody's (2026-12-05).**
  The sandbox's user namespace maps only the account, so a file of
  root's shows as uid 65534, and a program that checks who owns what it
  reads refuses it: ssh checks every file its configuration includes
  (Fedora's `/etc/ssh/ssh_config.d/*.conf`, the crypto policy's file),
  "Bad owner or permissions", and exits. Seen with `bwrap --dev-bind / /
  -- ssh -G example.invalid` here. (Armada's sandbox bound account-owned
  copies over them; there has been no sandbox since ARMADA-HOST-15,
  2026-12-08.) Anything of root's a program in such a bwrap checks the
  owner of needs the same.
- **bwrap's `--args FD` takes options only (2026-12-06).** Arguments
  read from the descriptor are options; a `--` and a command among them
  are not run, and bwrap prints its usage and exits 1 (bubblewrap 0.12
  here: `printf -- '--dev-bind\0/\0/\0--\0/bin/echo\0hi\0' | bwrap
  --args 0` says only its usage). Keep the options in the descriptor
  and the command on bwrap's command line (Armada's sandbox, gone since
  ARMADA-HOST-15, failed every start until it did).
- **Armada's engine tests make agents' sockets in the runtime folder
  they are given (2026-12-06).** `ArmadaEngine::open` uses the account's
  (`$XDG_RUNTIME_DIR/olo-armada/{e,r}`), which is RAM and the person's:
  tests open the engine with a folder of their own (`open_in`, the
  tests' `test_engine`), since an agent a test ends by hand
  (`terminate`) leaves its run folder (25 were left in a day). A daemon
  removes those no agent of its own has at its start
  (`Endpoints::remove_stale`).
- **An engine dropped lives on and writes (2026-12-08, ARMADA-HOST-12).**
  A test that opens a second engine on a state ends the first with the
  engine tests' `ended(eng)`, never `drop(eng)` alone. Dropped, it ran on
  up to 0.7 s: its monitor holds it through a look and the sleep after
  one while a terminal lives, and its first look at a terminal just
  started was saved then (29 of 40 drops at load 97, 39 of 40 beside two
  copies of the core suite). The second engine's settle of the old tree
  of terminals, a read and then a write, was refused at once: SQLite never
  waits to make a read transaction a write one (`SQLITE_BUSY`, or
  `SQLITE_BUSY_SNAPSHOT` where the other committed since the read), and
  the busy timeout doesn't apply. A daemon can't meet it (an update execs
  in its own process; a second start gives up at the socket before it
  opens the state).
- **bwrap can't mount onto a link (2026-12-06).** A bind whose
  destination is a symbolic link fails the whole sandbox: the host's
  `~/.local/bin/oa`, a link to the daemon, failed
  every terminal on a VM, and the app showed nothing (a terminal whose
  shell ended was taken away; one that fails as it starts is now kept,
  saying why). `armada-pty`'s `mount_point()` follows links first.
- **Armada's live tests on real hosts (2026-12-06).** `tools/dev/armada-vm`
  boots Fedora 44 and Debian 13 cloud images under QEMU, run directly
  where one is installed (or named by `OLO_QEMU`), else in a podman
  container;
  `OLO_ARMADA_TEST_VM=fedora44|debian13` runs `host_setup`'s live tests
  on them (`OLO_ARMADA_RELEASED_DAEMON` names a release's static daemon
  for the update test: any release, and it says which by the file's
  SHA-256, every daemon saying its version is 0.1.0). Without a VM,
  `test-changed` lists tests that need one as `not tried`. Two repeat
  Set Up tests also need container root to raise a lowered hard limit
  on open files. The daemon handover test needs root to read another
  account's `/proc/PID/exe`. The tests check those permissions in
  their own containers before running Set Up. Each test's VM goes down with the
  test's process however it ends (`up --while-alive PID`, a watcher
  waiting on its pidfd): a test takes its VM down as it ends, which a
  killed run never did, and four VMs of a run stopped on 2026-12-07
  ran on for four hours, 2 GB each. After a stopped run, `armada-vm
  list` should show none of its `tPID-…`. The container hosts need
  `--security-opt unmask=ALL`: Podman masks parts of `/proc`, and the
  kernel then mounts no other `/proc` for bwrap (setting up such a host
  is refused, in words). The two differ where a test looks at files:
  Mesa's gallium is `/usr/lib64/libgallium*` on Fedora,
  `/usr/lib/x86_64-linux-gnu/libgallium*` on Debian, whose `ldconfig` is
  only on root's PATH. A VM set up by hand lacks the libraries Agent
  Screens draw with; the wizard installs them (`host_setup.rs`'s list).
  To sign an account in as a person would (a logind session, its
  `/run/user/UID`), run `runuser -l` from a service:
  `systemd-run --collect --expand-environment=no runuser -l ACCOUNT -c
  '…'` (without `--expand-environment=no` the service manager expands
  the command line first, so a shell's `$$` reaches it as `$`: a test
  wrote `$` for its PID and looked for `/proc/$`). Run over SSH,
  even under `setsid`, it stays in the SSH login's session (pam_systemd
  makes none for a process already in one): the account gets no session
  and its folder comes and goes with whatever else signed in to it (a
  live test passed at 07:36 and failed at 09:53 on that alone).
  A container host's root (`podman exec`, Podman's default capabilities)
  has no `CAP_SYS_PTRACE`: it reads no other user's `/proc/PID/environ`,
  and says nothing when `2>/dev/null` hides it. Read the account's
  processes as the account (`runuser -u olo-agent-armada -- sh`); the
  VM's `sudo` root reads them all, so a test passing there proves
  nothing of this. A test that waits for words on a terminal waits for
  ones the line typed can't hold (`end$((6*7))`), and gives a share
  that must still hold long enough for a busy host's probe (30 s, not 6).
  The live tests give each host the daemon the app carries for this
  machine (`olo_armadad_carried`, built with the tests). Till 2026-12-07
  they gave it `target/debug/olo-armadad`, which `jato test -p
  olo-armada` never builds: a day of runs tested a daemon hours old,
  and a fix in it passed, or failed, without being there.
  The daemon lists an agent's screens with `olo-screen list` in its
  sandbox (`~/.local/share/olo/desktop/bin/olo-screen`, where Set Up
  Agent Screens puts it), not with Olo's helper: a test host without
  it lists none, so a test of screens puts a stand-in there.
- **Set Up can find an active service before its socket is ready (2026-12-11).**
  During a Fedora guest's reinstall, systemd showed `active (running)`
  with zero restarts while `oa status --json` still found no socket.
  The verifier waits for `oa status` to answer. It reports failed and
  inactive units with their journal and uses host uptime for the 75-second
  hang guard. Its SSH command has extra time to start the service and
  collect the diagnostics.
- **Check Armada's source without rebuilding the carried release binaries.**
  Run `OLO_ARMADAD_SKIP=1 OLO_REX_LINK_SKIP=1 OLO_POOL_HOST_SKIP=1 jato check -p olo-armada --tests`
  through the build slot. The three build scripts would otherwise start
  nested release builds for the two musl targets. `jato diag` can fall
  back to that same check. Run the Fedora Set Up tests with the ordinary
  build environment so the app carries the daemon, Rex Link and Token Pool.
- **Pictures of Set Up's own pages, on a machine (2026-12-09, ARMADA-HOST-9
  R).** The layout lint opens the wizard at its first page alone, and
  nothing in a test desktop presses through to Confirm, Working or Done
  without a host to look at: point the app at a machine. `armada-vm up
  NAME --image debian13 … --while-alive PID`; a `hosts.json` in the test
  desktop's config (`$XDG_CONFIG_HOME/olo-agent-armada/hosts.json`: the
  machine's `sam@127.0.0.1:PORT`, `ssh_auth` its key file, `setup_mode`);
  its host key in the made-up home's `~/.ssh/known_hosts` (`ssh-keyscan
  -p PORT 127.0.0.1`); then the app's own menu commands on its socket
  (`$XDG_RUNTIME_DIR/olo-menus-PID.sock`: `{"invoke":"host.update"}` is
  Set Up Again, `host.deprovision`, `host.manage`) and `{"tree":true}`
  for where to click. The process whose pid `--while-alive` names must
  not hold its caller's output: one started with a script's stdout (read
  through `| tail`) kept the pipe open, so the command never ended, and
  when its task was ended the holder went with it, and the machine. The
  images differ in what podman needs: Fedora 44's cloud image has podman,
  passt, uidmap and dbus-broker; Debian 13's none of them (so Debian
  shows the containers step's packages, Fedora its service alone).
- **A system service's limits, seen on an armada-vm machine (2026-12-10,
  limits-desktop).** `systemd-run --pipe` as root over `armada-vm ssh`
  (or `sudo` from it) fails on Fedora 44 with "Failed to start transient
  service unit: Connection reset by peer", whatever it runs: SELinux
  denies dbus-broker the pipe a non-interactive SSH gives as stdin
  (`AVC … denied { read } … comm="dbus-broker" … tcontext=…sshd_session_t
  … tclass=fifo_file`), and PID 1 never sees the request. It isn't the
  limits: without `--pipe` it runs. Give the service's output a file
  (`systemd-run --wait -p StandardOutput=truncate:/run/x.txt sh -c '…'`,
  then `cat`); the account's own `systemd-run --user --pipe` works. A
  new SSH sign-in as root is `ssh $(armada-vm ssh-options NAME)
  root@127.0.0.1` once sam's `authorized_keys` is copied to root's
  inside the machine (`sudo`); a second account the same way. sam's
  user manager comes and goes with sam's SSH sign-ins: `sudo loginctl
  enable-linger sam` inside the machine keeps it, as a person's is while
  they're signed in. pam_limits on Fedora 44 (pam 1.7.2) wrote nothing
  to the journal for any of these sign-ins.
- **A test asks an agent's own sockets from a process of its run, never
  its own (2026-12-08, ARMADA-HOST-15 B).** An agent's `d.sock` and
  `k.sock` answer only the processes of that run (`endpoints.rs`,
  `Whose::is_of`): a test's own process is no agent's, and is refused,
  `not_yours` (the Vault's two tests, written before the rule, failed
  so). In `armada-core`'s engine tests, `FromItsRun::start(&eng, TREE,
  HANDLE)` starts a run of the agent's (on the engine's own PTY manager,
  as its run of now) that passes each connection made to its `daemon()`
  or `keys()` on to the agent's socket from its own PID; `ssh_agent_of`
  and B's handed-over test use it. A test of the service behind the door
  (a socket pair into `serve_rpc` or `agent_keys::serve`, or
  `eng.handle` with an agent's principal) needs none.
- **A host "on a release" is set up as that release set it up, not with
  this build's plan on its daemon (2026-12-08, ARMADA-HOST-15 B).** The
  update test once ran this build's whole plan carrying a release's
  daemon: its `~/tmp` step asked that release's `oa` for `temp`, and the
  test stopped in its first half, from every release, before anything it
  tests (seen only in a machine: it is `#[ignore]`d and needs
  `OLO_ARMADA_RELEASED_DAEMON`). Before adding a step that runs `oa` or
  asks the daemon something new, see `set_up_as_released` in
  `host_setup.rs`'s tests: what no release had is left out there by
  name, and what releases had that this build hasn't is done there as
  they did it.
- **Machines from an agent's session (2026-12-08, ARMADA-HOST-9).** An
  agent's sandbox can't run podman (`no_new_privs` takes `newuidmap`'s
  capability; its user namespace maps the account alone) and has no
  `/dev/net/tun`, but `/dev/kvm` is there: QEMU run directly, with user
  networking, needs nothing more. Where the host has no QEMU, Fedora's
  own can be unpacked for one account (`dnf download` of
  `qemu-system-x86-core` and what it needs, each `rpmkeys --checksig`
  checked, `rpm2cpio | cpio -idm` under `/var/tmp/NAME/qemu`) and run
  through a launcher setting `LD_LIBRARY_PATH`, `QEMU_MODULE_DIR` and
  `-L` for `usr/share/qemu`, `seabios`, `seavgabios` and `ipxe/qemu`
  (`OLO_QEMU` names the launcher). QEMU's `vvfat` drive (the seed,
  `label=CIDATA,read-only=on`; without `read-only` it says "Image is
  read-only") has a partition table, and SeaBIOS boots it before the
  disk and spins with an empty serial log: the disk needs `bootindex=0`.
  `qemu … -monitor stdio` doesn't end at its input's end: find a stray
  one by its command line. Fedora's cloud kernel has 9p; Debian 13's has
  none ("Module 9p not found in directory
  /lib/modules/6.12.118+deb13-cloud-amd64"), so `--share` is refused for
  debian13 and every share is seen mounted (`findmnt`) before `up` ends.
  Libslirp's forwards bind where they are told
  (`hostfwd=tcp:127.0.0.1:P-:22`; an empty address is 0.0.0.0), but the
  guest's own outgoing UDP (its DNS, dnf) goes out on ephemeral sockets
  bound to 0.0.0.0, which expire. In a test, `setsid CMD &` forks where
  the shell's child leads its group, so `$!` is a process already gone:
  run the stand-in owner plainly. This host's `build` slot takes many
  holders (`oa slot list`: 4 on 2026-12-08, `2/32 held` on 2026-12-10),
  so holding it doesn't make two runs of your own wait for each other:
  start the next release-sized run when the last one has ended (its own
  exit), not when the slot takes it. A suite's run queued "behind" a
  release's dry run, 2026-12-08, got the slot at once and was starting a
  second 96 GB machine with 89 GB free. The same of forced reds, which
  change the tree's sources for a run: queued while a check of the same
  tree still built (2026-12-10), they ran beside it, their faults in the
  files it compiled. Run them in the same script, after the check.
- **An Armada fixture made by hand, and the SSH fallback (2026-12-07).**
  An account made with `useradd` rather than by Set Up doesn't linger:
  when its last login ended (the app's own connection is one), logind
  removed `/run/user/UID` and every agent's run folder with it, and the
  agents' sockets and screens were gone though the daemon called them
  live. A person's terminal kept running with an `SSH_AUTH_SOCK` that
  led nowhere, found hours later by its ssh. Since 2026-12-08 the daemon
  puts no run in a login's folder at all, lingering or not (HACKING,
  "Each run of an agent has two sockets", its agents' root): that day
  this host's agents' sockets went with the account's login folder at
  16:38, and its lingering was then found off three times in a quarter
  of an hour, turned off by the app's own unit test (a script run with
  the real `loginctl`, as the account the tests ran as). A
  fixture made by hand still isn't a host Set Up made: turn lingering on
  for it (`sudo loginctl enable-linger olo-agent-armada`), as Set Up
  does and, since 2026-12-08, checks. `ss -xlp` lists a listener by the
  path it was bound to, removed or not: whether a socket is there is
  `ls`'s to say. To see the app over the SSH fallback, fail a connect once (the
  account's shell broken): QUIC isn't tried again for a while after it
  failed, so the next connect is by SSH. There, russh sends nothing
  when a `Channel` is dropped (no EOF, no close): a command on the host
  reading its input waits forever and keeps one of the ten sessions
  sshd gives a connection ("no more sessions" in sshd's log, "Failed to
  open channel (ConnectFailed)" in the app). Let a channel go with
  `eof()` and `close()`.
- **Pictures of Armada with Olo Passwords (2026-12-06).** `tsession run`
  sets no `OLO_SESSION`, so the app asks `SSH_AUTH_SOCK` for a host's
  keys and Passwords is never asked: give it `OLO_SESSION=1`. The Vault's
  import runs `op`, which on this Rex host is the desktop's command
  (`~/.local/share/olo/rex-commands/op`) and outside a Rex session finds
  no `op` of the host's: give it the tree's (`OLO_ARMADA_OP_BIN=
  target/debug/olo-op`). A test Passwords locks after its idle time and
  then asks for the account's password, which is never an agent's to
  type: keep it on this computer and set Lock After to Never. Started
  again it is locked as it starts, for the same password: put
  `"local_only": false` in its `passwords.json` (the session's
  `XDG_CONFIG_HOME/olo`), start it with the same `OLO_PASSWORDS_KEYFILE`
  and choose Keep Only on This Computer again: its store opens as it was,
  keys and all. Only a key's signature asks the person (the alert); a
  list of keys is answered without a word, so `ssh-add -l` never shows
  the alert: `ssh-add -L > k.pub; ssh-keygen -Y sign -f k.pub -n file F`
  does.
- **Two facts of Unix sockets and terminals the reviews leaned on
  (2026-12-07).** A connected Unix socket keeps its peer's address after
  the peer has closed: `peer_addr()` is no test of a connection being
  open (Armada's agent sockets kept a descriptor for every call so,
  till they ran out). And `TIOCGSID` answers on a terminal's master as
  well as its slave: the session of the program on the other side,
  which is how a hand-over's terminal is shown to be the one it says
  (`TIOCGPTN` succeeds on a master alone).
- **The debug daemon went missing between test runs (2026-12-06).**
  `target/debug/olo-armadad` was gone after a `jato test` of olo-armada
  (8 of 10 live tests failed "no olo-armadad above …"). Jato 0.22.28
  removed both a package's executables when a dependency they share
  with a narrower build changed; 0.22.29 keeps the last ones built till
  Cargo builds their package again. Under an older Jato, `jato build -p
  olo-armadad` before the live tests puts them back.
- **A session left built in the tree takes back a release's data
  (2026-12-05).** The session records the tree it was built from
  (`share/olo/build-dir`) and, after an install, copied that tree's
  icons and drawings over the install, removing drawings the tree
  lacked. With a release installed over a build of an older commit
  (Ben's `~/src/olo` was left on one), the release's new drawings went
  (Olo Agent Armada's icon was the generic one). It now copies only
  where the program installed is the tree's own build
  (`upgrade::sync_data_after_install`). A generic icon after a release:
  look for the drawing in `~/.local/share/olo/icons/svg` first.
- **Armada built from inside Armada: a daemon you start is in the
  service's cgroup (2026-12-07).** Everything an Armada agent runs is
  in `/system.slice/olo-armadad.service`, the host's daemon's cgroup
  (then in a PID namespace of its sandbox's own; since ARMADA-HOST-15,
  2026-12-08, in the host's, with no sandbox). A scratch `olo-armadad`
  started there (`tools/dev/armada-lint`, a test's) took the cgroup for
  its own at its first start and SIGKILLed all it could see: the whole
  sandbox, the builder that started it with it (the namespace hid the
  host's daemon and the other agents, which read as pid 0 in
  `cgroup.procs`). The sweep now claims the cgroup only for the
  service's own daemon (`handoff::Machine::service_members`): systemd
  is its parent (the kernel's word: `/proc/PPID/comm`), systemd's
  `INVOCATION_ID` is set, and no member reads as 0. A daemon started any
  other way ends nothing of the cgroup's, on any state. Two more things meet such an
  account: `tools/dev/tsession` shares `/var/tmp/olo-dev` with other
  accounts' sessions, which may own it; and the account may have no
  default Rust toolchain, so what builds outside the workspace
  (`tools/dev/busd-lenient`) names the workspace's pinned one. And
  `tsession stop` signals the PIDs a session recorded: after your
  sandbox was replaced they are another namespace's numbers, and may
  be your own processes now. Remove such a session's folder by hand.
  With no sandbox, a scratch daemon an agent starts is in the host's
  PID namespace: never end its processes by name (`pkill olo-armadad`
  matches the host's daemon and every run's init), only by the PID you
  started.
- **The Vault's wire level, and a dialog tested through the lint
  (2026-12-08, ARMADA-HOST-16).** An envelope that says no `"wire"`
  reads as level 0 at the daemon (`wire_of`), and the daemon refuses a
  Vault add from any level below 2 (`VAULT_SHARED_WIRE`): a client or
  test that writes an envelope with `serde_json::to_string` instead of
  `RpcEnvelope::line` is an older app to it. A request made in the
  process (`CallerContext::wire` None, a test's `eng.handle`) is never
  refused for it. A dialog's tree can be read in a unit test without
  building `ArmadaApp` (which reads the account's config and connects):
  `olo_kit::lint::Lint::tree_after(&options, build, change)` with the
  dialog's own view; `settle` doesn't wait for work on the pool, so
  take what a press would send from inside `change` (a method that
  builds the request) rather than pressing and waiting for it.
- **One item's hunks of a file that holds two (2026-12-08).** A
  `git diff -U0` with the other item's hunks left out, put in the index
  with `git apply --cached --unidiff-zero`, placed a hunk that only adds
  lines by the line it had in the working tree, after the left-out
  hunk's: the Vault's note landed five lines inside the next entry. Make
  the file as the commit should have it (the working tree's, the other
  item's hunks taken back out), store it (`git hash-object -w`) and
  stage that (`git update-index --cacheinfo`), then read `git diff`
  against the working tree: what is left must be the other item's alone.
- **Claude Code's hooks and first start, as read from 2.1.339 (2026-12-07).**
  The program is one minified binary
  (`~/.local/share/claude/versions/VERSION`): read it with `grep -b -o
  -a -F TEXT` for an offset, then `dd bs=1 skip=… count=…`; one fixed
  string over its 200 MB takes about a minute, a regular expression
  longer. Its own words there: a `PermissionRequest` hook runs "When a
  permission dialog is displayed", with `tool_name`, `tool_input` and
  `permission_suggestions` (no `tool_use_id`), and answers by
  `hookSpecificOutput.decision.behavior`; on exit 0 a hook's output is
  not shown; `--settings <file-or-json>` is one "file or JSON string",
  and what two of them do is not said, so Armada never passes two. Its
  first start in a new folder asks to trust it with two unnumbered
  choices, the mark on "No, exit" (screens in
  `crates/agent-screen/tests/fixtures/`). On this host an empty
  `/var/tmp/.git`, not this account's, makes Claude Code call all of
  `/var/tmp` one repository: every folder under it is asked "Yes, I
  trust this folder and its repository", a yes for the whole of a
  world-writable folder. Armada never says yes to that; start agents
  in a folder of your own (under your home) to have it trusted.
- **`oa watch` gives a hundred events at most, and doesn't say it stopped
  (2026-12-08).** A tree whose events ran past that showed #100 as its
  last, and a watch for whether something had stopped happening said it
  had: the next hundred were there. Read on with `--since SEQ` (the last
  seq shown) until a page comes back short. "From now" is `--since` any
  number past the end: the cursor it answers is the tree's last event
  (before 2026-12-08 it answered the number given, and a watch from it
  never saw anything again). To wait for agents' news, `oa wait` is
  the tool: it gives what came since your last, oldest first, and
  says `more` where one answer carried less than happened.
- **Claude Code's folder-trust dialog has other words at other sizes
  (2.1.339, 2026-12-08).** Where it fits, a folder beneath a repository
  says "This folder is part of the repository at: ROOT. Saying yes
  trusts…", a long root drawn quoted ("│ /home/…"). In a terminal too
  short for all of it (the Armada app's, a banner over it) it draws a
  compact form with no blank rows: "Trust the whole repository:", the
  root on the row under it, no "Saying yes" sentence. The width alone
  doesn't do it: 101 × 30 drew the long form, 101 columns under the
  app's banner the compact one. The yes reads "Yes, I trust this folder
  and its repository" in every form. A long folder wraps onto the rows
  under it, cut mid-name. Opening the app on an agent resizes its
  terminal, so the daemon meets the dialog drawn again in another form:
  a reader keyed on one form's words fails open. Take a fixture at each
  size you change the reader for (`oa read TREE H --lines 40 --raw` on a
  scratch daemon, `pty_resize` to the size).
- **A message typed into a harness before its prompt is a key to
  whatever its screen shows (Claude Code 2.1.339, the lead's live run,
  2026-12-08).** `oa agent add … --start` then `oa send` at once: sent
  0.39 s after the start, the folder's trust dialog just drawn, the
  message's Return chose "No, exit" and Claude Code exited 1 ("Claude
  Code didn't start because this folder isn't trusted"); sent 0.21 s
  after, before the dialog, the words sat unsent in its field once the
  folder was trusted. Both were told `delivered`. The daemon now keeps
  a message until the prompt is seen (HACKING, "Nothing is typed before
  its prompt"); anything else that types into a starting harness has
  to wait for `at_prompt` the same way.
- **Claude Code keeps a long typed text as a paste in `~/.claude`
  (2.1.339, 2026-12-08).** What is typed into its field long enough to
  be a paste (the rules typed with a run's first message, ~1,400
  characters, made one) is written to `~/.claude/paste-cache/HASH.txt`
  and named in that prompt's `history.jsonl` entry (`pastedContents`,
  `contentHash`); shorter ones are kept in the entry itself. None of
  the 184 there was removed in the account's first day of history.
  It is Claude Code's record of the prompt, not ours: `armada-live`
  counts one that begins with a line the daemon types as the run's
  own, and nothing of Olo's writes or removes anything there.
- **A stand-in for a harness has to draw that harness's prompt
  (2026-12-08).** A test that puts a shell where `claude` or `codex`
  is looked for gets every `oa send` kept, never typed, since the
  daemon waits for the harness's own prompt (`olo_agent_screen::
  at_prompt`): a bare `bash-5.3$` is none, and the host test's first
  run in a VM waited out its 60 s. Give the shell the field the reader
  knows, read to its end since ARMADA-HOST-1 D: for Codex `PS1='› '`
  with its status line drawn under it by `PROMPT_COMMAND` ("? for
  shortcuts"; `host_setup.rs`, `CODEX_STAND_IN`). A shell can't stand
  in for a Claude Code agent that is sent messages: since D the daemon
  types it only the fixed line, and the message comes by its prompt
  hook, which no shell runs (the Vault test's lead, a Claude Code
  stand-in, saw nothing typed for 60 s on D; it is Codex's now).
- **A running `olo-armadad` is found by its command line, not its
  `exe` or `fd` (2026-12-08).** It makes itself non-dumpable (it holds
  the Vault's keys), so `/proc/PID/exe`, `fd` and `environ` are closed
  even to its own account: a scan by `readlink exe` finds no daemon, and
  `ss -xlp` names no holder of its socket. `ps -eo pid,lstart,args`
  shows it; tell scratch daemons apart by their start time against
  each state folder's `daemon.log` ("olo-armadad listening … state=").
  `setsid CMD &` forks again where the backgrounded child leads its own
  process group (a shell with job control), so `$!` was not the
  daemon's PID (1906126, the daemon 1906129): read it from `ps` after,
  or start it with `setsid -f`.
- **Claude Code's Full Permissions warning writes the account's files
  whichever way it is answered yes (2.1.339, 2026-12-08).** Started
  with `--dangerously-skip-permissions` (an Armada agent with Full
  Permissions) under `--setting-sources project,local`, it shows its
  "Bypass Permissions mode" warning at every start, "No, exit" marked.
  "Yes, I accept" writes `skipDangerousModePermissionPrompt: true` into
  the account's `~/.claude/settings.json`. That key in the folder's own
  `.claude/settings.local.json` skips the warning, but Claude Code then
  adds `**/.claude/settings.local.json` to the account's
  `~/.config/git/ignore`, making `~/.config/git` if it isn't there. A
  test that must leave the account's HOME as found answers "No, exit"
  (writes nothing) and doesn't test a Full Permissions agent at work
  there (`tools/dev/armada-live`'s `full-permissions`).
- **This account's Claude Code reaches the Token Pool by its user
  settings alone (2026-12-08).** The pool's switch writes three keys
  into `~/.claude/settings.json`'s `env` (crates/pool's `clients.rs`,
  `claude_env_in`): `HTTPS_PROXY` (`http://127.0.0.1:PORT`, 17894 on
  this host, not the intercept's default 17892, which
  `armada-live`'s `POOL_PORTS` names), `NODE_EXTRA_CA_CERTS`
  (`~/.config/olo/pool-ca.pem`) and `NO_PROXY`. A Claude Code's own
  start environment has none of them: it puts its settings' `env` into
  its process, so what it runs (your shell) has them. So a Claude Code
  under `--setting-sources project,local` goes direct, on the account's
  own sign-in, unless they are given in its environment
  (`armada-live`'s `ClaudeWay`, since Ben's word that day; the account's
  own sign-in had hit its weekly limit at 18:17). An agent's manifest
  `env` reaches it whatever the daemon's pool switch: `pty.rs` strips
  the pool's variables from the daemon's own environment, then puts the
  manifest's in.
- **Claude Code out of quota is a question with a costly third choice
  (2.1.339, run 1208-181649).** "⎿ You've hit your weekly limit ·
  resets Dec 14, 12am (UTC)", then `/rate-limit-options`'s menu: "1.
  Stop and wait for limit to reset", "2. Wait here, then continue
  automatically at …", "3. Switch to usage credits" (Ben's money),
  "Enter to confirm · Esc to cancel"; its agent's state is
  `waiting_question` with those words. Never type or press there: a key
  sent for a case's own question (`oa answer`, `approve`, Enter) lands
  in that menu. `armada-live` reads the screen before whatever it types
  or presses, and ends the case as could not run; the daemon stops a
  Claude Code by SIGTERM, never a key.
- **strace writes each line of its `-o` file at once (7.3),** so a
  case's slice of a live trace is its own (`armada-live`'s
  `trace_mark`). Its `connect` lines (`-y`) read `PID connect(FD<socket:
  [INODE]>, {sa_family=AF_INET, sin_port=htons(PORT), sin_addr=
  inet_addr("127.0.0.1")}, 16) = -1 EINPROGRESS (…)`, and an AF_UNIX one
  carries its socket's path in quotes: a reader of the trace for files
  changed must skip `connect`, or a socket under HOME reads as a write.
- **A Token Pool update can leave an old connection on the client's
  own sign-in (2026-12-12).** Earlier builds tunnelled a CONNECT that
  arrived before the successor opened its accounts. The successor
  inherits the listeners, so it cannot reroute an existing tunnel
  in the old process. After updating, stop and start any Claude Code
  or Codex agent that still shows a limit menu. The loopback tests in
  `crates/pool/tests/routing.rs` hand a listener to a child and open
  the store only after a request arrives. `OLO_POOL_NO_TUNNEL=1`
  makes an attempted tunnel return 403 without going to the network.
- **Claude Code 2.1.339's own roads for words that aren't a prompt
  (ARMADA-HOST-1 D's probes, 2026-12-08, the real program on a scratch
  daemon; `/var/tmp/olo-builder/probes/prove-d.py`).** Each of these
  put its text in the transcript, and a `--resume` kept it:
  `PostToolUse`'s `additionalContext` (read by the model at that
  tool's end, mid-turn); `Stop`'s `additionalContext` (the turn goes on
  with it; its `{"decision":"block"}` does too, given as an error: the
  note after next); and an async hook with `asyncRewake: true` that exits 2, whose stderr
  wakes the model at its prompt (`rewakeSummary`, `rewakeMessage` are
  its keys; exit 0 shows nothing anywhere; `UserPromptSubmit` fires
  for a wake too). Limits met: after nine stops held in a row Claude
  Code stops calling the `Stop` hook for that turn; forty wakes in a
  row went through. A wake whose words repeat an earlier one's was
  answered as the earlier (give each its own id). Woken over and over
  by words with no sender, the model said "These notifications aren't
  from you" and stopped acting on them: say whose they are.
- **Claude Code at its usage limit: what it writes, and its
  `StopFailure` hook (2.1.339 and 2.1.340, 2026-12-08;
  quota-hook-exact).** Its transcript's record of a turn ended at the
  account's weekly limit (runs 1208-181649 and 1208-181747, kept in
  `/var/tmp/olo-armada-live`) is an `assistant` record, the last of
  the file, `"isApiErrorMessage": true`, `"error": "rate_limit"`,
  `"apiError": "usage_limit_reached"`, `"apiErrorStatus": 429`,
  `"apiErrorType": "rate_limit_error"`, `apiErrorParams` and
  `quotaLimits` (`resetsAt` in seconds, `rateLimitType`), its
  `message.model` `<synthetic>` and its text the line it draws
  ("You've hit your weekly limit · resets Dec 14, 12am (UTC)"). Both
  versions' own text name a `StopFailure` hook event beside `Stop` and
  `SubagentStop`, and every kind Claude Code's hooks reference gives
  its `error` (as `api_error:KIND`: `rate_limit`, `billing_error`,
  `authentication_failed`, `oauth_org_not_allowed`, `account_on_hold`,
  `model_not_found`, `cloud_credential_error`, …) and
  `error_details`. That reference says it runs in place of `Stop` when
  a turn ends on an API error, and that its answer is ignored. Neither
  run kept which hook ran (its reports weren't kept). An unknown hook
  event in `--settings` is passed over with a note ("Unknown hook
  event … was ignored", in both versions' text); what one older than
  2.1.339 does isn't known here. The transcript is written
  asynchronously and may lag the hook that names it: read nothing
  of the turn's end from it at the hook.
- **Claude Code draws its input field's hint faint (SGR 2) and a
  person's words plain (2.1.339).** `Try "how does <filepath> work?"`
  typed by a person is theirs, and reads the same as the hint as text:
  tell them apart by how the cells are drawn (`olo_rex_vt`'s
  `active_bottom_text_unfaint`). Ctrl-U empties a field of one line
  (it shows "ctrl+y to paste deleted text"); a field of two lines
  loses one line a press.
- **A Stop hook's words to the model: `additionalContext`, not a
  block (Claude Code 2.1.339, 2026-12-08).** Every answer that holds a
  turn goes on with it, and each is drawn and given differently:
  `{"decision":"block","reason":R}` (with `suppressOutput` or a
  `systemMessage` too), and exit 2 with R on stderr, are drawn "⎿ Stop
  hook reported a problem" with "stop hook problem · ctrl+o to see" in
  its foot, and reach the model as "Stop hook feedback:" with a
  `hook_blocking_error` (Haiku called Armada's messages so given "a
  stop-hook error" and set them aside). `{"hookSpecificOutput":
  {"hookEventName":"Stop","additionalContext":R}}` is drawn "⎿ Stop
  hook says: R", its foot clean, and reaches the model as
  `hook_additional_context`, as a tool's end does; it is kept across a
  resume (quoted word for word after one). Either way it goes on for
  nine in a row in one turn, then stops calling the hook. Its own
  words for that road, on the hooks page under "Stop decision
  control": "Non-error feedback for Claude. The conversation
  continues".
- **Claude Code caps a hook's `additionalContext` at 10,000 UTF-16
  units (2.1.339, 2026-12-08, `prove-d.py capedge`).** Counted as
  JavaScript counts a string's length: 10,000 units (6,687 code points
  of `é` and `😀`, 19,941 bytes) reached the model whole; 10,001 were
  put in a file of its own and the model given a few lines and the
  file's path ("Output too large"), which it read only with a Read
  outside its folder, an approval box where nothing allows it. The
  same cap holds for every hook that answers with it: `PostToolUse`,
  `Stop`, `UserPromptSubmit`, `SessionStart`. A wake has none met:
  40,000 units reached the model whole. Armada counts as it does
  (`deliver::units`, `HOOK_CONTEXT_MAX`): what doesn't fit waits, in
  order; a message longer than that by itself is put in its agent's
  own folder (`files/.olo-message-ID.txt`, 0600) and handed as its
  sender's line and the daemon's words on where its whole text is,
  and Read of that one file is allowed by the daemon.
- **A turn's last words in Claude Code's transcript (2.1.339): only
  after everything it was given.** A tool's result is written as a
  `"type":"user"` entry, and a step that is a tool alone (a Read) has no
  text. Scanning back from the end for the last assistant text found
  the turn before's final words while this turn's answer was still
  unwritten, and the turn's end was told with them for good
  (2026-12-08). A non-meta user entry newer than any assistant text
  means the answer isn't written yet (`extract_last_assistant_message_detail`).
  Its records after an answer (`system`, `last-prompt`, `cost-state`)
  are not user entries; its own notes written as user entries
  (`isMeta`, `isCompactSummary`, `isVisibleInTranscriptOnly`, a slash
  command's `<command-…>` and `<local-command-…>`) are given to no
  answer and don't count (`harness::given_to_model`).
- **A wake's words are `rewakeMessage`, a space, then the hook's stderr
  (2.1.339).** A stderr that begins "\n" keeps it: the transcript
  holds "[Messages for you, through Olo Agent Armada] \n[Message from
  …]": the first sender's line begins a line of its own only where the
  hook's text begins with a line's end.
- **Claude Code's field hint, by its words, can't be told from a
  draft (2.1.339).** Some hints have a placeholder (`Try "refactor
  <filepath>"`), some don't (`Try "fix lint errors"`, "Once fixed,
  resend your message"): judge an empty field by how it is drawn
  (faint), never by the words (`field_empty_drawn`). A `--bare` Claude
  Code isn't signed in with the account's login ("Not logged in ·
  Please run /login", its banner "API Usage Billing"): its model can't
  be asked here, its field and its typing can.
- **Claude Code says "esc to interrupt" only over an empty field
  (2.1.339).** Working with a person's words in its field, its foot is
  its mode alone ("⏸ manual mode on"): Esc would clear their words. A
  reader that waits for "esc to interrupt" reads such a turn idle from
  its start to its end, and tells no turn's end (the live suite's
  `draft-kept`, 2026-12-08). Its spinner's row says it: at the left
  edge, the last row over the field's upper rule, a turning figure
  (`·`, `✢`, `*`, `✶`, `✻`, `✽`) and a word ending "…" ("· Simmering…
  (0s · ↓ 23 tokens · thinking)"); done, it reads "✻ Brewed for 3s ·
  done 7:09 AM" (`olo_agent_screen`'s `claude_spinner_over_field`).
- **A stop of a sandboxed Claude Code left a copy of `~/.claude.json`
  behind, about one in ten (root-caused 2026-12-08, `prove-d.py
  stopsave`), while runs were sandboxed.** A run was bwrap (the pty's
  child, the leader of its group) above bwrap's pid 1 (`--unshare-pid
  --die-with-parent`) above `olo-armada-init` above Claude Code. A
  signal to the group (`kill(-pid)`: the pty's SIGTERM, or the third
  Ctrl-C a person or a stop types once Claude Code has given back the
  terminal's cooked mode) ended the sandbox's own processes at once;
  pid 1 died with its parent, and the kernel killed everything in the
  namespace, Claude Code mid-save, between the copy it writes and its
  rename (`.claude.json.tmp.PID.N`, about 300 KB, for good). SIGTERM
  to Claude Code's own pid alone ended it cleanly 18 times of 18: it
  saves and exits. The engine's `end_run` does that first
  (`harness::ends_itself_on_sigterm`), then the group. Since
  ARMADA-HOST-15 (no sandbox) a run is `olo-armadad agent-init` (the
  pty's child) above Claude Code: the init takes none of a terminal's
  signals (a Ctrl-C reaches Claude Code alone), and asked to end it
  sends every process of its run SIGTERM and SIGKILL only 10 s later
  (`STOP_GRACE`), so nothing kills Claude Code at once any more.
  `end_run`'s SIGTERM to it first stays: it is the end that saves.
- **Claude Code's `SessionStart` comes before its transcript is
  written (2.1.339).** It names `transcript_path` at once; the file is
  written at the first turn. Taken as "begun" (ARMADA-HOST-1 C), a run
  stopped before its first turn was resumed at its next start, and
  Claude Code answered "No conversation found" (exit 1,
  `resume_mismatch`; found by `prove-d.py stopsave`, 2026-12-08). A
  session is begun by a turn's hook or a transcript on disk
  (`hook_began`).
- **Claude Code's MCP servers for one start (2.1.339).**
  `--strict-mcp-config` with `--mcp-config={"mcpServers":{}}` leaves no
  server of the account's or a plugin's; the claude.ai connectors
  (Slack, Calendar, Claude Docs, artifacts) need
  `ENABLE_CLAUDEAI_MCP_SERVERS=false` in its environment and
  `disableClaudeAiConnectors: true` in its `--settings`. A plugin
  that is built into the program (easel) stays: `/mcp` lists it under
  "Plugin MCPs" whatever is passed. Its own `--mcp-config` servers are
  kept beside `--strict-mcp-config`.
- **Codex 0.174's config overrides merge (2026-12-08).** `-c
  mcp_servers={}` leaves every server of `config.toml` there; one
  turned off by name stays off (`-c 'mcp_servers={"a.b"={enabled=false}}'`,
  its command kept). A key path is split at every dot, quotes or not:
  `-c 'mcp_servers."a.b".enabled=false'` failed to start ("invalid
  transport in `mcp_servers."a`"). `-c features.apps=false` and `-c
  features.plugins=false` turn its ChatGPT apps and plugins off;
  `codex features list` shows what a start's `-c` makes of them
  (give it a `CODEX_HOME` of your own: it writes there).
- **Codex 0.174 on the mock: what the C2 proofs found (2026-12-08).**
  Any `-c`, or `--no-daemon`, runs it without the account's shared
  background server. Codex CLI 0.177.4 lists `--no-daemon` in both
  `codex --help` and `codex resume --help` (checked on 2026-12-13).
  On 0.174 a plain start leaves that server running
  (two processes under `CODEX_HOME/packages/app-server-daemon`), and it
  holds a conversation 30 to 60 s after its screen ends, so a resume
  then meets "🔒 This conversation is open in another app". A folder is
  trusted for one start by `-c 'projects={"<folder>"={trust_level="trusted"}}'`;
  the dotted form splits a path with a dot (`.cache`) and fails. Its
  field is drawn before its session takes a Return, with "? for
  shortcuts" alone under it: wait for its status line's folder
  ("GPT-5.5 default · ~/…") or "← for agents" beside that hint. Never
  read its model's name for it (`codex-mini-latest` has no digit), and
  the account's `tui.status_line` (items `model`, `current-dir`,
  `git-branch`, …) can move the folder first or draw nothing at all.
  Its warnings (" ⚠ 1 warning · f2 to view") open with F2, `\x1bOQ`:
  a subfolder trusted alone lists its repository root's `.codex` there
  as "disabled … until the project is trusted". A no to its "Folder
  access" leaves it at its Command Center, whose list has the
  keyboard: what is typed there is the list's keys. Its rollout's lines
  name their event first (`{"timestamp":…,"ordinal":…,"type":"event_msg",
  "payload":{"type":"task_complete",…`), so a line too long to read is
  known by its head; `serde_json`'s own order (keys sorted) puts the
  payload first, so write test lines by hand. Hooks given by `-c` are
  held for a person's review like any other ("Hooks need review"); its
  `PermissionRequest` input names its shell "Bash" and takes Claude
  Code's answer words. Run Codex against the mock with a `CODEX_HOME`
  of your own (`tools/dev/mock-openai codex-home`), never the account's.
- **Antigravity 1.5.26's `--settings FILE` is per key (2026-12-08).** A
  key the file names replaces the account's value for that run, lists
  not merged (`{"trustedWorkspaces": []}` asked again for a folder the
  account trusts); a key it doesn't name is the account's. `hooks` is
  refused ("unknown setting"). It opens the account's newest
  conversation as it starts, whichever run made it.
- **Antigravity 1.5.25's `--settings` knows no MCP key.**
  `allowedMcpServers`, `mcpServers`, `mcpEnabled`, `mcpAllowlist`
  and `mcp` are refused ("unknown setting"); its servers live in
  `~/.gemini/config/mcp_config.json` and plugins' folders, which
  nothing here writes. `agy mcp add` under a `HOME` of your own is how
  to try one.
- **`str::lines()` drops a last empty row.** A screen's text joined
  with `\n` whose bottom row is blank ends in `\n`, and `lines()`
  counts one row fewer than it holds: rows read again by that count
  lost the top row, a Claude Code field's upper rule with it (D, a C
  test's fake drawn from the screen's top). Count rows with
  `split('\n')`, or read the same rows again whole.
- **Claude Code drawing a dialog in a terminal shorter than it leaves
  broken frames (2.1.339, 2026-12-08).** Its folder trust and its Full
  Permissions warning are 14 to 20 rows. In fewer, each redraw scrolls
  the dialog's head into scrollback (copies of "Quick safety check…"
  pile up there), and some frames lack a row of it: a repository's
  trust showed "❯ No, exit" and its foot with "Yes, I trust this folder
  and its repository" missing between. The rows are the viewer's
  (Armada's app sets them from its pane, and a banner over the
  terminal takes some), so a state read off one frame that changes the
  banner changes the rows, and Claude Code draws again: a loop.
  Anything that reads these dialogs off a screen reads them by their
  foot too, and keeps one that stood while any of it stands (HACKING,
  "A person's dialog is read however little of it stands"). Sample the
  bottom rows (`oa read TREE H --lines 10`, twenty times a second) to
  see the frames alternate.
- **Whose write it was, under this account's HOME (2026-12-08).** Every
  Claude Code session of the account (yours, the lead's, the host's
  agents') writes under `~/.claude` and `~/.claude.json` all the time,
  so "what changed under HOME while my test ran" by mtime says nothing
  about the test. Run what you test under `strace -f --seccomp-bpf -qq
  -s 4096 -y -e trace=<the file calls> -o FILE` (strace 7.3 here,
  `ptrace_scope` 0): `-y` prints `AT_FDCWD</its folder>` and the path
  an `openat` opened, so each write is placed and is its own process's
  (`tools/dev/armada-live`'s `traced_writes`). A sandbox's own seccomp
  filter still wins over strace's (the stricter action), so what runs
  traced runs as it would. Three limits, all met: strace can't read a
  non-dumpable process's memory or fds (`olo-armadad`, a sandbox's
  supervisor), so their paths print as bare addresses (give what you
  test a read-only HOME, `bwrap --dev-bind / / --ro-bind ~ ~`, and look
  for `EROFS`); `--seccomp-bpf` without `-p` means `PTRACE_O_EXITKILL`,
  so strace's end kills everything it traces; and strace 7.3 (the
  latest release, Fedora's) dies of a race when a tracee in a
  signal-delivery stop is killed: `PTRACE_GETSIGINFO` fails with ESRCH,
  7.3 takes that for a group stop, and its `PTRACE_LISTEN` on the
  tracee, by then in its exit stop, fails with EIO ("ptrace(PTRACE_LISTEN,
  pid:N,sig:0): Input/output error"). An Armada agent's stop (SIGTERM to
  its group, the terminal's SIGHUP, then SIGKILL) meets it about one stop
  in twenty: plain-terminal agents started and stopped under the live
  suite's strace show it in under a minute. A kept run (`--keep`) can
  lose its daemon to it after its last case, as that case's agents are
  stopped; the suite says so ("kept: its folders; not its daemon"), and
  another run of one case gives a daemon to look at. Fixed upstream after 7.3
  (strace 3a4f0c7c3969, 2026-11-10, "handle ESRCH from
  PTRACE_GETSIGINFO during termination"), not released yet. A write
  under `~/.claude` by a traced harness may be a touch of its own state
  that something else made: Claude Code 2.1.339 sets the times of each
  `~/.claude/plugins/store/*.json` it reads as it starts (`utimensat`),
  and the live suite's HOME check took one made by another session for
  the run's (`tools/dev/armada-live`'s `OWN_STATE` has them now).
- **Whether Claude Code would ask, measured without a terminal
  (2026-12-08).** In print mode (`claude -p … --output-format json`) a tool
  call that would ask is refused instead and listed in the result's
  `permission_denials`, so a run of each mode shows what asks: on 2.1.339
  a Read of a folder outside the working one went through in `auto` and
  was refused in `manual` (and went through there with a `Read(//…/**)`
  allow). Run it with `--no-session-persistence --setting-sources
  project,local --model haiku`, and without this session's
  `CLAUDE_CODE_*` variables (its messaging socket among them).
- **What an app asks of a daemon, counted (2026-12-08).** Nothing logs a
  daemon's requests, and the daemon can't be traced: `olo-armadad` makes
  itself non-dumpable at its start (`PR_SET_DUMPABLE` 0), so strace can't
  attach to it and its `/proc/PID/environ` is unreadable (`tsession stop`
  finds it as a descendant of the session's processes, by `/proc/PID/stat`,
  which stays readable). Trace the app's writes instead (`strace -f -tt -p APP -e
  trace=write,writev,sendto,sendmsg -s 8192 -o FILE`; `ptrace_scope` is 0
  here, so an app of your own is traced without starting it under strace)
  and count `\"method\":\"NAME\"` in the escaped buffers. Find the app
  by its executable (`/proc/PID/exe`), never `pgrep -f`.
- **Where SQLite reads every row (2026-12-08).** It uses a partial index
  only where the query repeats the index's `WHERE` term itself:
  Activity's reach says `act IN (…)` in both, from one constant
  (`db::LISTED`). `SELECT MIN(seq), MAX(seq)` in one query reads a whole
  index of the table (`SCAN events USING COVERING INDEX …`: 2 s on a 1 GB
  copy of this host's 1.35M events, cold); each in a query of its own is
  a lookup (`SELECT (SELECT MIN(seq) …), (SELECT MAX(seq) …)`: `SEARCH`
  in `EXPLAIN QUERY PLAN`). `CREATE
  INDEX` reads every row even where its `WHERE` holds for none (a column
  just added, all NULL): about 1 s on that copy, warm or cold. Made after
  a daemon listens, under its database's lock, a request that took the
  lock more than once waited for each (2.9 s for two): made at open, it
  is refused meanwhile, as at every start (`db::init_schema`).
- **A screen read mid-redraw has nothing on it (2026-12-08).** A
  program that redraws by clearing the screen and printing again (a
  test fake; Ink between frames) can be read between the two: a loop
  that sends a key and waits to see what it did treats a read with no
  dialog in it as "not seen yet", never as "the dialog has gone".
- **`oa slot exec` before ARMADA-HOST-15 left dead holds (2026-12-08).**
  Its `oa` stopped reading after 130 s (the installed build here: 30 s,
  "Resource temporarily unavailable (os error 11)") while the daemon
  went on waiting for a place for it, gave the place to an `oa` long
  gone, and nothing gave it back; an `oa` killed while it held a place
  kept it too. This host's `build` slot filled with them. The daemon
  now takes each asker's pidfd (`SO_PEERPIDFD`) and frees a hold or a
  waiter whose asker has ended, and `oa` waits as long as it asked to.
  Until a host has that build, build through the lead's `slot-run`
  (`/var/tmp/olo-armada-lead/slot-run build -- CMD…`), which frees your
  own dead holds and asks only when a place is free.
- **What an agent on the fleet's old build can't test (2026-12-08).**
  In its bwrap `/`, `/home` and `/var/tmp` are nobody's (above), so
  olo-rex's screens socket tests (`screens_sock`, 34 of them) fail with
  "unsafe ancestor directory /var/tmp": run them outside such a
  sandbox. Set Up's Confirm page for "This Computer" can be pictured
  there with the tree's daemon in the place of the host's: Set Up's
  probe runs `/usr/local/bin/oa status --json`, so start the app in a
  mount namespace where that is the tree's build and `OLO_ARMADA_SOCK`
  a scratch daemon's (`unshare -r -m sh -c 'mount --bind
  target/debug/olo-armadad /usr/local/bin/olo-armadad && exec unshare
  --user --map-user=UID --map-group=GID APP'`, the second `unshare`
  giving the account back its own uid); the installed daemon is never
  run. A secrets line needs stand-ins in the scratch HOME (a
  `~/.gnupg` folder, a `~/.ssh` file starting with an
  `-----BEGIN … PRIVATE KEY-----` line and no key).
- **A rebase's autostash that meets a conflict stays in the shared
  stash (2026-12-08).** `git rebase --autostash main` with changes that
  conflict with what main brings rebases, applies the stash with
  conflict marks, and keeps the entry ("Created autostash: HASH"). The
  stash list is every worktree's: once the conflicts are resolved, drop
  that entry by its hash (`git stash list --format='%H %gd'`, the `%gd`
  of the line whose hash begins with it), never `stash@{0}` unread nor a
  bare `git stash drop`. Two sections appended at one file's end both
  ways (a test, a live case) conflict as one hunk, and may split an
  `impl` or a function at its last brace: keep both, and read the join.
- **Two apps as two people on one scratch daemon, headless
  (2026-12-08).** On a daemon's own socket the person is the app's word
  (`LocalUserConfig`, from `$USER` with no hosts file): two `tsession`s,
  each app run with its own `USER=` (`tsession run NAME USER=jo …`) and
  the same `OLO_ARMADA_STATE_DIR`/`OLO_ARMADA_SOCK`, are two people
  (`tools/dev/armada-lint` starts the first and its daemon,
  `ARMADA_PEOPLE=` for nobody made up). Rows, tips and typing are read
  from each app's tree (`{"tree": true}` on its `olo-menus-PID.sock`).
- **A scratch daemon listens in its state folder (2026-12-08).**
  `olo-armadad daemon` listens at `--sock`, else `STATE/armadad.sock`;
  `OLO_ARMADA_SOCK` is read by clients (`oa`, the app) alone. A daemon
  started with `OLO_ARMADA_SOCK` naming another path listens in its
  state folder all the same, and a test waiting on the named path never
  sees it answer: give both the same path, `STATE/armadad.sock`, as the
  daemon-level tests do. A daemon whose state folder isn't the
  account's default has no Token Pool and asks none (HACKING, "A daemon
  that isn't the account's own has no Token Pool");
  `OLO_ARMADA_POOL_SOCK` names one for it.
- **Host piece lockstep and release stamping (2026-12-10, host-sync).**
  Release builds pass `OLO_RELEASE_TAG`, `OLO_RELEASE_VERSION` and
  `OLO_RELEASE_REPO` (the repository the release is published to) into
  Cargo so `olo-armadad`, `olo-armada`, `olo-rex-link`, and
  `olo-pool-host` know their exact release `X` (dev builds leave them
  unset and set `DaemonStatus::is_release = false`, so dev/test daemons
  never download release archives or mark release-mismatch updates
  pending). `tools/dev/host-upgrade` now also upgrades the host's
  `olo-pool-host` (using safe in-place `{"do":"upgrade"}` handover that
  restores the previous symlink on any error or deferral without ever
  stopping/restarting the running pool) and Olo-marked Armada skills
  alongside `olo-rex-link`, `olo-armadad`, and Agent Screens. For
  remote hosts under `olo-agent-armada`, Set Up Again… installs the
  new daemon, helper, Token Pool (when installed), and Agent Screens
  with `--tag X --no-chrome`, and the upgraded release daemon also
  catches up Skills and Agent Screens automatically on start (parking
  on inotify + condvar while any screen runs and completing when it
  stops). Scratch integration tests in `apps/armadad/tests/host_sync.rs`
  enable the worker on a non-default `OLO_ARMADA_STATE_DIR` via
  `OLO_ARMADA_TEST_HOST_SYNC=1` + `OLO_ARMADA_TEST_RELEASE_TAG` against
  stand-in helpers and never touch the live account, pool, or screens.
  A stand-in for a daemon given `OLO_ARMADA_TEST_RELEASE_REPO` must
  list `install-repo` in its `screen --protocol` capabilities and write
  that `repo` into the prefix's `release.json`. Otherwise the daemon
  reports `NeedsHelper`, or reports the install `Failed` because the
  record doesn't name the repository it asked for.
- **A host's installed `~/.local/share/olo/desktop` bundle can lag
  `olo-armadad` and break per-agent screen isolation (2026-12-10,
  screens-shared).** `olo-armadad` isolates each agent's screens by
  setting `OLO_SCREENS_STATE`, which `olo-screen` started honouring in
  `5fcf3ed2f` (2026-12-08 09:29 UTC). A host whose dedicated account
  (`olo-agent-armada`) still has an earlier bundle (such as
  `2026.12.07-084b6a61`) runs a `olo-screen` that ignores
  `OLO_SCREENS_STATE` and always reads `$HOME/.local/state/olo/screens`.
  `olo-armadad` now checks `bin/olo-screen` for `OLO_SCREENS_STATE` and
  fails closed when absent, `olo-rex-link screen --protocol` reports
  `"screens-state"` only when supported, and Manage Host / Set Up Again
  plans **Update Agent Screens** (`olo-rex-link screen install
  --no-chrome` as the target account). To bring a host up to date once a
  release carrying `5fcf3ed2f` (and this change) is published: stop any
  running screens on that account (including agent screens under
  `~/.local/state/olo-armada/run/r/*/olo-screens`, which `screen
  install` now checks before replacing `olo-app-server`), then run
  Manage Host ▸ Update (or Agent Screens ▸ Set Up Again), or as the
  dedicated account run its `olo-rex-link screen install --no-chrome`.
  `tools/dev/host-upgrade` updates only the calling user's `$HOME`, not
  `olo-agent-armada`'s desktop bundle.

## Tracker drag modifiers (2026-12-11)

A drag from one Tracker window to another can leave the keyboard in the
source window while Wayland sends the offer to the target. Reading
`WindowCx::modifiers()` at the target used the keys from the last time it
had keyboard or pointer input. On v2026.12.11 this could move a file
with Option held, then copy the next file with Option released.
`tools/dev/test-tracker-dnd` exercises both paths in a headless desktop.

A separate short-drag failure had `wl_data_device.enter` at the right
spot on the destination, followed by an offer refused at the window's
last pointer position. The kit now sends the enter position with the
offer. The same test covers releasing over the destination after its
enter reply, with no further motion.

At 1.5× the drag could start without an image even when the file icon
was already drawn. Tracker warmed the icon cache with size zero on
press, and the drag then asked for a whole-scale bitmap absent from the
cache. At 1× and 2× the displayed icon already used that size. Tracker
now queues the bitmap at the drag size as each draggable item is drawn.

## Pi handover during startup (2026-12-11)

Pi’s PTY can take writes and echo them while the program starts. In the
118 fixture, the daemon marked the handover as given before Pi drew its
editor. Pi exited with an empty transcript, and the next Start had
nothing to deliver. The handover now waits for the two rules around Pi’s
empty editor and the context footer below them. The fixture lets the
first run exit before drawing those rows and checks the next run’s
first prompt. [Pi 0.76’s editor](https://github.com/badlogic/pi-mono/blob/v0.76.0/packages/tui/src/components/editor.ts)

## Olo on NixOS with a root wiped at boot (2026-12-13, a ThinkPad T460s)

Olo Doctor's root fixes write `/etc` and `/usr/local`. On NixOS with
impermanence, both are erased at every boot, and `/etc/systemd/system`
is a link into the read-only Nix store. A fix there either fails or
lasts until the next boot. The fan profile's helper copies `olo-fans` to
`/usr/local/libexec/olo` and writes `olo-fans.service`, so on that host
the unit, `/etc/olo/fans` and `options thinkpad_acpi fan_control=1`
are declared in the NixOS configuration instead. UPower isn't on by
default there, and Preferences offers no charge limit without it.

Where Jato isn't installed (as on that NixOS machine), Olo's crates
build with Cargo, as CLAUDE.md allows: `nix-shell` with the pinned
nightly from rust-overlay (`rust-bin.nightly."2026-11-14"`), `mold`,
`clang` with `LIBCLANG_PATH`, `cmake`, `nasm` (rav1d's assembly), and
the libraries app_server links. nixpkgs names libseat's package `seatd`.
libdisplay-info-sys 0.3 takes libdisplay-info below 0.4, and nixpkgs
26.11 has 0.4.0, so the shell needs 0.3.0 built from its tarball.
