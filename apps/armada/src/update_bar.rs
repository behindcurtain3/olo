//! Top-level Update bar always visible in the main window whenever the connected host has
//! a piece behind this app's release `X` (Daemon, Token Pool, Agent Screens, Helper, Skills)
//! or when the desktop's session `Heard` file reports a newer Olo release `Y > X`.
//!
//! Hidden when disconnected or when every installed piece is current. Placed directly under
//! the menu bar in normal windows, and in the menu bar's right side on short tiles (below
//! [`crate::settings_notice::ROW_UNDER`]) so horizontal thirds lose zero vertical height.

use std::path::{Path, PathBuf};

use olo_armada_proto::{
    DaemonStatus, PieceSyncState,
    release::{compare_release_tags, format_release_name},
};
use olo_kit::{
    Bounds, Cx, Element, InteractiveElement as _, IntoElement, ParentElement as _, Size, Styled as _, canvas, div, fill, metrics as m, point, px, style, theme,
    widgets::{Button, StringView, WARNING_AMBER},
};
use olo_pool_ui::remote::PoolStands;

use crate::{ArmadaApp, Msg, settings_notice};

/// Height of the full-width top-level Update strip under the menu bar.
pub const UPDATE_BAR_HEIGHT: f32 = m::CONTROL_HEIGHT + 8.0;

const DOT_WIDTH: f32 = 8.0;

/// What pressing the Update bar's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateAction {
    /// Opens Set Up Again… (`HostSetupWizard::open_for`) for the connected host.
    OpenSetupWizard,
    /// Switches to the Agent Screens tab and starts updating Agent Screens (`--tag X --no-chrome`).
    UpdateAgentScreens,
    /// Switches to the Agent Screens tab to view running screens holding the update (never reloads them).
    ShowScreensTab,
    /// Retries daemon-side host sync (for example Skills).
    RetryHostSync,
    /// Opens About Olo's Software Update (`olo-preferences about`) on an Olo desktop.
    OpenAboutOlo,
}

/// Visual tone of the Update bar (neutral BeOS chrome + single semantic accent).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateTone {
    /// Ready to update (neutral accent blue).
    Ready,
    /// Waiting on running screens or failed/out-of-date warning (true amber).
    Warning,
    /// Desktop release notice or in-progress background update (neutral accent blue).
    Info,
}

/// Computed state of the main-window Update bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostUpdateBanner {
    /// Concise single-line label shown in the bar.
    pub summary: String,
    /// Only an ordinary update offer can give up its summary in the menu bar.
    /// Keep the translated names separately so versions and instructions go first.
    components: Option<String>,
    /// Full tooltip / detail shown on hover and to accessibility tools.
    pub detail: String,
    /// Label of the action button on the right of the bar, or `None` when informational only.
    pub button_label: Option<String>,
    /// What clicking the button does, or `None` when informational only.
    pub action: Option<UpdateAction>,
    /// Visual tone.
    pub tone: UpdateTone,
    /// Screens holding the Agent Screens update, if any.
    pub held_by: Vec<String>,
}

/// Inputs to [`compute_host_update`], separated from UI state so every boundary is unit-tested.
#[derive(Clone, Debug, Default)]
pub struct UpdateCheck<'a> {
    pub connected: bool,
    pub status: Option<&'a DaemonStatus>,
    pub daemon_behind: bool,
    pub person_on_command_line: bool,
    pub pool_stands: Option<&'a PoolStands>,
    pub pool_carried: bool,
    /// `(installed_version_or_tag, supports_screens_state)` from the Agent Screens tab helper.
    pub screens_helper: Option<(Option<&'a str>, bool)>,
    /// Live screens holding a UI-triggered `screen install`, if any.
    pub screens_held_live: &'a [String],
    /// Human-readable release name of this desktop app (`v2026.12.10.3`), or `None` in dev builds.
    pub app_release: Option<&'a str>,
    /// Whether this Olo desktop has a session `Heard` file (false on standalone desktops).
    pub has_heard_file: bool,
    /// Newer Olo release tag `Y` read from the Olo session's `Heard` file, or `None`.
    pub desktop_newer: Option<&'a str>,
}

