//! The people in the app (ARMADA-HOST-7): who else is connected to the host now, and what
//! each has in front of them, as the daemon pushes it (`olo_armada_proto::presence`). Kept
//! as the rows, the head and the status line ask for it, worked out once a push (never a
//! frame). Others only: a person knows where they are; a person on two apps is one person,
//! on each place an app of theirs shows.

use std::collections::HashMap;

use olo_armada_proto::presence::{Place, PlaceTab, PresencePlace, PresenceVia, TypingInto};
use olo_armada_proto::{KnownBy, PresenceEntry, TreeSummary};
use olo_kit::person::Someone;

/// Someone else connected, and what they last turned to.
#[derive(Clone, Debug)]
pub struct Other {
    pub someone: Someone,
    /// What they have in front of them, said short (the agent, the tab, the tree).
    pub where_said: String,
    /// What the app of theirs that changed last shows, where it shows a tree: where the
    /// app goes to show it here too.
    pub at: Option<Place>,
}

/// Who is connected, as the daemon last said.
#[derive(Default)]
pub struct People {
    entries: Vec<PresenceEntry>,
    /// This app's own channel (`ServerPush::Present`).
    mine: Option<u64>,
    /// Whether `mine` is the connection's there is now (told on it, not on the last).
    current: bool,
    /// Everyone else, in the daemon's order (by handle).
    others: Vec<Other>,
    /// Their marks, as one list (the status line's).
    marks: Vec<Someone>,
    /// Those with each agent's terminal in front of them, by tree and handle.
    on_agent: HashMap<String, HashMap<String, Vec<Someone>>>,
    /// Those in each tree.
    in_tree: HashMap<String, Vec<Someone>>,
    /// Those typing to each agent, and where.
    typing: HashMap<String, HashMap<String, Vec<(Someone, TypingInto)>>>,
}

impl People {
    /// Everyone connected, as pushed.
    pub fn told(&mut self, entries: Vec<PresenceEntry>) {
        self.entries = entries;
    }

    /// This app's channel, as the daemon numbered it.
    pub fn present(&mut self, conn: u64) {
        self.mine = Some(conn);
        self.current = true;
    }

    /// This app's channel on the connection there is now, once that one told it: what a
    /// job's terminal is attached to (`PtyAttach`'s `present`).
    pub fn channel(&self) -> Option<u64> {
        self.mine.filter(|_| self.current)
    }

    /// A connection gone: whoever was here is no longer known to be, and the next channel
    /// tells this one's number again.
    pub fn gone(&mut self) {
        self.entries.clear();
        self.current = false;
    }

    /// Works out who is where again, from what was told, `me` this app's person's handle and
    /// `trees` the host's trees (their names).
    pub fn rebuild(&mut self, me: &str, trees: &[TreeSummary]) {
        let tree_name = |id: &str| trees.iter().find(|t| t.tree_id == id).map_or_else(|| id.to_owned(), |t| t.name.clone());
        self.others.clear();
        self.on_agent.clear();
        self.in_tree.clear();
        self.typing.clear();
        for entry in &self.entries {
            // (This app's person: on their own channel's entry, or by their handle where the
            // daemon hasn't numbered it yet.)
            let theirs = self.mine.is_some_and(|mine| entry.places.iter().any(|p| p.conn == mine));
            if theirs || entry.handle == me {
                continue;
            }
            let name = if entry.display_name.trim().is_empty() { entry.handle.clone() } else { entry.display_name.clone() };
            let someone = Someone { handle: entry.handle.clone().into(), name: name.clone().into(), tip: tip(entry, &tree_name).into() };
            let latest = entry.places.iter().filter(|p| p.place.tree_id.is_some()).max_by_key(|p| p.changed_ms);
            let at = latest.map(|p| p.place.clone());
            let where_said = latest.map(|p| place_said(p, &tree_name)).unwrap_or_default();
            for place in &entry.places {
                let Some(tree) = place.place.tree_id.as_deref() else { continue };
                let in_tree = self.in_tree.entry(tree.to_owned()).or_default();
                if !in_tree.iter().any(|s| s.handle == someone.handle) {
                    in_tree.push(someone.clone());
                }
                let Some(agent) = place.place.agent.as_deref() else { continue };
                let on_agent = self.on_agent.entry(tree.to_owned()).or_default().entry(agent.to_owned()).or_default();
                if !on_agent.iter().any(|s| s.handle == someone.handle) {
                    on_agent.push(someone.clone());
                }
                if let Some(into) = place.place.typing {
                    let typing = self.typing.entry(tree.to_owned()).or_default().entry(agent.to_owned()).or_default();
                    if !typing.iter().any(|(s, _)| s.handle == someone.handle) {
                        typing.push((someone.clone(), into));
                    }
                }
            }
            self.others.push(Other { someone, where_said, at });
        }
        self.marks = self.others.iter().map(|o| o.someone.clone()).collect();
    }

