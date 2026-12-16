<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="website/static/brand/olo-logo-on-dark.png">
    <img src="website/static/brand/olo-logo.png" alt="Olo Desktop" width="360">
  </picture>
</p>

<p align="center"><b>A Linux desktop in the spirit of BeOS.</b></p>

<p align="center">
  <a href="#visual-changelog">Visual Changelog</a> ·
  <a href="#desktop-and-windowing">Desktop</a> ·
  <a href="#built-for-coding-agents">Coding Agents</a> ·
  <a href="#native-rust-apps">Apps</a> ·
  <a href="#users-guide">User’s Guide</a> ·
  <a href="#install">Install</a> ·
  <a href="#build-from-source-and-hacking">Hacking</a>
</p>

Olo is a Wayland window server and more than two dozen native Rust apps built on one shared kit. It pairs yellow window tabs, Deskbar, spatial folders in Tracker, and per-window menu bars with built-in tools for coding agents, remote build hosts, and pooled API quotas. Apps skip drawing when nothing on screen has changed, and upgrades install in place while your windows stay open.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="website/assets/img/desktop-dark-1920.webp">
    <img src="website/assets/img/desktop-1920.webp" alt="Olo Desktop with Deskbar, Tracker, Calendar, and a live agent workspace">
  </picture>
  <br>
  <sub>Olo Desktop in light and dark modes with Deskbar, spatial Tracker, Calendar, and live agent workspaces.</sub>
</p>

## Visual Changelog