/// Pure decision function for the main-window Update bar.
pub fn compute_host_update(check: &UpdateCheck<'_>) -> Option<HostUpdateBanner> {
    if !check.connected {
        return None;
    }

    let status = check.status;
    let host_pieces = status.and_then(|s| s.host_pieces.as_ref());
    let daemon_rel_owned = status.and_then(|s| format_release_name(s.release_tag.as_deref(), s.release_version.as_deref()));
    let daemon_rel = daemon_rel_owned.as_deref();
    let app_rel = check.app_release.map(str::trim).filter(|s| !s.is_empty());

    // Never offer to downgrade a host whose daemon is a newer Olo release than this app.
    // Say so once; offer Software Update… only where this desktop has a Heard file.
    if let (Some(host_r), Some(app_r)) = (daemon_rel, app_rel)
        && compare_release_tags(host_r, app_r) == std::cmp::Ordering::Greater
    {
        let summary = olo_kit::tr!("This host runs Olo {}, newer than this app ({})", host_r, app_r);
        let detail = olo_kit::tr!("This host runs Olo {}, newer than this app ({}). Update this computer before updating this host.", host_r, app_r);
        let (button_label, action) = if check.has_heard_file || check.desktop_newer.is_some() {
            (Some(olo_kit::words::tr("Software Update…").to_owned()), Some(UpdateAction::OpenAboutOlo))
        } else {
            (None, None)
        };
        return Some(HostUpdateBanner {
            components: None,
            summary,
            detail,
            button_label,
            action,
            tone: UpdateTone::Info,
            held_by: Vec::new(),
        });
    }

    let mut pieces = Vec::new();
    let mut names = Vec::new();
    let mut add_piece = |name: &'static str, from: Option<&str>, to: Option<&str>| {
        let label = olo_kit::words::tr(name);
        names.push(label);
        pieces.push(format_piece(label, from, to));
    };
    let mut needs_wizard = false;
    let mut screens_only_behind = false;
    let mut skills_only_behind = false;
    let mut held_by: Vec<String> = Vec::new();
    let mut screens_updating = false;
    let mut failed_reason: Option<String> = None;
    let mut warn = check.person_on_command_line;

    // 1. Daemon: behind when older by release tag, or by hash when either side is a dev build.
    let daemon_behind_eff = match (daemon_rel, app_rel) {
        (Some(h), Some(a)) => check.person_on_command_line || compare_release_tags(h, a) == std::cmp::Ordering::Less,
        _ => check.daemon_behind || check.person_on_command_line,
    };
    if daemon_behind_eff {
        needs_wizard = true;
        add_piece("Daemon", daemon_rel, app_rel);
    }

    let target_for_host = app_rel.or(daemon_rel);
    // Agent Screens follow the host's daemon (or the app's release when the daemon itself is
    // being upgraded along with it). Never compare against `app_release` alone when the daemon
    // is already current.
    let screens_target = if daemon_behind_eff { app_rel.or(daemon_rel) } else { daemon_rel };

    // 2. Agent Screens
    let mut screens_behind = false;
    let mut screens_from: Option<String> = None;
    if let Some(hp) = host_pieces {
        if hp.screens.installed {
            screens_from = hp.screens.release.clone();
            let screens_is_newer = olo_armada_proto::release::release_ordering(
                screens_from.as_deref(), hp.screens.version.as_deref(), daemon_rel, None,
            ) == Some(std::cmp::Ordering::Greater);
            match &hp.screens.sync {
                PieceSyncState::Held { screens } => {
                    screens_behind = true;
                    held_by = screens.clone();
                    warn = true;
                }
                PieceSyncState::NeedsHelper => {
                    screens_behind = true;
                    needs_wizard = true;
                    warn = true;
                }
                PieceSyncState::Failed { reason } => {
                    if !screens_is_newer {
                        screens_behind = true;
                        failed_reason = Some(reason.clone());
                        warn = true;
                    }
                }
                PieceSyncState::Pending { .. } => {
                    if !hp.screens_isolate || !screens_is_newer {
                        screens_behind = true;
                        if !hp.screens_isolate {
                            warn = true;
                        }
                    }
                }
                PieceSyncState::Updating => {
                    screens_behind = true;
                    screens_updating = true;
                }
                PieceSyncState::Current | PieceSyncState::NotInstalled | PieceSyncState::Unknown => {
                    if !hp.screens_isolate {
                        screens_behind = true;
                        warn = true;
                    } else if let Some(d_rel) = daemon_rel
                        && let Some(sc_rel) = hp.screens.release.as_deref()
                        && compare_release_tags(sc_rel, d_rel) == std::cmp::Ordering::Less
                    {
                        screens_behind = true;
                    }
                }
            }
        }
    } else if let Some((ver, has_isolation)) = check.screens_helper
        && !has_isolation
    {
        screens_behind = true;
        warn = true;
        screens_from = ver.and_then(|v| format_release_name(None, Some(v)));
    }
    if screens_behind && held_by.is_empty() && !check.screens_held_live.is_empty() {
        held_by = check.screens_held_live.to_vec();
        warn = true;
    }
    if screens_behind {
        screens_only_behind = true;
        add_piece("Agent Screens", screens_from.as_deref(), screens_target.or(target_for_host));
    }

    // 3. Token Pool: never mark a pool newer than the target release as behind.
    let mut pool_behind = false;
    let mut pool_from: Option<String> = None;
    if let Some(hp) = host_pieces
        && hp.pool.installed
    {
        pool_from = hp.pool.release.clone();
        if matches!(hp.pool.sync, PieceSyncState::Pending { .. } | PieceSyncState::Failed { .. }) {
            let pool_newer_or_same = match (pool_from.as_deref(), target_for_host) {
                (Some(p), Some(t)) => compare_release_tags(p, t) != std::cmp::Ordering::Less,
                _ => false,
            };
            if !pool_newer_or_same {
                pool_behind = true;
            }
        }
    }
    if let Some(ps) = check.pool_stands
        && ps.behind_for(check.pool_carried, app_rel)
    {
        pool_behind = true;
        if pool_from.is_none() {
            pool_from = ps.release.clone();
        }
    }
    if pool_behind {
        needs_wizard = true;
        add_piece("Token Pool", pool_from.as_deref(), target_for_host);
    }

    // 4. Host Helper
    if let Some(hp) = host_pieces
        && matches!(hp.helper.sync, PieceSyncState::NeedsHelper)
    {
        let helper_newer = match (hp.helper.release.as_deref(), target_for_host) {
            (Some(h), Some(t)) => compare_release_tags(h, t) == std::cmp::Ordering::Greater,
            _ => false,
        };
        if !helper_newer {
            needs_wizard = true;
            if !screens_behind {
                add_piece("Helper", hp.helper.release.as_deref(), target_for_host);
            }
        }
    }

    // 5. Skills
    if let Some(hp) = host_pieces
        && matches!(hp.skills.sync, PieceSyncState::Pending { .. } | PieceSyncState::Failed { .. })
    {
        skills_only_behind = true;
        add_piece("Skills", None, None);
    }

    if !pieces.is_empty() {
        let joined = pieces.join(", ");
        // Only Agent Screens behind and held by running screens: offer View Screens, never reload.
        if !needs_wizard && screens_only_behind && !skills_only_behind && !held_by.is_empty() {
            let names = held_by.join(", ");
            let summary = olo_kit::tr!("Update waiting for running screens to stop ({}): {}", names, joined);
            let detail = olo_kit::tr!("Stop {} to update Agent Screens without interrupting running sessions.", names);
            return Some(HostUpdateBanner {
                components: None,
                summary,
                detail,
                button_label: Some(olo_kit::words::tr("View Screens").to_owned()),
                action: Some(UpdateAction::ShowScreensTab),
                tone: UpdateTone::Warning,
                held_by,
            });
        }
        // Only Agent Screens updating in background.
        if !needs_wizard && screens_only_behind && !skills_only_behind && screens_updating {
            let summary = olo_kit::tr!("Updating {}…", joined);
            return Some(HostUpdateBanner {
                components: None,
                summary: summary.clone(),
                detail: summary,
                button_label: Some(olo_kit::words::tr("View Screens").to_owned()),
                action: Some(UpdateAction::ShowScreensTab),
                tone: UpdateTone::Info,
                held_by: Vec::new(),
            });
        }
        // Only Agent Screens failed.
        if !needs_wizard && screens_only_behind && !skills_only_behind
            && let Some(why) = failed_reason
        {
            let summary = olo_kit::tr!("Update failed: {} ({})", joined, why);
            let detail = olo_kit::tr!("{} failed: {}. Press Update to try again.", joined, why);
            return Some(HostUpdateBanner {
                components: None,
                summary,
                detail,
                button_label: Some(olo_kit::words::tr("Update").to_owned()),
                // A failed install can leave different files behind. Have
                // the daemon inspect them again before retrying.
                action: Some(UpdateAction::RetryHostSync),
                tone: UpdateTone::Warning,
                held_by: Vec::new(),
            });
        }

        let summary = olo_kit::tr!("Update this host: {}", joined);
        let mut detail = summary.clone();
        if !held_by.is_empty() {
            detail.push(' ');
            detail.push_str(&olo_kit::tr!("Agent Screens waits for running screens to stop: {}.", held_by.join(", ")));
        }
        let (action, button_label) = if needs_wizard {
            (UpdateAction::OpenSetupWizard, olo_kit::words::tr("Update…").to_owned())
        } else if screens_only_behind {
            (UpdateAction::UpdateAgentScreens, olo_kit::words::tr("Update").to_owned())
        } else {
            (UpdateAction::RetryHostSync, olo_kit::words::tr("Update").to_owned())
        };
        let tone = if warn { UpdateTone::Warning } else { UpdateTone::Ready };
        let failed = host_pieces.is_some_and(|hp| {
            (pool_behind && matches!(hp.pool.sync, PieceSyncState::Failed { .. })) || matches!(hp.skills.sync, PieceSyncState::Failed { .. })
        });
        let components = (!warn && !failed).then(|| names.join(", "));
        return Some(HostUpdateBanner { summary, components, detail, button_label: Some(button_label), action: Some(action), tone, held_by });
    }

    // Host matches this app: if the Olo desktop's `Heard` file reports a newer Olo release Y > X,
    // tell the person to update this computer first (opens About Olo's Software Update).
    if let Some(newer_y) = check.desktop_newer.map(str::trim).filter(|s| !s.is_empty()) {
        let summary = olo_kit::tr!("Olo {} is available: update this computer first", newer_y);
        let detail = olo_kit::tr!("Open About Olo’s Software Update to update this computer to Olo {} before updating hosts.", newer_y);
        return Some(HostUpdateBanner {
            components: None,
            summary,
            detail,
            button_label: Some(olo_kit::words::tr("Software Update…").to_owned()),
            action: Some(UpdateAction::OpenAboutOlo),
            tone: UpdateTone::Info,
            held_by: Vec::new(),
        });
    }

    None
}