    /// Everyone else connected (none: alone, the app as it was).
    pub fn others(&self) -> &[Other] {
        &self.others
    }

    /// Someone else, by their handle.
    pub fn other(&self, handle: &str) -> Option<&Other> {
        self.others.iter().find(|o| o.someone.handle.as_ref() == handle)
    }

    /// Their marks.
    pub fn marks(&self) -> &[Someone] {
        &self.marks
    }

    /// A person a record names (Activity's Who, a card on Status's board), by their handle, as
    /// their mark shows them: their name where they are here now, and how the host knew them
    /// as they did what it says, in the tip.
    pub fn named(&self, handle: &str, known: Option<KnownBy>) -> Someone {
        let entry = self.entries.iter().find(|e| e.handle == handle);
        let name = entry.map(|e| e.display_name.trim()).filter(|n| !n.is_empty() && *n != handle);
        let who = name.map_or_else(|| handle.to_owned(), |n| format!("{n} ({handle})"));
        Someone { handle: handle.to_owned().into(), name: name.unwrap_or(handle).to_owned().into(), tip: format!("{who}\n{}", known_said(known)).into() }
    }

    /// Those with `agent`'s terminal in front of them.
    pub fn on_agent(&self, tree: &str, agent: &str) -> &[Someone] {
        self.on_agent.get(tree).and_then(|t| t.get(agent)).map_or(&[], Vec::as_slice)
    }

    /// Those in `tree`.
    pub fn in_tree(&self, tree: &str) -> &[Someone] {
        self.in_tree.get(tree).map_or(&[], Vec::as_slice)
    }

    /// Those typing to `agent` now, and where.
    pub fn typing(&self, tree: &str, agent: &str) -> &[(Someone, TypingInto)] {
        self.typing.get(tree).and_then(|t| t.get(agent)).map_or(&[], Vec::as_slice)
    }
}

/// Who is typing, in a line: on an agent's row ("Sam is typing…").
pub fn typing_said(typing: &[(Someone, TypingInto)]) -> Option<String> {
    match typing {
        [] => None,
        [(one, _)] => Some(olo_kit::tr!("{} is typing…", one.name).to_owned()),
        many => Some(olo_kit::tr!("{} are typing…", many.iter().map(|(s, _)| s.name.as_ref()).collect::<Vec<&str>>().join(", ")).to_owned()),
    }
}

/// Who is typing to the agent shown, and where, in a line by its message bar.
pub fn typing_here(typing: &[(Someone, TypingInto)]) -> Option<String> {
    match typing {
        [] => None,
        [(one, TypingInto::Bar)] => Some(olo_kit::tr!("{} is typing in the message bar…", one.name).to_owned()),
        [(one, TypingInto::Terminal)] => Some(olo_kit::tr!("{} is typing in this terminal…", one.name).to_owned()),
        many => typing_said(many),
    }
}