The last five releases, newest first. See [GitHub Releases](https://github.com/benmyles/olo/releases) for full notes and older builds.

<!-- visual-changelog:start -->
<!-- release:start {"tag": "v2026.12.16.2", "date": "2026-12-16", "title": "Approve Without Asking works again with Put the Desktop First"} -->
### `v2026.12.16.2` (2026-12-16)

Approve Without Asking works again with Put the Desktop First. You can keep GPU priority on and upgrade without restarting or logging out. This update also brings three screen savers, an optional clock and full terminal previews in Armada.

<table>
<tr>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.16.2/a-clock-for-every-screen-saver.webp" alt="A clock for every screen saver"><br>
<sub><b>A clock for every screen saver</b>: Turn on Show the time in Screen Saver preferences. Try another module and the clock stays on. Test shows the same picture full screen.</sub>
</td>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.16.2/night-shift-takes-flight.webp" alt="Night Shift takes flight"><br>
<sub><b>Night Shift takes flight</b>: Three winged windows weave through Olo’s ring. Night Shift is the default on a new desktop. An upgrade keeps your choice.</sub>
</td>
</tr>
<tr>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.16.2/wind-over-the-dunes-in-slipstream.webp" alt="Wind over the dunes in Slipstream"><br>
<sub><b>Wind over the dunes in Slipstream</b>: A gust lifts a broken O of sand above the ridges. The screen saver draws the dunes and grains at the size of your display.</sub>
</td>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.16.2/show-the-time-on-orrery.webp" alt="Show the time on Orrery"><br>
<sub><b>Show the time on Orrery</b>: The main ring floats lower to make room for the date and time. The clock follows your choice of screen saver.</sub>
</td>
</tr>
</table>
<!-- release:end v2026.12.16.2 -->

<!-- release:start {"tag": "v2026.12.16", "date": "2026-12-16", "title": "Armada’s Helm shows requests and live terminals across all your hosts"} -->
### `v2026.12.16` (2026-12-16)

Armada’s Helm shows requests and live terminals across all your hosts. This release also adds Camera, IMAP and SMTP accounts in Mail, and new ways to switch between windows and workspaces. It fixes disappearing Deskbars, terminal flashes and several sources of audio distortion.

<table>
<tr>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.16/live-terminal-previews-in-armada-s-helm.webp" alt="Live terminal previews in Armada’s Helm"><br>
<sub><b>Live terminal previews in Armada’s Helm</b>: Choose Tiles to see each project’s lead terminal. Open a tile to work with the lead, then use Back to return to the same tile.</sub>
</td>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.16/when-deskbar-keeps-stopping.webp" alt="When Deskbar keeps stopping"><br>
<sub><b>When Deskbar keeps stopping</b>: Olo restarts Deskbar up to five times in a minute. If Deskbar still fails, Olo Doctor offers to open Services, where you can read the log or start Deskbar again.</sub>
</td>
</tr>
<tr>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.16/deskbar-returns-to-its-display.webp" alt="Deskbar returns to its display"><br>
<sub><b>Deskbar returns to its display</b>: Each row shows the top right corners of D−1 on the left and D0 on the right. At the top, both bars opened on D0 when D−1 reconnected. At the bottom, each display has its own bar after reconnecting. StyledEdit stays on D0.</sub>
</td>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.16/account-pool-in-olo-agent-armada.webp" alt="Account Pool in Olo Agent Armada"><br>
<sub><b>Account Pool in Olo Agent Armada</b>: In Providers, choose Account Pool for Codex, Claude Code or Antigravity. At 5% quota remaining, Armada asks each agent using that program to write a handoff and pause. After two minutes, you can choose “Stop Now…” or keep waiting. At 1%, Armada stops the remaining runs.</sub>
</td>
</tr>
</table>
<!-- release:end v2026.12.16 -->

<!-- release:start {"tag": "v2026.12.14.2", "date": "2026-12-14", "title": "Keep child Token Pool eligibility independent of maker harness"} -->
<details>
<summary><strong><code>v2026.12.14.2</code></strong> (2026-12-14): Keep child Token Pool eligibility independent of maker harness</summary>

<br>

This release fixes a host daemon bug where a project lead running Antigravity, Pi, or another harness without Token Pool stripped Token Pool access from Codex and Claude Code agents it created or updated. Token Pool eligibility now follows each agent’s manifest and the host’s provider setting. Update each Armada host from the app after installing.

</details>
<!-- release:end v2026.12.14.2 -->

<!-- release:start {"tag": "v2026.12.14", "date": "2026-12-14", "title": "Window names in the overview, terminal lock beside Actions, and display sensors"} -->
<details>
<summary><strong><code>v2026.12.14</code></strong> (2026-12-14): Window names in the overview, terminal lock beside Actions, and display sensors</summary>

<br>

This release adds window names below previews in the overview, puts the terminal lock beside Actions in Olo Agent Armada, keeps Codex messages ordered during startup, submits Agent Pin notes on Enter, and adds automatic screen rotation and brightness.

<table>
<tr>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.14/window-names-in-the-overview.webp" alt="Window names in the overview"><br>
<sub><b>Window names in the overview</b>: Press ⌃↑ to see labels under every window preview and drag windows by their name.</sub>
</td>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.14/enter-sends-pin-notes.webp" alt="Enter sends pin notes"><br>
<sub><b>Enter sends pin notes</b>: Pressing Enter in a single-line Agent Pins field submits its paired action right away.</sub>
</td>
</tr>
<tr>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.14/automatic-rotation-and-brightness.webp" alt="Automatic rotation and brightness"><br>
<sub><b>Automatic rotation and brightness</b>: Convertible laptops follow room light and screen tilt in Preferences ▸ Display, pausing when the lid closes.</sub>
</td>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.14/terminal-lock-beside-actions.webp" alt="Terminal lock beside Actions"><br>
<sub><b>Terminal lock beside Actions</b>: Click the padlock in Olo Agent Armada to unlock or re-lock an agent’s terminal from either header layout.</sub>
</td>
</tr>
</table>

</details>
<!-- release:end v2026.12.14 -->

<!-- release:start {"tag": "v2026.12.13", "date": "2026-12-13", "title": "Tab Bundles, Unlock with the Screen, Arch Linux install, and Armada port forwarding"} -->
<details>
<summary><strong><code>v2026.12.13</code></strong> (2026-12-13): Tab Bundles, Unlock with the Screen, Arch Linux install, and Armada port forwarding</summary>

<br>

This release adds Tab Bundles, Unlock with the Screen and a password-manager picker in Preferences ▸ Security, Arch Linux and CachyOS installation, Armada host port forwarding, inline approval requests, and live harness or model switching.

<table>
<tr>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.13/tab-bundles.webp" alt="Tab Bundles"><br>
<sub><b>Tab Bundles</b>: Fold a group of window tabs into a filterable, sortable bundle tab and drag rows back out when needed.</sub>
</td>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.13/inline-agent-approvals.webp" alt="Inline agent approvals"><br>
<sub><b>Inline agent approvals</b>: Olo Agent Armada shows approval prompts and questions right beside the agent’s terminal.</sub>
</td>
</tr>
<tr>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.13/host-port-forwarding.webp" alt="Host port forwarding"><br>
<sub><b>Host port forwarding</b>: Forward remote build-host ports to 127.0.0.1 from Status ▸ Ports or with oa port forward.</sub>
</td>
<td width="50%" align="center" valign="top">
<img src="docs/readme/changelog/v2026.12.13/security-and-password-manager.webp" alt="Security and password manager"><br>
<sub><b>Security and password manager</b>: Pick Olo Passwords or 1Password for SSH, Git, and the Command Palette, and unlock Passwords with the screen.</sub>
</td>
</tr>
</table>

</details>
<!-- release:end v2026.12.13 -->
<!-- visual-changelog:end -->

## Desktop and Windowing

Every window carries a yellow tab when active, rolls up on double-click, stacks with other windows into shared tab bars or Tab Bundles, and tiles across seven layouts per workspace.

<table>
<tr>
<td width="50%" align="center" valign="top">
<img src="docs/readme/tab-bundles.webp" alt="Tab Bundles"><br>
<sub><b>Tab Bundles</b>: Fold a window group into a filterable, sortable list and drag tabs back out onto the desktop.</sub>
</td>
<td width="50%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/palette-dark.webp">
  <img src="docs/readme/palette-light.webp" alt="Command Palette">
</picture><br>
<sub><b>Command Palette</b>: Press ⌘Space to launch apps, focus open windows, search files, or jump straight to any setting.</sub>
</td>
</tr>
<tr>
<td width="50%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/themes-dark.webp">
  <img src="docs/readme/themes-light.webp" alt="Preferences Themes">
</picture><br>
<sub><b>28 Themes and 6 Icon Sets</b>: Switch live between Classic, Platinum, BeOS, AmigaOS, Aqua, and 23 colour schemes.</sub>
</td>
<td width="50%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/backgrounds-dark.webp">
  <img src="docs/readme/backgrounds-light.webp" alt="Preferences Backgrounds">
</picture><br>
<sub><b>4K HDR Wallpapers</b>: Choose per-workspace backgrounds from Olo’s own pack and classic system patterns, each with HDR gain maps.</sub>
</td>
</tr>
</table>

## Built for Coding Agents

Olo Agent Armada runs persistent trees of Claude Code, Codex, Antigravity, and Pi agents locally or on remote hosts, backed by isolated virtual desktops and a shared quota proxy.

<table>
<tr>
<td width="50%" align="center" valign="top">
<img src="docs/readme/armada-agent.webp" alt="Olo Agent Armada Agent tab"><br>
<sub><b>Olo Agent Armada</b>: Follow live terminals, answer approval prompts inline, lock terminals, and cycle message history.</sub>
</td>
<td width="50%" align="center" valign="top">
<img src="docs/readme/armada-activity.webp" alt="Olo Agent Armada Activity tab"><br>
<sub><b>Project Activity and Pins</b>: Track every agent turn, file upload, job failure, and shared pin across local and remote hosts.</sub>
</td>
</tr>
<tr>
<td width="50%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="website/assets/img/app-agent-screens-dark-2x.webp">
  <img src="website/assets/img/app-agent-screens-light-2x.webp" alt="Agent Screens">
</picture><br>
<sub><b>Agent Screens</b>: Give each agent its own Wayland desktop to drive browsers and GUI apps without touching your pointer or keyboard.</sub>
</td>
<td width="50%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="website/assets/img/app-token-pool-dark-2x.webp">
  <img src="website/assets/img/app-token-pool-light-2x.webp" alt="Token Pool">
</picture><br>
<sub><b>Token Pool</b>: Pool Claude Code, Codex, and Antigravity accounts behind a local proxy with live quota meters and automatic failover.</sub>
</td>
</tr>
</table>

## Native Rust Apps

Every app shares the same Rust widget kit, keyboard profiles, light, dark, and night modes, and pixel-exact scaling at 1×, 1.25×, 1.5×, 1.75×, and 2×.

<table>
<tr>
<td width="33%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="website/assets/img/app-tracker-dark-2x.webp">
  <img src="website/assets/img/app-tracker-light-2x.webp" alt="Tracker">
</picture><br>
<sub><b>Tracker</b>: Spatial folders, columns, Quick Look previews, and live Find.</sub>
</td>
<td width="33%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="website/assets/img/app-terminal-dark-2x.webp">
  <img src="website/assets/img/app-terminal-light-2x.webp" alt="Terminal">
</picture><br>
<sub><b>Terminal</b>: Coloured tab groups, git worktrees, and live agent tab titles.</sub>
</td>
<td width="33%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="website/assets/img/app-styled-edit-dark-2x.webp">
  <img src="website/assets/img/app-styled-edit-light-2x.webp" alt="StyledEdit">
</picture><br>
<sub><b>StyledEdit</b>: Rich text, Markdown, code highlighting, and Word/PDF export.</sub>
</td>
</tr>
<tr>
<td width="33%" align="center" valign="top">
<img src="docs/readme/mail.webp" alt="Mail"><br>
<sub><b>Mail</b>: Native client for Gmail, Fastmail, and any IMAP/SMTP server with All Inboxes.</sub>
</td>
<td width="33%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="website/assets/img/app-calendar-dark-2x.webp">
  <img src="website/assets/img/app-calendar-light-2x.webp" alt="Calendar">
</picture><br>
<sub><b>Calendar</b>: Lossless CalDAV, Google, and Fastmail sync with Deskbar events.</sub>
</td>
<td width="33%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="website/assets/img/app-passwords-dark-2x.webp">
  <img src="website/assets/img/app-passwords-light-2x.webp" alt="Passwords">
</picture><br>
<sub><b>Passwords</b>: Encrypted vault, passkeys, TOTP, SSH agent, and 1Password sync.</sub>
</td>
</tr>
<tr>
<td width="33%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/camera-dark.webp">
  <img src="docs/readme/camera-light.webp" alt="Camera">
</picture><br>
<sub><b>Camera</b>: Capture photos and videos with live preview, timer, and camera picker.</sub>
</td>
<td width="33%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="website/assets/img/app-activity-dark-2x.webp">
  <img src="website/assets/img/app-activity-light-2x.webp" alt="Activity Monitor">
</picture><br>
<sub><b>Activity Monitor</b>: Live CPU, GPU, disk, network, sensor, and Supervisor views.</sub>
</td>
<td width="33%" align="center" valign="top">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="website/assets/img/app-doctor-dark-2x.webp">
  <img src="website/assets/img/app-doctor-light-2x.webp" alt="Olo Doctor">
</picture><br>
<sub><b>Olo Doctor</b>: Ranks driver, disk, backup, and service issues with one-click fixes.</sub>
</td>
</tr>
</table>

Also included: **To-Do**, **Phone** (iPhone and Android over Bluetooth), **Telegram**, **Weather**, **Screenshot** and MP4 screen recording, **DiskBackup**, **Drive Setup**, **Disk Usage**, **OS Updates** (DNF5 and pacman), **Log Viewer**, **Speed Test**, **Kache**, **DeskCalc**, **Viewer**, **Notifications**, and 29 **Preferences** panels.

## User’s Guide

<p align="center">
  <a href="https://olo-desktop.com/assets/manual.html">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/readme/users-guide-dark.webp">
      <img src="docs/readme/users-guide-light.webp" width="840" alt="The User’s Guide to Olo open-book manual">
    </picture>
  </a>
  <br>
  <sub><b><a href="https://olo-desktop.com/assets/manual.html">Open the User’s Guide to Olo →</a></b> · Plain Markdown edition for coding agents: <a href="website/assets/manual.md">website/assets/manual.md</a></sub>
</p>

The interactive [User’s Guide to Olo](https://olo-desktop.com/assets/manual.html) covers keyboard shortcuts, tiling layouts, Deskbar meters, Agent Armada workflows, every native app, and all 29 Preferences panels.

## Install

Olo requires **Fedora Workstation 44+** or **Arch Linux / CachyOS** on `x86_64`, **9 GiB free** in your home folder, a **3D-capable GPU**, and a regular user account (do not run as `root`). Olo installs beside GNOME or SDDM without replacing them, and upgrades in place from Deskbar’s tray.

```sh
curl -LO https://github.com/benmyles/olo/releases/latest/download/olo-installer-x86_64
chmod +x olo-installer-x86_64 && ./olo-installer-x86_64
```

Pass `--console` on minimal or headless installs, or `--login-screen` and `--boot-splash` to add Olo’s login screen and Plymouth theme. Log out and choose **Olo Desktop** at the login screen to start.

**Standalone Olo Agent Armada** runs on any `x86_64` Wayland Linux desktop (glibc 2.39+):

- Desktop AppImage: [`Olo-Agent-Armada-x86_64.AppImage`](https://github.com/benmyles/olo/releases/latest/download/Olo-Agent-Armada-x86_64.AppImage)
- Static host binaries: [`olo-armadad-linux-x86_64`](https://github.com/benmyles/olo/releases/latest/download/olo-armadad-linux-x86_64), [`oa-linux-x86_64`](https://github.com/benmyles/olo/releases/latest/download/oa-linux-x86_64), [`olo-armadad-linux-aarch64`](https://github.com/benmyles/olo/releases/latest/download/olo-armadad-linux-aarch64), [`oa-linux-aarch64`](https://github.com/benmyles/olo/releases/latest/download/oa-linux-aarch64)

Olo is beta software developed mainly on a Lenovo ThinkPad P1 Gen 9. On other hardware, run the `olo-hardware` skill ([docs/skills/olo-hardware/SKILL.md](docs/skills/olo-hardware/SKILL.md)) with your coding agent to add support for your machine’s displays, fans, keys, and drivers.

## Build from Source and Hacking

Build from source on Fedora 44/45 (Workstation or Silverblue), Arch Linux, or CachyOS (`x86_64` or `aarch64`):

```sh
git clone https://github.com/benmyles/olo && cd olo && tools/setup.sh
```

Read [docs/HACKING.md](docs/HACKING.md) for layout rules, headless testing (`tools/dev/tsession`), and release publishing, [The Olo Book](docs/OLO-BOOK.md) for the Rust kits, [docs/journal](docs/journal) for visual change history, and [docs/BRAND.md](docs/BRAND.md) for brand assets. Olo is released under the MIT License ([LICENSE](LICENSE)).