fn format_piece(label: &str, from: Option<&str>, to: Option<&str>) -> String {
    match (from.filter(|s| !s.is_empty()), to.filter(|s| !s.is_empty())) {
        (Some(f), Some(t)) if f != t => format!("{label} {f} \u{2192} {t}"),
        (None, Some(t)) => format!("{label} \u{2192} {t}"),
        (Some(f), None) => format!("{label} ({f})"),
        _ => label.to_owned(),
    }
}

/// Path of the Olo session's `Heard` file (`$XDG_RUNTIME_DIR/olo/upgrade-releases-$WAYLAND_DISPLAY.json`).
pub fn desktop_heard_path() -> PathBuf {
    olo_xdg::state_runtime_dir().join(format!("upgrade-releases-{}.json", olo_xdg::display_name()))
}

/// Read the session's `Heard` JSON at `path` and return the newer tag `Y` when `newer == true`
/// and `Y` is strictly newer than `app_release` (when `app_release` is known). Returns `None`
/// when the file does not exist (standalone desktop) or reports nothing newer.
pub fn read_heard_newer_at(path: &Path, app_release: Option<&str>) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if v["newer"].as_bool() != Some(true) {
        return None;
    }
    let tag = v["tag"].as_str().map(str::trim).filter(|s| !s.is_empty())?;
    if let Some(current) = app_release.map(str::trim).filter(|s| !s.is_empty())
        && compare_release_tags(tag, current) != std::cmp::Ordering::Greater
    {
        return None;
    }
    Some(tag.to_owned())
}