/// How the host knew a person, in words, as their tip says it; none where the record doesn't
/// say (one an older host wrote).
pub fn known_said(known: Option<KnownBy>) -> &'static str {
    match known {
        Some(KnownBy::OwnKey) => olo_kit::tr!("Known by their own SSH key"),
        Some(KnownBy::SharedKey) => olo_kit::tr!("Known by a shared SSH key: the name is their own word"),
        Some(KnownBy::ThisComputer) => olo_kit::tr!("This computer’s account: the name is their own word"),
        Some(KnownBy::Unknown) | None => olo_kit::tr!("How the host knew them isn’t kept with this"),
    }
}

/// What a person's tip says: who (their name, and their handle where it is another), how
/// the host knows them, since when and how they came, and what each app of theirs has in
/// front of it. No address: the host keeps none to tell.
fn tip(entry: &PresenceEntry, tree_name: &impl Fn(&str) -> String) -> String {
    let mut lines = Vec::new();
    let name = entry.display_name.trim();
    lines.push(if name.is_empty() || name == entry.handle { entry.handle.clone() } else { format!("{name} ({})", entry.handle) });
    lines.push(known_said(Some(KnownBy::from(&entry.auth_level))).to_owned());
    let mut ways: Vec<&str> = Vec::new();
    for place in &entry.places {
        let way = match place.via {
            PresenceVia::Local => olo_kit::tr!("on this computer"),
            PresenceVia::Ssh => olo_kit::tr!("through SSH"),
            PresenceVia::Quic => olo_kit::tr!("through QUIC"),
            PresenceVia::Other => continue,
        };
        if !ways.contains(&way) {
            ways.push(way);
        }
    }
    // (As the Deskbar clock says a time, "today at 2:05 PM"; "yesterday at …" for an app
    // left open overnight.)
    let h24 = olo_kit::when::twenty_four_hour();
    let since = olo_kit::tr!("Connected {}", olo_kit::when::day_at(entry.connected_at.div_euclid(1000), olo_kit::when::now(), h24)).to_owned();
    lines.push(if ways.is_empty() { since } else { format!("{since}, {}", ways.join(", ")) });
    for place in &entry.places {
        let said = place_said(place, tree_name);
        if !said.is_empty() {
            lines.push(said);
        }
    }
    lines.join("\n")
}

/// What one app of a person's has in front of it, said short: the agent, or the tab, and
/// the tree ("lead’s terminal · Site"; "typing in lead’s message bar · Site").
fn place_said(place: &PresencePlace, tree_name: &impl Fn(&str) -> String) -> String {
    let Some(tree) = place.place.tree_id.as_deref() else { return String::new() };
    let what = match (place.place.tab, place.place.agent.as_deref(), place.place.typing) {
        (_, Some(agent), Some(TypingInto::Bar)) => olo_kit::tr!("typing in {}’s message bar", agent).to_owned(),
        (_, Some(agent), Some(TypingInto::Terminal)) => olo_kit::tr!("typing in {}’s terminal", agent).to_owned(),
        (_, Some(agent), None) if place.place.unlocked => olo_kit::tr!("{}’s terminal, unlocked", agent).to_owned(),
        (_, Some(agent), None) => olo_kit::tr!("{}’s terminal", agent).to_owned(),
        (Some(PlaceTab::Board), ..) => olo_kit::words::tr("Status").to_owned(),
        (Some(PlaceTab::Pins), ..) => olo_kit::words::tr("Agent Pins").to_owned(),
        (Some(PlaceTab::Vault), ..) => olo_kit::words::tr("Vault").to_owned(),
        (Some(PlaceTab::TokenPool), ..) => olo_kit::words::tr("Providers").to_owned(),
        (Some(PlaceTab::Screens), ..) => olo_kit::words::tr("Agent Screens").to_owned(),
        (Some(PlaceTab::Activity), ..) => olo_kit::words::tr("Activity").to_owned(),
        _ => return tree_name(tree),
    };
    format!("{what} · {}", tree_name(tree))
}