/// Start watching the Olo session's `Heard` file with zero polling (inotify via `olo_kit::watch`).
/// On standalone desktops (or when the Olo runtime directory does not exist), returns `None` and
/// installs no watcher.
pub fn start_heard_watch(standalone: bool, app_release: Option<String>, messenger: olo_kit::Messenger<Msg>) -> Option<olo_kit::watch::Watch> {
    if standalone || cfg!(test) {
        return None;
    }
    let dir = olo_xdg::state_runtime_dir();
    if !dir.is_dir() {
        return None;
    }
    let path = desktop_heard_path();
    let file_name = path.file_name()?.to_owned();
    let initial_exists = path.is_file();
    let initial = if initial_exists { read_heard_newer_at(&path, app_release.as_deref()) } else { None };
    if initial_exists || initial.is_some() {
        messenger.send(Msg::DesktopHeard { exists: initial_exists, newer: initial });
    }
    olo_kit::watch::watch([dir], move |changed| {
        if changed.iter().any(|p| p.file_name() == Some(file_name.as_os_str())) {
            let exists = path.is_file();
            let next = if exists { read_heard_newer_at(&path, app_release.as_deref()) } else { None };
            messenger.send(Msg::DesktopHeard { exists, newer: next });
        }
    })
}

/// Launch About Olo's Software Update (`olo-preferences about`), never installing directly.
pub fn open_software_update() -> Result<(), String> {
    let program = olo_xdg::find_program("olo-preferences").unwrap_or_else(|| PathBuf::from("olo-preferences"));
    std::process::Command::new(program)
        .arg("about")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not open Software Update: {e}"))
}

/// Where the main-window Update bar is placed.
pub(crate) enum UpdateBarSlot {
    /// Full-width strip directly under the menu bar (takes `h` points of height).
    Under(Element, f32),
    /// Compact strip inside the menu bar's right side on short tiles (takes 0 points of height).
    Line { line: Element, x: f32, width: f32 },
}

/// Human-readable release name for this app binary (`v2026.12.10.3`), or `None` in dev builds.
/// In debug builds only, `OLO_ARMADA_TEST_APP_RELEASE` may supply a release tag for headless
/// test/picture rigs so the older-app-vs-newer-host bar can be exercised without a release build.
pub(crate) fn current_app_release() -> Option<String> {
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var("OLO_ARMADA_TEST_APP_RELEASE") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return format_release_name(Some(trimmed), None);
        }
    }
    format_release_name(
        olo_armada_proto::release::build_release_tag(),
        olo_armada_proto::release::build_release_version(),
    )
}

impl ArmadaApp {
    /// Human-readable release name for this app binary (`v2026.12.10.3`), or `None` in dev builds.
    pub(crate) fn app_release_display(&self) -> Option<String> {
        current_app_release()
    }

    /// Compute the current Update bar banner for the connected host, if any.
    pub(crate) fn host_update_banner(&self) -> Option<HostUpdateBanner> {
        let app_release = self.app_release_display();
        let pool_stands = self.pool_pane.stands.as_ref().and_then(|r| r.as_ref().ok());
        let screens_helper = self.screens_update_helper_state();
        let mut live_held = self.screens_pane.held_by().to_vec();
        if live_held.is_empty() {
            live_held = self.running_screen_names_for_hold();
        }
        compute_host_update(&UpdateCheck {
            connected: self.conn.is_some(),
            status: self.status.as_ref(),
            daemon_behind: self.daemon_behind,
            person_on_command_line: self.person_on_command_line,
            pool_stands,
            pool_carried: olo_pool_ui::remote::carried(),
            screens_helper,
            screens_held_live: &live_held,
            app_release: app_release.as_deref(),
            has_heard_file: !self.standalone && self.desktop_heard_exists,
            desktop_newer: self.desktop_heard_newer.as_deref(),
        })
    }

    /// Build the top-level Update bar for a window of `width` × `height`, placing it under the
    /// menu bar in normal windows and inside the menu bar's right side on short tiles (when
    /// `menu_bar_free` is true and horizontal room allows).
    pub(crate) fn build_update_bar(&self, width: f32, height: f32, titles_end: f32, menu_bar_free: bool, cx: &mut Cx<Self>) -> Option<UpdateBarSlot> {
        let banner = self.host_update_banner()?;
        if height < settings_notice::ROW_UNDER && menu_bar_free {
            let right = width - m::WINDOW_INSET;
            let room = right - titles_end - m::SPACING;
            let button = banner.button_label.as_ref().zip(banner.action);
            let fixed = DOT_WIDTH + button.map_or(0.0, |(label, _)| m::TIGHT + olo_kit::widgets::button_width_of(label.clone(), true));
            // Reserve the action first. A failed or waiting update needs its words
            // even if that means a row below the menus.
            let words = std::iter::once(banner.summary.as_str()).chain(banner.components.as_deref()).find(|label| {
                let text = style::text_width((*label).to_owned(), style::SMALL_SIZE, style::ui_font(olo_kit::FontWeight::NORMAL));
                fixed + m::TIGHT + f32::from(text).ceil() <= room.floor()
            });
            if words.is_some() || (banner.components.is_some() && button.is_some() && fixed <= room.floor()) {
                let width = if words.is_some() { room } else { fixed };
                let line = self.render_update_bar_line(&banner, words, cx);
                return Some(UpdateBarSlot::Line { line, x: right - width, width });
            }
        }
        let strip = self.render_update_bar_strip(&banner, cx);
        Some(UpdateBarSlot::Under(strip, UPDATE_BAR_HEIGHT))
    }

    fn render_update_bar_strip(&self, banner: &HostUpdateBanner, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let accent = match banner.tone {
            UpdateTone::Warning => WARNING_AMBER,
            UpdateTone::Ready | UpdateTone::Info => p.keyboard_navigation,
        };
        let bar_bg = if p.is_dark() { olo_theme::mix(p.panel_background, p.document_background, 0.25) } else { olo_theme::mix(p.panel_background, p.document_background, 0.35) };
        let border = olo_theme::mix(p.panel_background, p.panel_text, if p.is_dark() { 0.16 } else { 0.14 });
        let dot = canvas(move |g, b| {
            let cy = b.top() + b.size.height / 2.0;
            let r = Bounds::new(point(b.left(), cy - px(4.0)), Size::new(px(8.0), px(8.0)));
            g.paint_quad(fill(r, style::c(accent)).corner_radii(px(4.0)));
        })
        .w(px(8.0))
        .h(px(m::LABEL_ROW))
        .flex_shrink_0();

        let btn = banner.button_label.as_ref().zip(banner.action).map(|(label, action)| {
            Button::new(label.clone())
                .small()
                .tip(banner.detail.clone())
                .on_click(cx.msg(Msg::RunUpdateAction(action)))
        });

        div()
            .relative()
            .w_full()
            .flex_shrink_0()
            .h(px(UPDATE_BAR_HEIGHT))
            .bg(style::c(bar_bg))
            // Crisp 3 pt semantic left edge + 1 pt bottom hairline matching BeOS chrome.
            .child(
                canvas(move |g, b| {
                    let s = style::snap(g, b);
                    style::fill_rect(g, Bounds::new(s.origin, Size::new(px(3.0), s.size.height)), style::c(accent));
                    style::fill_rect(g, Bounds::new(point(s.left(), s.bottom() - px(1.0)), Size::new(s.size.width, px(1.0))), style::c(border));
                })
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(m::TIGHT))
                    .px(px(m::WINDOW_INSET))
                    .child(dot)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .child(StringView::new(banner.summary.clone()).small(true).cut_words(true).height(m::LABEL_ROW))
                            .child(olo_kit::widgets::control("update-bar-words", 0.0, 0.0, |_, _, _| {}).fills().tip(banner.detail.clone())),
                    )
                    .children(btn),
            )
            .into_element()
            .agent("Alert", banner.summary.clone())
            .agent_value(banner.detail.clone())
    }

    fn render_update_bar_line(&self, banner: &HostUpdateBanner, words: Option<&str>, cx: &mut Cx<Self>) -> Element {
        let p = theme::palette();
        let accent = match banner.tone {
            UpdateTone::Warning => WARNING_AMBER,
            UpdateTone::Ready | UpdateTone::Info => p.keyboard_navigation,
        };
        let dot = canvas(move |g, b| {
            let cy = b.top() + b.size.height / 2.0;
            let r = Bounds::new(point(b.left(), cy - px(DOT_WIDTH / 2.0)), Size::new(px(DOT_WIDTH), px(DOT_WIDTH)));
            g.paint_quad(fill(r, style::c(accent)).corner_radii(px(DOT_WIDTH / 2.0)));
        })
        .w(px(DOT_WIDTH))
        .h(px(olo_kit::menu::BAR_HEIGHT))
        .flex_shrink_0();

        let btn = banner.button_label.as_ref().zip(banner.action).map(|(label, action)| {
            div().flex_shrink_0().child(
                Button::new(label.clone())
                    .small()
                    .tip(banner.detail.clone())
                    .on_click(cx.msg(Msg::RunUpdateAction(action))),
            )
        });

        div()
            .size_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(m::TIGHT))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_row()
                    .gap(px(m::TIGHT))
                    .items_center()
                    .child(dot)
                    .children(words.map(|label| StringView::new(label.to_owned()).small(true).height(m::LABEL_ROW)))
                    .child(olo_kit::widgets::control("update-bar-line-words", 0.0, 0.0, |_, _, _| {}).fills().tip(banner.detail.clone())),
            )
            .children(btn)
            .into_element()
            .agent("Alert", banner.summary.clone())
            .agent_value(banner.detail.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olo_armada_proto::{HostPieceInfo, HostPiecesStatus};

    fn status_with(release: Option<&str>, hp: Option<HostPiecesStatus>) -> DaemonStatus {
        let mut st: DaemonStatus = serde_json::from_value(serde_json::json!({
            "version": "0.1.0",
            "protocol_version": olo_armada_proto::PROTOCOL_VERSION,
            "pid": 1,
            "user": "dana",
            "home": "/home/dana",
            "uptime_secs": 10,
            "trees": 1,
            "live_agents": 0,
            "connected_users": 1,
        }))
        .unwrap();
        st.is_release = release.is_some();
        st.release_tag = release.map(str::to_owned);
        st.host_pieces = hp;
        st
    }

    fn current_pieces(rel: &str) -> HostPiecesStatus {
        HostPiecesStatus {
            daemon_release: Some(rel.into()),
            daemon_release_version: None,
            is_release: true,
            screens: HostPieceInfo { name: "Agent Screens".into(), installed: true, release: Some(rel.into()), version: None, target_release: Some(rel.into()), sync: PieceSyncState::Current },
            screens_isolate: true,
            pool: HostPieceInfo { name: "Token Pool".into(), installed: true, release: Some(rel.into()), version: None, target_release: Some(rel.into()), sync: PieceSyncState::Current },
            helper: HostPieceInfo { name: "Helper".into(), installed: true, release: Some(rel.into()), version: None, target_release: Some(rel.into()), sync: PieceSyncState::Current },
            skills: HostPieceInfo { name: "Skills".into(), installed: true, release: Some(rel.into()), version: None, target_release: Some(rel.into()), sync: PieceSyncState::Current },
            pending_updates: Vec::new(),
        }
    }

    #[test]
    fn a_short_window_keeps_the_update_action_and_explains_a_failure_or_wait() {
        use crate::projects::test_host::{ask, drawn_sized};
        let _lint = olo_kit::lint::Lint::new();
        let window = crate::tree_rows::sidebar_with_a_host();
        let (summary, left) = ask(&window, |app, cx| {
            app.daemon_behind = true;
            let left = settings_notice::titles_end(&app.menus(cx)) + m::SPACING;
            cx.invalidate();
            (app.host_update_banner().unwrap().summary, left)
        });
        let bar = olo_kit::menu::BAR_HEIGHT;
        for (room, expected) in [(520.0, Some(summary.as_str())), (170.0, Some("Daemon")), (100.0, None)] {
            let width = (left + room + m::WINDOW_INSET).ceil();
            let (nodes, _) = drawn_sized(&window, width, 357.0, |nodes| nodes.iter().any(|n| n.role == "Alert"));
            let alert = nodes.iter().find(|n| n.role == "Alert" && n.name.as_deref() == Some(&summary)).unwrap();
            assert!(alert.y < bar && alert.x >= left.floor(), "{alert:?}");
            let action = nodes.iter().find(|n| n.role == "Button" && n.name.as_deref() == Some("Update…") && n.y < bar).expect("Update in the menu bar");
            assert!(action.x + action.width <= width && !action.offscreen);
            let words = nodes.iter().find(|n| n.role == "Label" && n.y < bar && n.x >= alert.x);
            assert_eq!(words.and_then(|n| n.name.as_deref()), expected, "{room} pt for the update");
        }
        for sync in [PieceSyncState::Failed { reason: "offline".into() }, PieceSyncState::Held { screens: vec!["qa".into()] }] {
            let summary = ask(&window, move |app, cx| {
                let mut pieces = current_pieces("v2026.12.10");
                pieces.screens.sync = sync;
                app.status = Some(status_with(None, Some(pieces)));
                app.daemon_behind = false;
                cx.invalidate();
                app.host_update_banner().unwrap().summary
            });
            let (nodes, _) = drawn_sized(&window, (left + 190.0).ceil(), 357.0, |nodes| nodes.iter().any(|n| n.role == "Alert"));
            let alert = nodes.iter().find(|n| n.role == "Alert" && n.name.as_deref() == Some(&summary)).unwrap();
            assert!(alert.y >= bar && nodes.iter().any(|n| n.role == "Label" && n.name.as_deref() == Some(&summary)), "{alert:?}");
        }
        window.close();
    }

    #[test]
    fn update_bar_shown_hidden_and_routed_for_every_boundary() {
        let st_cur = status_with(Some("v2026.12.10.3"), Some(current_pieces("v2026.12.10.3")));

        // 1. Disconnected: always hidden.
        assert!(compute_host_update(&UpdateCheck { connected: false, daemon_behind: true, ..Default::default() }).is_none());

        // 2. Everything current, no desktop Heard: hidden.
        assert!(compute_host_update(&UpdateCheck { connected: true, status: Some(&st_cur), app_release: Some("v2026.12.10.3"), ..Default::default() }).is_none());

        // 3. Daemon behind: opens Set Up Again… with from → to.
        let st_old = status_with(Some("v2026.12.07"), None);
        let b = compute_host_update(&UpdateCheck { connected: true, status: Some(&st_old), daemon_behind: true, app_release: Some("v2026.12.10.3"), ..Default::default() }).unwrap();
        assert_eq!(b.action, Some(UpdateAction::OpenSetupWizard));
        assert_eq!(b.button_label.as_deref(), Some("Update…"));
        assert!(b.summary.contains("Daemon v2026.12.07 → v2026.12.10.3"), "{}", b.summary);

        // 4. Only Agent Screens behind (stale isolation or older tag): routes directly to Agent Screens update.
        let mut hp_screens = current_pieces("v2026.12.10.3");
        hp_screens.screens.release = Some("v2026.12.07".into());
        hp_screens.screens.sync = PieceSyncState::Pending { reason: "behind".into() };
        hp_screens.screens_isolate = false;
        let st_sc = status_with(Some("v2026.12.10.3"), Some(hp_screens));
        let b = compute_host_update(&UpdateCheck { connected: true, status: Some(&st_sc), app_release: Some("v2026.12.10.3"), ..Default::default() }).unwrap();
        assert_eq!(b.action, Some(UpdateAction::UpdateAgentScreens));
        assert_eq!(b.button_label.as_deref(), Some("Update"));
        assert!(b.summary.contains("Agent Screens v2026.12.07 → v2026.12.10.3"), "{}", b.summary);

        // A different installer finished first. Retrying would downgrade its release.
        let mut newer = current_pieces("v2026.12.10.3");
        newer.screens.release = None;
        newer.screens.version = Some("2026.12.11-12345678".into());
        newer.screens.sync = PieceSyncState::Failed { reason: "another release".into() };
        let st = status_with(Some("v2026.12.10.3"), Some(newer));
        assert!(compute_host_update(&UpdateCheck { connected: true, status: Some(&st), ..Default::default() }).is_none());

        // 5. Only Agent Screens held by running screens: names holding screens, offers View Screens (never reloads).
        let mut hp_held = current_pieces("v2026.12.10.3");
        hp_held.screens.release = Some("v2026.12.07".into());
        hp_held.screens.sync = PieceSyncState::Held { screens: vec!["qa@r1".into()] };
        let st_held = status_with(Some("v2026.12.10.3"), Some(hp_held));
        let b = compute_host_update(&UpdateCheck { connected: true, status: Some(&st_held), app_release: Some("v2026.12.10.3"), ..Default::default() }).unwrap();
        assert_eq!(b.action, Some(UpdateAction::ShowScreensTab));
        assert_eq!(b.button_label.as_deref(), Some("View Screens"));
        assert!(b.summary.contains("qa@r1"), "{}", b.summary);

        // 6. Token Pool + Agent Screens both behind: lists both from → to, opens Set Up Again….
        let mut hp_both = current_pieces("v2026.12.10.3");
        hp_both.screens.release = Some("v2026.12.07".into());
        hp_both.screens.sync = PieceSyncState::Pending { reason: "behind".into() };
        hp_both.pool.release = Some("v2026.12.07".into());
        hp_both.pool.sync = PieceSyncState::Pending { reason: "behind".into() };
        let st_both = status_with(Some("v2026.12.10.3"), Some(hp_both));
        let b = compute_host_update(&UpdateCheck { connected: true, status: Some(&st_both), app_release: Some("v2026.12.10.3"), ..Default::default() }).unwrap();
        assert_eq!(b.action, Some(UpdateAction::OpenSetupWizard));
        assert!(b.summary.contains("Agent Screens v2026.12.07 → v2026.12.10.3"), "{}", b.summary);
        assert!(b.summary.contains("Token Pool v2026.12.07 → v2026.12.10.3"), "{}", b.summary);

        // 7. Host current + desktop Heard reports newer Y > X: opens Software Update, never installs.
        let b = compute_host_update(&UpdateCheck {
            connected: true,
            status: Some(&st_cur),
            app_release: Some("v2026.12.10.3"),
            has_heard_file: true,
            desktop_newer: Some("v2026.12.11"),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b.action, Some(UpdateAction::OpenAboutOlo));
        assert_eq!(b.summary, "Olo v2026.12.11 is available: update this computer first");
        assert_eq!(b.button_label.as_deref(), Some("Software Update…"));

        // 8. Older daemon without `host_pieces`, but helper reports stale screens (no screens-state): still offers update.
        let st_legacy = status_with(None, None);
        let b = compute_host_update(&UpdateCheck {
            connected: true,
            status: Some(&st_legacy),
            screens_helper: Some((Some("2026.12.07-9951366e"), false)),
            app_release: Some("v2026.12.10.3"),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b.action, Some(UpdateAction::UpdateAgentScreens));
        assert!(b.summary.contains("Agent Screens v2026.12.07 → v2026.12.10.3"), "{}", b.summary);
        assert!(!b.summary.contains("9951366e"), "must never show raw commit hashes: {}", b.summary);
    }

    #[test]
    fn update_bar_never_offers_downgrade_and_compares_screens_to_daemon() {
        let st_newer = status_with(Some("v2026.12.11"), Some(current_pieces("v2026.12.11")));
        let pool_newer = PoolStands { installed: true, current: false, speaks: true, release: Some("v2026.12.11".into()), ..Default::default() };

        // 1. App older than host (v2026.12.10.3 vs host v2026.12.11) with NO Heard file:
        //    says so once, offers NO button (never downgrades daemon or pool).
        let b = compute_host_update(&UpdateCheck {
            connected: true,
            status: Some(&st_newer),
            daemon_behind: true,
            pool_stands: Some(&pool_newer),
            pool_carried: true,
            app_release: Some("v2026.12.10.3"),
            has_heard_file: false,
            desktop_newer: None,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b.summary, "This host runs Olo v2026.12.11, newer than this app (v2026.12.10.3)");
        assert_eq!(b.action, None);
        assert_eq!(b.button_label, None);

        // 2. App older than host WITH a Heard file: offers Software Update…, still never Update….
        let b = compute_host_update(&UpdateCheck {
            connected: true,
            status: Some(&st_newer),
            daemon_behind: true,
            pool_stands: Some(&pool_newer),
            pool_carried: true,
            app_release: Some("v2026.12.10.3"),
            has_heard_file: true,
            desktop_newer: Some("v2026.12.11"),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b.summary, "This host runs Olo v2026.12.11, newer than this app (v2026.12.10.3)");
        assert_eq!(b.action, Some(UpdateAction::OpenAboutOlo));
        assert_eq!(b.button_label.as_deref(), Some("Software Update…"));

        // 3. Same release as host even if pool/daemon build hash differs: hidden.
        let st_same = status_with(Some("v2026.12.10.3"), Some(current_pieces("v2026.12.10.3")));
        let pool_same = PoolStands { installed: true, current: false, speaks: true, release: Some("v2026.12.10.3".into()), ..Default::default() };
        assert!(
            compute_host_update(&UpdateCheck {
                connected: true,
                status: Some(&st_same),
                daemon_behind: true,
                pool_stands: Some(&pool_same),
                pool_carried: true,
                app_release: Some("v2026.12.10.3"),
                ..Default::default()
            })
            .is_none()
        );

        // 4. Agent Screens compared to the host's daemon, not app_release:
        //    - Host daemon at v2026.12.10.3, Agent Screens at v2026.12.11 (newer than daemon) -> NOT behind.
        let mut hp_sc_newer = current_pieces("v2026.12.10.3");
        hp_sc_newer.screens.release = Some("v2026.12.11".into());
        hp_sc_newer.screens.sync = PieceSyncState::Current;
        let st_sc_newer = status_with(Some("v2026.12.10.3"), Some(hp_sc_newer));
        assert!(
            compute_host_update(&UpdateCheck {
                connected: true,
                status: Some(&st_sc_newer),
                app_release: Some("v2026.12.10.3"),
                ..Default::default()
            })
            .is_none()
        );

        //    - Host daemon is a dev build (no release tag), Agent Screens at v2026.12.10.3 (Current),
        //      app is v2026.12.11: daemon has no release tag so Agent Screens is NOT compared to app_release!
        let mut hp_dev_daemon = current_pieces("v2026.12.10.3");
        hp_dev_daemon.is_release = false;
        hp_dev_daemon.daemon_release = None;
        let st_dev_daemon = status_with(None, Some(hp_dev_daemon));
        assert!(
            compute_host_update(&UpdateCheck {
                connected: true,
                status: Some(&st_dev_daemon),
                daemon_behind: false,
                app_release: Some("v2026.12.11"),
                ..Default::default()
            })
            .is_none(),
            "Agent Screens must compare against the host daemon's release, not app_release"
        );

        // 5. Dev builds (either side lacks release name): keep build-hash rule for daemon and pool.
        let pool_dev = PoolStands { installed: true, current: false, speaks: true, release: Some("v2026.12.11".into()), ..Default::default() };
        let b = compute_host_update(&UpdateCheck {
            connected: true,
            status: Some(&st_newer),
            daemon_behind: true,
            pool_stands: Some(&pool_dev),
            pool_carried: true,
            app_release: None,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b.action, Some(UpdateAction::OpenSetupWizard));
        assert!(b.summary.contains("Daemon") && b.summary.contains("Token Pool"), "{}", b.summary);
    }

    #[test]
    fn desktop_heard_reader_respects_newer_flag_and_tag_order() {
        let dir = crate::test_dir::TestDir::new("heard-read");
        let path = dir.join("upgrade-releases-wayland-0.json");
        assert_eq!(read_heard_newer_at(&path, Some("v2026.12.10.3")), None);

        std::fs::write(&path, r#"{"at":1,"tag":"v2026.12.10.3","newer":false}"#).unwrap();
        assert_eq!(read_heard_newer_at(&path, Some("v2026.12.10.3")), None);

        std::fs::write(&path, r#"{"at":1,"tag":"v2026.12.10.3","newer":true}"#).unwrap();
        assert_eq!(read_heard_newer_at(&path, Some("v2026.12.10.3")), None);

        std::fs::write(&path, r#"{"at":1,"tag":"v2026.12.11","newer":true}"#).unwrap();
        assert_eq!(read_heard_newer_at(&path, Some("v2026.12.10.3")).as_deref(), Some("v2026.12.11"));
    }
}
