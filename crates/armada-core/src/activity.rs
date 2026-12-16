//! A tree's Activity, the daemon's side ([`olo_armada_proto::activity`]): its list, read
//! from the tree's events and what each is about now, and each person's marks; and the pin
//! events it is made of, a pin's changes written at most once a minute.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use olo_armada_proto::activity::{
    ACTIVITY_PAGE_MAX, ACTIVITY_REACH, ActivityDetail, ActivityItem, ActivityKind, ActivityPage, ActivityReading, ActivitySort, ActivitySortBy, ActivityState, ActivityTarget, ActivityWording, DetailAnswer,
    DetailAnsweredBy, DetailAttachedFile, DetailNote, DetailPinPress, DetailTool, DetailUnknownScreen, NEWS_MAX, PersonNamed, act,
};
use olo_armada_proto::{AgentState, ArmadaEvent, AuthLevel, CallerContext, EventKind, KnownBy, PEOPLE_ITEMS_WIRE, PinInfo, PinUpdate, Request, ResponseData, ServerPush, WaitState, now_ms};
use olo_sync::{Condvar, Mutex};

use super::ArmadaEngine;
use super::access::Who;
use crate::db::{ActRow, AgentNow};

/// A pin's changes are written as one event at most this often: the first at once, the rest
/// counted and written when this has passed since the last.
pub const PIN_CHANGES_EVERY: Duration = Duration::from_secs(60);

/// A tree's pins are pushed to the apps at most this often: the first change at once, the
/// newest of the rest when this has passed. (A pin changed ten times a second pushed every
/// pin of its tree to every app as often, and a subscriber whose queue fills is let go.)
pub const PINS_PUSHED_EVERY: Duration = Duration::from_secs(1);

/// What waits on pins: changes not yet written (and when each pin's were last), and pushes
/// held for their second's end.
#[derive(Default)]
pub(crate) struct PinChanges {
    // Count requests before the writer combines them into one push.
    #[cfg(test)]
    pub(super) push_requests: std::sync::atomic::AtomicUsize,
    pending: Mutex<Waiting>,
    /// Something newly waiting: the writer's next time may be sooner.
    woken: Condvar,
    /// The writer is there ([`ArmadaEngine::ensure_pin_writer`]).
    writer: std::sync::atomic::AtomicBool,
}

#[derive(Default)]
struct Waiting {
    updating: HashMap<(String, String), Updating>,
    /// Each pin's, by tree and name.
    counted: HashMap<(String, String), Pending>,
    /// Each tree's pins last pushed then, and whether a push is held for that second's end.
    pushed: HashMap<String, Pushed>,
    /// How many of each tree's pins wanted the person as they were last pushed.
    wanting: HashMap<String, usize>,
}

/// A pin's ask for the person, said by [`ArmadaEngine::pin_asked`]: its id (Activity's
/// item while it stands), its words, and what the pin waits on where the ask tells of that
/// (none: its agent's `--attention`).
pub(crate) struct PinAsk {
    pub(crate) ask_id: String,
    pub(crate) why: String,
    pub(crate) waits: Option<olo_armada_proto::PinWaitsOn>,
}

struct Updating {
    owner: String,
    report: PinUpdate,
    until: Instant,
}

impl Waiting {
    // The writer reads the whole project once, even when several reports expire together.
    fn queue_pins(&mut self, tree: &str) {
        self.pushed.entry(tree.to_owned()).or_insert_with(|| Pushed { at: Instant::now() - PINS_PUSHED_EVERY, held: false }).held = true;
    }
}

struct Pushed {
    at: Instant,
    held: bool,
}

#[derive(Clone)]
struct Pending {
    /// Its last `PinChanged` written then, as event `last_seq`.
    written: Instant,
    last_seq: Option<u64>,
    /// Changes since, not yet written, from `first_ms` on, the last by `by`.
    count: u32,
    first_ms: i64,
    title: String,
    by: Actor,
    /// The one person who made every change counted, where one did: no news to them.
    sole: Option<String>,
    /// Who made every change counted, an agent or a person, where one did: said to have made
    /// them only then.
    alone: Option<String>,
    /// The marks people put on `last_seq`'s item while these changes were counted on it
    /// (the list shows them there): theirs on the events they are written as, so what a
    /// person has seen is no news to them. A change after is.
    marked: Marks,
}

/// A person's marks on a pin's counted changes: how many of them they had seen as they
/// marked the row seen (0: they marked it unseen), when the first they haven't seen came,
/// and archived.
#[derive(Clone, Debug, Default)]
struct Mark {
    seen: Option<u32>,
    from_ms: i64,
    archived: Option<bool>,
}

/// Each person's [`Mark`], by person.
type Marks = HashMap<String, Mark>;

/// Who did something Activity lists (changed a pin, asked for a decision): an agent (its
/// handle and id) or a person (their name: what they did comes to them seen; and how the
/// host knew them, kept with it).
#[derive(Clone, Debug, Default)]
pub(crate) struct Actor {
    pub handle: Option<String>,
    pub agent_id: Option<String>,
    pub person: Option<String>,
    pub known: Option<KnownBy>,
}

impl Actor {
    /// `payload` (an object) with who did it, where a person did: their name and how the
    /// host knew them (`by_person`, `by_known`). Nothing where an agent did.
    pub(crate) fn said_in(&self, mut payload: serde_json::Value) -> serde_json::Value {
        if let (Some(person), Some(map)) = (self.person.as_ref(), payload.as_object_mut()) {
            map.insert("by_person".into(), person.clone().into());
            if let Some(known) = self.known.and_then(|k| serde_json::to_value(k).ok()) {
                map.insert("by_known".into(), known);
            }
        }
        payload
    }
}

/// A pin's counted changes, to be written: its tree and name, and what was counted.
type Counted = ((String, String), Pending);

impl PinChanges {
    /// The writer's own ([`ArmadaEngine::ensure_pin_writer`]): each pin's counted changes
    /// written once [`PIN_CHANGES_EVERY`] has passed since its last, and each tree's held
    /// push made once [`PINS_PUSHED_EVERY`] has, until nothing waits or the engine is gone.
    fn write_when_due(&self, engine: &std::sync::Weak<ArmadaEngine>) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            // (A pin written a minute ago and not changed since is forgotten; a tree pushed a
            // second ago with nothing held, too.)
            pending.counted.retain(|_, p| p.count > 0 || now.duration_since(p.written) < PIN_CHANGES_EVERY);
            pending.pushed.retain(|_, p| p.held || now.duration_since(p.at) < PINS_PUSHED_EVERY);
            let mut expired = HashSet::new();
            pending.updating.retain(|(tree, _), update| {
                if update.until <= now {
                    expired.insert(tree.clone());
                    return false;
                }
                true
            });
            for tree in expired {
                pending.queue_pins(&tree);
            }
            let writes = pending.counted.values().filter(|p| p.count > 0).map(|p| p.written + PIN_CHANGES_EVERY);
            let next = writes.chain(pending.updating.values().map(|u| u.until)).chain(pending.pushed.values().filter(|p| p.held).map(|p| p.at + PINS_PUSHED_EVERY)).min();
            let Some(at) = next.filter(|_| engine.strong_count() > 0) else {
                // (Said gone under the lock: a pin counted after it starts a writer again.)
                self.writer.store(false, std::sync::atomic::Ordering::SeqCst);
                return;
            };
            if at > now {
                pending = match self.woken.wait_timeout(pending, at - now) {
                    Ok((guard, _)) => guard,
                    Err(e) => e.into_inner().0,
                };
                continue;
            }
            let due: Vec<Counted> = pending
                .counted
                .iter_mut()
                .filter(|(_, p)| p.count > 0 && now.duration_since(p.written) >= PIN_CHANGES_EVERY)
                .map(|(k, p)| {
                    let out = (k.clone(), p.clone());
                    p.count = 0;
                    p.written = now;
                    p.marked.clear();
                    out
                })
                .collect();
            let pushes: Vec<String> = pending
                .pushed
                .iter_mut()
                .filter(|(_, p)| p.held && now.duration_since(p.at) >= PINS_PUSHED_EVERY)
                .map(|(tree, p)| {
                    p.held = false;
                    p.at = now;
                    tree.clone()
                })
                .collect();
            drop(pending);
            let mut written = Vec::new();
            if let Some(engine) = engine.upgrade() {
                for (key, p) in due {
                    written.push((engine.write_pin_changed(&key.0, &key.1, &p), key));
                }
                // (The newest: read as it is pushed, each source's state as it is now laid
                // over them.)
                for tree in pushes {
                    let _writing = engine.pin_writes.lock().unwrap_or_else(|e| e.into_inner());
                    if let Ok(pins) = engine.db.list_pins(&tree) {
                        engine.broadcast(ServerPush::PinsUpdated { tree_id: tree, pins: engine.pin_snapshot(pins) });
                    }
                }
            }
            pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            for (seq, key) in written {
                if let Some(p) = pending.counted.get_mut(&key) {
                    p.last_seq = seq.or(p.last_seq);
                }
            }
        }
    }
}

impl ArmadaEngine {
    pub(super) fn report_pin_update(&self, pin: &PinInfo, report: PinUpdate) {
        let mut pending = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner());
        let update = Updating { owner: pin.owner.clone(), report, until: Instant::now() + Duration::from_secs(300) };
        pending.updating.insert((pin.tree_id.clone(), pin.name.clone()), update);
        pending.queue_pins(&pin.tree_id);
        drop(pending);
        self.ensure_pin_writer();
    }

    pub(super) fn clear_pin_update(&self, tree: &str, name: &str) {
        let mut pending = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.updating.remove(&(tree.to_owned(), name.to_owned())).is_some() {
            pending.queue_pins(tree);
            drop(pending);
            self.ensure_pin_writer();
        }
    }

    pub(super) fn end_pin_updates(&self, tree: &str, handle: &str) {
        let mut pending = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner());
        let before = pending.updating.len();
        pending.updating.retain(|(t, _), u| t != tree || (u.owner != handle && u.report.by != handle));
        if before != pending.updating.len() {
            pending.queue_pins(tree);
            drop(pending);
            self.ensure_pin_writer();
        }
    }

    pub(super) fn check_pin_ready(&self, tree: &str, name: &str) -> Result<(), (String, String)> {
        let pending = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.updating.get(&(tree.to_owned(), name.to_owned())).is_some_and(|u| u.until > Instant::now()) {
            return Err(("pin_updating".into(), format!("The pin “{name}” is updating. Check it again before sending your answer.")));
        }
        Ok(())
    }

    fn pin_snapshot(&self, pins: Vec<PinInfo>) -> Vec<PinInfo> {
        let mut pins = self.sources_as_they_are(pins);
        self.show_pin_updates(&mut pins);
        pins
    }

    pub(super) fn show_pin_updates(&self, pins: &mut [PinInfo]) {
        let pending = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.updating.is_empty() {
            return;
        }
        let now = Instant::now();
        for pin in pins {
            pin.updating = pending.updating.get(&(pin.tree_id.clone(), pin.name.clone())).filter(|u| u.owner == pin.owner && u.until > now).map(|u| u.report.clone());
        }
    }

    /// The person a request of `caller`'s is from, for their marks and as what they do is
    /// said to be theirs: the one a bridge connecting a person from elsewhere stamped on it
    /// (from the key it took them by, whatever the app said); on this computer, the handle
    /// its app gives, else the account (`oa` in a shell, an app with no handle). A person
    /// known by a key and an app of this computer by the same handle are one person, with
    /// one set of marks: each record says how the host knew them ([`Self::known_of`]).
    /// The first time an app of this computer is used by a handle that isn't the account's,
    /// the account's marks are carried over to it, once ([`crate::db::Db::carry_marks`]).
    /// Only ever of a person's request: an agent's has no user (`handle` drops it).
    pub(crate) fn person_of(&self, caller: &CallerContext) -> String {
        let Some(user) = caller.user.as_ref().filter(|u| !u.handle.trim().is_empty()) else { return self.user_name.clone() };
        let handle = user.handle.trim();
        if matches!(user.auth_level, AuthLevel::LocalPeer { .. }) && handle != self.user_name {
            let mut carried = self.marks_carried.lock().unwrap_or_else(|e| e.into_inner());
            if !carried.contains(handle) {
                match self.db.carry_marks(&self.user_name, handle) {
                    Ok(_) => {
                        carried.insert(handle.to_owned());
                    }
                    Err(e) => tracing::warn!("the account's Activity marks weren't carried over to a person of this computer: {e}"),
                }
            }
        }
        handle.to_owned()
    }

    /// How the host knew the person a request of `caller`'s is from ([`Self::person_of`]):
    /// as their connection says; this computer where it says no one.
    pub(crate) fn known_of(caller: &CallerContext) -> KnownBy {
        caller.user.as_ref().filter(|u| !u.handle.trim().is_empty()).map_or(KnownBy::ThisComputer, |u| KnownBy::from(&u.auth_level))
    }

    /// Who `caller` is, acting: its agent, else its person. (In a frame of its own: an
    /// agent's record is large, and `dispatch`'s frame holds every arm's.)
    #[inline(never)]
    pub(crate) fn acting(&self, caller: &CallerContext) -> Result<Actor, (String, String)> {
        let agent = self.resolve_caller_agent(caller)?;
        Ok(self.actor_of(caller, agent.as_ref()))
    }

    /// Who is acting: `agent` where an agent asks, else `caller`'s person.
    pub(crate) fn actor_of(&self, caller: &CallerContext, agent: Option<&crate::db::StoredAgent>) -> Actor {
        match agent {
            Some(agent) => Actor { handle: Some(agent.manifest.handle.clone()), agent_id: Some(agent.agent_id.clone()), person: None, known: None },
            None => Actor { person: Some(self.person_of(caller)), known: Some(Self::known_of(caller)), ..Actor::default() },
        }
    }

    /// An entry put under the Status Board's Decisions for Owner (`entry_id`, by `by`):
    /// asked of the person, an item of Activity until it leaves that section.
    pub(crate) fn decision_asked(&self, tree: &str, by: &Actor, entry_id: &str, text: &str) {
        let summary = format!("{} asks you to decide: {}", said_by(by), crate::engine::hooks::one_line(text, 200));
        let payload = by.said_in(serde_json::json!({ "entry_id": entry_id, "text": text }));
        let _ = self.emit(tree, by.agent_id.as_deref(), by.handle.as_deref(), EventKind::DecisionAsked, summary, payload, None);
    }

    /// Pin `name` of `tree` asks for the person (`EventKind::PinAsked`, by its owner or the
    /// tree's lead), or the person is told what it waits on (`waits`: its kind's data
    /// says): an item of Activity's Wants You while the ask stands (or what it told of
    /// still waits), answered by the person who presses the pin or says Got It (a
    /// `PersonActed` about `pin-ask:ASK_ID`). Each app says it as it says what arrives.
    pub(crate) fn pin_asked(&self, tree: &str, by: &Actor, name: &str, title: &str, ask: &PinAsk) {
        let summary = pin_ask_line(&said_by(by), title, &ask.why, ask.waits);
        let mut payload = serde_json::json!({ "name": name, "title": title, "why": ask.why, "ask_id": ask.ask_id });
        if let Some(on) = ask.waits {
            payload["waits"] = serde_json::to_value(on).unwrap_or_default();
        }
        let _ = self.emit(tree, by.agent_id.as_deref(), by.handle.as_deref(), EventKind::PinAsked, summary, by.said_in(payload), None);
    }

    /// Pin `name` of `tree` made (`EventKind::PinAdded`) or removed (`PinRemoved`), told at
    /// once; a removal first writes what was counted of its changes.
    pub(crate) fn pin_told(&self, tree: &str, name: &str, title: &str, kind: EventKind, by: &Actor) {
        if kind == EventKind::PinRemoved {
            let counted = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner()).counted.remove(&(tree.to_owned(), name.to_owned()));
            if let Some(p) = counted.filter(|p| p.count > 0) {
                self.write_pin_changed(tree, name, &p);
            }
        }
        let did = if kind == EventKind::PinAdded { "pinned" } else { "removed the pin" };
        let summary = format!("{} {did} “{title}”", said_by(by));
        let payload = by.said_in(serde_json::json!({ "name": name, "title": title }));
        let _ = self.emit(tree, by.agent_id.as_deref(), by.handle.as_deref(), kind, summary, payload, None);
    }

    /// Pin `name` of `tree` changed: told at once where none was told of it in the last
    /// [`PIN_CHANGES_EVERY`], else counted, and written as one event when that has passed
    /// (or as the daemon is updated: [`Self::write_counted_pin_changes`]).
    pub(crate) fn pin_changed(&self, tree: &str, name: &str, title: &str, by: Actor) {
        let key = (tree.to_owned(), name.to_owned());
        let now = Instant::now();
        let mut pending = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner());
        match pending.counted.get_mut(&key) {
            Some(p) if now.duration_since(p.written) < PIN_CHANGES_EVERY => {
                let first = p.count == 0;
                let was_sole = p.sole.is_some();
                let at = now_ms();
                let me = said_by(&by);
                if first {
                    p.first_ms = at;
                    p.sole = by.person.clone();
                    p.alone = Some(me);
                } else {
                    if p.sole != by.person {
                        p.sole = None;
                    }
                    if p.alone.as_deref() != Some(me.as_str()) {
                        p.alone = None;
                    }
                }
                // (News to someone who had seen the row as it stood: the first change counted
                // since it was written, one by another than the one person who made the
                // rest, or the first after a person saw every one counted. A person who had,
                // making this one, still has: their own is no news to them.)
                let mut news = first || (was_sole && p.sole.is_none());
                for (person, m) in p.marked.iter_mut().filter(|(_, m)| m.seen == Some(p.count)) {
                    if by.person.as_deref() == Some(person.as_str()) {
                        m.seen = Some(p.count + 1);
                    } else {
                        m.from_ms = at;
                        news = true;
                    }
                }
                p.count += 1;
                p.title = title.to_owned();
                p.by = by;
                drop(pending);
                // (Newly counted: a time for the writer to be told of. The rest wake nothing.)
                if first {
                    self.ensure_pin_writer();
                }
                if news {
                    self.broadcast(ServerPush::PinNews { tree_id: tree.to_owned(), name: name.to_owned() });
                }
            }
            _ => {
                let one = Pending { written: now, last_seq: None, count: 1, first_ms: now_ms(), title: title.to_owned(), sole: by.person.clone(), alone: Some(said_by(&by)), by, marked: Marks::new() };
                // (Counted changes whose minute has passed, the writer not yet there (or not
                // started): written first, with their marks, this one the first of the next
                // minute. Replaced, they were never written.)
                let stands = pending.counted.insert(key.clone(), Pending { count: 0, ..one.clone() }).filter(|p| p.count > 0);
                drop(pending);
                if let Some(stands) = stands {
                    self.write_pin_changed(tree, name, &stands);
                }
                let seq = self.write_pin_changed(tree, name, &one);
                if let Some(p) = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner()).counted.get_mut(&key) {
                    p.last_seq = seq.or(p.last_seq);
                }
            }
        }
    }

    /// Every pin's changes counted and not yet written, written now: as the daemon hands
    /// itself over to its next build (none is held across). A daemon stopped otherwise
    /// writes none: those changes' count is lost, the pins themselves kept.
    pub fn write_counted_pin_changes(&self) {
        let counted: Vec<Counted> = {
            let mut pending = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner());
            let out = pending.counted.iter().filter(|(_, p)| p.count > 0).map(|(k, p)| (k.clone(), p.clone())).collect();
            pending.counted.clear();
            out
        };
        self.pin_changes.woken.notify_all();
        for ((tree, name), p) in counted {
            self.write_pin_changed(&tree, &name, &p);
        }
    }

    /// Tree `tree`'s pins changed (`pins`, as they are now): pushed to the apps at once where
    /// none were in the last [`PINS_PUSHED_EVERY`], else held, and the newest pushed at its
    /// end. (Held as the daemon is updated, none is: the apps read every pin as they
    /// connect again.)
    pub(crate) fn pins_pushed(&self, tree: &str, pins: &[olo_armada_proto::PinInfo]) {
        #[cfg(test)]
        self.pin_changes.push_requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let now = Instant::now();
        let mut pending = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner());
        // (How many want the person changed (one asks or waits, or no longer): the project's
        // row in each app says it, so the projects are told again. Once for a tree whose
        // pins want them as the daemon starts.)
        let wanting = pins.iter().filter(|p| p.wants_person()).count();
        let changed = pending.wanting.insert(tree.to_owned(), wanting).map_or(wanting > 0, |was| was != wanting);
        match pending.pushed.get_mut(tree) {
            Some(p) if now.duration_since(p.at) < PINS_PUSHED_EVERY => {
                let first = !std::mem::replace(&mut p.held, true);
                drop(pending);
                if first {
                    self.ensure_pin_writer();
                }
            }
            _ => {
                pending.pushed.insert(tree.to_owned(), Pushed { at: now, held: false });
                drop(pending);
                // (Each source's state as it is now laid over them, as `PinList` lays it: its
                // lock taken with nothing held. Nothing pushes holding it.)
                self.broadcast(ServerPush::PinsUpdated { tree_id: tree.to_owned(), pins: self.pin_snapshot(pins.to_vec()) });
            }
        }
        if changed {
            self.projects_changed();
        }
    }

    /// `p`'s changes of pin `name` written, the marks people put on them while counted put
    /// on them before any app hears of it; the last one's seq. One event, or one for each
    /// part of them someone saw and the rest they didn't (so a row's count is of what each
    /// has not seen, as it was while they were counted).
    fn write_pin_changed(&self, tree: &str, name: &str, p: &Pending) -> Option<u64> {
        let mut cuts: Vec<u32> = p.marked.values().filter_map(|m| m.seen).filter(|&k| k > 0 && k < p.count).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let (mut from, mut last) = (0, None);
        for to in cuts.into_iter().chain(std::iter::once(p.count)) {
            let first_ms = if from == 0 { p.first_ms } else { p.marked.values().filter(|m| m.seen == Some(from)).map(|m| m.from_ms).min().unwrap_or(p.first_ms) };
            let marks: Vec<(&str, Option<bool>, Option<bool>)> = p
                .marked
                .iter()
                .map(|(person, m)| {
                    let seen = match m.seen {
                        // (Made new again: the whole run, by the last part's mark.)
                        Some(0) => (to == p.count).then_some(false),
                        Some(k) => (k >= to).then_some(true),
                        None => None,
                    };
                    (person.as_str(), seen, m.archived)
                })
                .collect();
            last = self.write_pin_part(tree, name, p, to - from, first_ms, &marks).or(last);
            from = to;
        }
        last
    }

    /// `count` of `p`'s changes of pin `name`, the first at `first_ms`, written as one event
    /// with `marks` (person, seen, archived) on it; its seq.
    fn write_pin_part(&self, tree: &str, name: &str, p: &Pending, count: u32, first_ms: i64, marks: &[(&str, Option<bool>, Option<bool>)]) -> Option<u64> {
        let title = &p.title;
        // (Said to be its last changer's only where every change in it was theirs, and seen by
        // them as it is written only then.)
        let others = p.alone.is_none();
        let summary = changed_line(if others { None } else { p.alone.as_deref() }, &said_by(&p.by), title, count);
        let payload = p.by.said_in(serde_json::json!({ "name": name, "title": title, "count": count, "first_ms": first_ms, "by_others_too": others }));
        let ev = self.db.append_event(tree, p.by.agent_id.as_deref(), p.by.handle.as_deref(), EventKind::PinChanged, summary, payload, None).ok()?;
        for &(person, seen, archived) in marks.iter().filter(|m| m.1.is_some() || m.2.is_some()) {
            let _ = self.db.mark_activity(tree, person, &[ev.seq], seen, archived);
        }
        let seq = ev.seq;
        self.broadcast(ServerPush::Event(ev));
        Some(seq)
    }

    /// `person`'s marks put on `seqs` of `tree`: kept for the counted changes of each pin
    /// shown on one of them, till they are written.
    fn pin_changes_marked(&self, tree: &str, person: &str, seqs: &[u64], seen: Option<bool>, archived: Option<bool>) {
        let mut pending = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner());
        for ((t, _), p) in pending.counted.iter_mut() {
            if t == tree && p.count > 0 && p.last_seq.is_some_and(|s| seqs.contains(&s)) {
                let m = p.marked.entry(person.to_owned()).or_default();
                match seen {
                    Some(true) => m.seen = Some(p.count),
                    Some(false) => m.seen = Some(0),
                    None => {}
                }
                m.archived = archived.or(m.archived);
            }
        }
    }

    /// The thread that writes counted changes and makes held pushes, started where none is
    /// (else told of something newly waiting): asleep until the earliest is due, woken by
    /// nothing else, gone when nothing waits. It holds what waits alone, and the engine
    /// only to write and push.
    fn ensure_pin_writer(&self) {
        use std::sync::atomic::Ordering;
        let changes = std::sync::Arc::clone(&self.pin_changes);
        if changes.writer.swap(true, Ordering::SeqCst) {
            changes.woken.notify_all();
            return;
        }
        let weak = self.self_weak.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let started = std::thread::Builder::new().name("armada-pin-changes".into()).spawn({
            let changes = std::sync::Arc::clone(&changes);
            move || changes.write_when_due(&weak)
        });
        if started.is_err() {
            changes.writer.store(false, Ordering::SeqCst);
        }
    }
}

/// What a pin's ask says, in Activity and its note: `who` asks the person to look at pin
/// `title`, or (`waits`) its kind's data waits on their answer or approval, with `why`.
fn pin_ask_line(who: &str, title: &str, why: &str, waits: Option<olo_armada_proto::PinWaitsOn>) -> String {
    use olo_armada_proto::PinWaitsOn;
    let line = match waits {
        Some(PinWaitsOn::Answer) => format!("{who} waits for your answer on the pin “{title}”"),
        Some(PinWaitsOn::Approval) => format!("{who} waits for your approval of the pin “{title}”"),
        _ => format!("{who} asks you to look at the pin “{title}”"),
    };
    if why.is_empty() { line } else { format!("{line}: {why}") }
}

fn said_by(by: &Actor) -> String {
    by.handle.clone().or_else(|| by.person.clone()).unwrap_or_else(|| "someone".into())
}

/// Activity's requests: a page of a tree's list, and a person's marks on it.
pub(crate) fn request(engine: &ArmadaEngine, who: &Who, caller: &CallerContext, req: Request) -> Result<ResponseData, (String, String)> {
    let dbe = |e: crate::db::DbError| e.refusal();
    match req {
        Request::ActivityList { tree_id, kinds, archived, before_seq, limit, news_after, sort, skip } => {
            let asked = Asked { kinds: &kinds, archived, before_seq, limit, news_after, sort, skip };
            Ok(ResponseData::Activity(engine.activity_page(who, caller, &tree_id, &asked).map_err(dbe)?))
        }
        Request::ActivityMark { tree_id, seqs, seen, archived } => {
            if matches!(who, Who::Agent(_)) {
                return Err(("persons_marks".into(), "what is seen and archived in Activity is a person's: an agent has no marks".into()));
            }
            // (No more than a list reaches: a mark is one transaction, held as long as it has
            // events to mark.)
            if seqs.len() > ACTIVITY_REACH {
                return Err(("too_many".into(), format!("at most {ACTIVITY_REACH} items are marked at once (a list reaches no more): {} were given", seqs.len())));
            }
            let person = engine.person_of(caller);
            engine.db.mark_activity(&tree_id, &person, &seqs, seen, archived).map_err(dbe)?;
            engine.pin_changes_marked(&tree_id, &person, &seqs, seen, archived);
            Ok(ResponseData::Ok)
        }
        Request::ActivityDetail { tree_id, seq } => Ok(ResponseData::ActivityDetail(engine.activity_detail(who, caller, &tree_id, seq)?)),
        _ => Err(("bad_request".into(), "not an Activity request".into())),
    }
}

/// What a page is asked for ([`Request::ActivityList`]).
struct Asked<'a> {
    kinds: &'a [ActivityKind],
    archived: bool,
    before_seq: Option<u64>,
    limit: u32,
    news_after: Option<u64>,
    sort: Option<ActivitySort>,
    skip: u32,
}

/// An item as the list first knows it, from its events' Activity columns and marks alone:
/// enough to filter, count and page every item the list reaches; its words are read for
/// those a page shows.
struct Row {
    seq: u64,
    kind: ActivityKind,
    /// The agent it is of (who may see it).
    by: Option<String>,
    /// What its event is about ([`act`]): an approval's, a question's or a decision's id,
    /// where it asks one (whoever answered it is said with it).
    key: Option<String>,
    seen: bool,
    archived: bool,
    of: Of,
}

enum Of {
    /// Made from its event.
    Event,
    /// A pin's changes in a row: how many, from when (the event whose `first_ms` it is), who
    /// made them all where one did, and who made the last where it is counted, not yet
    /// written (else the newest event's).
    Run { count: u64, since: u64, pending_ms: Option<i64>, alone: Option<String>, last: Option<String> },
    /// A top-level agent waiting for its person.
    Waiting,
}

/// What the page's items need of the tree as it is now: names and states, never a record.
struct Now {
    agents: HashMap<String, AgentNow>,
    /// The agents whose run is cut off from the daemon now ([`crate::endpoints::Endpoint::cut_off`]).
    cut_off: HashSet<String>,
    /// The page's files still on the host, whole; and the ids of all of them.
    files: HashMap<String, olo_armada_proto::files::Delivery>,
    file_ids: HashSet<String>,
    pins: HashSet<String>,
    /// The asks of the tree's pins that stand now (`pin-ask:ID`'s ID), each with its why as
    /// it is now: an ask's item is open while it stands, in its latest words.
    pin_asks: HashMap<String, String>,
    decisions: HashSet<String>,
    /// Who answered each approval, question and decision of the page, where a person did.
    answers: HashMap<String, (u64, PersonNamed)>,
    /// Message ids named by unknown-screen stall items on this page that are still undelivered.
    kept_msg_ids: HashSet<String>,
    /// Latest movement or lifecycle event seq per `agent_id` for stalled agents on this page.
    moved_seq: HashMap<String, u64>,
    /// Highest unknown-screen stall seq already cleared by movement in the live run per handle.
    stall_cleared_seq: HashMap<String, u64>,
    /// Handles whose live PTY is currently at its harness's input prompt.
    at_prompt: HashSet<String>,
    /// Current host pieces snapshot so resolved host-update items show as answered.
    host_pieces: Option<olo_armada_proto::HostPiecesStatus>,
}

impl ArmadaEngine {
    /// What a person did to agent `handle` of `tree` that makes no event of its own
    /// ([`EventKind::PersonActed`]: stopped, removed, a setting changed, …), `what` its
    /// payload's own part (`did`, a word, and what goes with it) and `line` what they did,
    /// said after their name ("turned Auto Approve on for b-api"); `about` what it is about
    /// where it isn't the agent (a question's id). Written only where `by` is a person: an
    /// agent's acts are said by their own events, and the daemon's own (Auto Approve's
    /// answer, Keep It Going's nudge) are no person's.
    pub(crate) fn person_acted(&self, tree: &str, handle: &str, by: &Actor, about: Option<&str>, line: &str, what: serde_json::Value) {
        self.person_did(tree, Some(handle), by, about.unwrap_or(handle), line, what);
    }

    /// What a person did to project `tree` itself, no agent's ([`EventKind::PersonActed`],
    /// about `project:TREE`, which no handle can be): made it, renamed it, gave it another
    /// folder, made or changed it from a manifest. As [`Self::person_acted`], written only
    /// where `by` is a person (the daemon's own settle of the old tree of terminals is no
    /// one's); its item goes to no agent when pressed, there being none it is about.
    pub(crate) fn person_acted_on_project(&self, tree: &str, by: &Actor, line: &str, what: serde_json::Value) {
        let created = what["did"] == "made";
        self.person_did(tree, None, by, &format!("project:{tree}"), line, what);
        if created {
            self.announce_existing_holds(tree);
        }
    }

    fn person_did(&self, tree: &str, handle: Option<&str>, by: &Actor, about: &str, line: &str, what: serde_json::Value) {
        let Some(person) = by.person.as_deref() else { return };
        let mut payload = by.said_in(serde_json::json!({ "about": about }));
        if let (Some(map), serde_json::Value::Object(what)) = (payload.as_object_mut(), what) {
            map.extend(what);
        }
        let agent_id = handle.and_then(|h| self.db.get_agent(tree, h).ok()).map(|a| a.agent_id);
        let _ = self.emit(tree, agent_id.as_deref(), handle, EventKind::PersonActed, format!("{person} {line}"), payload, None);
    }

    /// An older database's history read for Activity, once after an update, on a thread of
    /// its own, once the daemon answers ([`crate::db::Db::fill_activity_step`]): a step at a
    /// time, the database's lock let go between them, apps told how far it has come at most
    /// once a second and as it ends (`ServerPush::ActivityRead`), when they ask their lists
    /// again. Nothing where there is none to read. A step that fails stops it, said in the
    /// journal: the next start goes on from the last step done.
    pub fn start_activity_read(self: &std::sync::Arc<Self>) {
        let Some((_, of)) = self.db.activity_filling() else { return };
        let me = std::sync::Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("armada-activity-read".into()).spawn(move || {
            let started = Instant::now();
            let mut state = crate::db::FillState::default();
            let mut told = Instant::now();
            loop {
                let Some(eng) = me.upgrade() else { return };
                match eng.db.fill_activity_step(&mut state, crate::db::FILL_BATCH) {
                    Ok(true) => {
                        if told.elapsed() >= Duration::from_secs(1)
                            && let Some((read, of)) = eng.db.activity_filling()
                        {
                            eng.broadcast(ServerPush::ActivityRead { read, of });
                            told = Instant::now();
                        }
                    }
                    Ok(false) => {
                        eng.broadcast(ServerPush::ActivityRead { read: of, of });
                        tracing::info!(events = of, secs = started.elapsed().as_secs_f64(), "read the history for Activity");
                        return;
                    }
                    Err(e) => {
                        tracing::warn!("reading the history for Activity stopped: {e}; the next start goes on from where it stopped");
                        return;
                    }
                }
                drop(eng);
                // (Whoever waits on the lock has it first.)
                std::thread::sleep(Duration::from_millis(1));
            }
        });
    }

    /// Standing per-handle lookup keys fetched past [`ACTIVITY_REACH`] on full pages:
    /// unsure conversations and repeat or failed Codex content-filter stops waiting for a person.
    pub(super) fn activity_choosing_keys(&self, tree: &str, agents: &HashMap<String, AgentNow>) -> Vec<String> {
        agents
            .values()
            .filter(|a| a.unsure_at_ms.is_some())
            .map(|a| format!("conversation:{}", a.handle))
            .chain(
                agents
                    .values()
                    .filter(|a| {
                        matches!(a.state, AgentState::ContentFiltered { .. })
                            || (!runs_again(Some(&a.state))
                                && self
                                    .codex_filter_episode(tree, &a.handle, &a.agent_id)
                                    .is_some_and(|ep| ep.phase == super::codex_filter_handover::Phase::StoppedForHuman))
                    })
                    .map(|a| format!("codex_filter_handover:{}", a.handle)),
            )
            .collect()
    }

    /// A page of `tree`'s Activity for `who` ([`Request::ActivityList`]). Every item the list
    /// reaches is known first by its event's Activity columns and the person's marks (read
    /// by their own index, never past them, whatever else the tree has done), so the counts
    /// are whole; then what `who` may see is kept, the page is cut, and only the page's
    /// events are read whole and said. Names and states of the tree's agents, pins,
    /// decisions and files are read, never their records; the lock is taken by each read
    /// alone, and the words are made after it.
    fn activity_page(&self, who: &Who, caller: &CallerContext, tree: &str, asked: &Asked<'_>) -> Result<ActivityPage, crate::db::DbError> {
        // (An older history still being read, once after an update: nothing listed from part
        // of it, and how far it has come said.)
        if let Some((read, of)) = self.db.activity_filling() {
            return Ok(ActivityPage { marked: matches!(who, Who::Person), reading: Some(ActivityReading { read, of }), ..ActivityPage::default() });
        }
        let person = matches!(who, Who::Person).then(|| self.person_of(caller));
        // (An agent's marks are no one's: read as a name no person has.)
        let marks_of = person.as_deref().unwrap_or("\u{0}");
        let agents: HashMap<String, AgentNow> = self.db.agents_now(tree)?.into_iter().map(|a| (a.handle.clone(), a)).collect();
        let file_ids = self.db.delivery_ids_of(tree)?;
        let decisions = self.db.decision_ids(tree)?;
        let pins = self.db.pin_names(tree)?;
        let pin_asks = self.db.pin_asks(tree)?;
        let reach = self.db.activity_reach(tree, marks_of, ACTIVITY_REACH)?;
        let full = reach.len() == ACTIVITY_REACH;
        let mut rows: Vec<Row> = Vec::with_capacity(reach.len() + pins.len());
        let mut keys: HashSet<(String, String)> = HashSet::new();
        for r in reach {
            take(&mut rows, &mut keys, r);
        }
        // (What is still asked of the person, or still on the host, is listed however far
        // back it was: a decision under Decisions, an approval or a question its agent stands
        // on, a file. Past the reach, by what it is about.)
        if full {
            let choosing = self.activity_choosing_keys(tree, &agents);
            let standing: Vec<&str> = agents
                .values()
                .filter_map(|a| match &a.state {
                    AgentState::WaitingApproval(b) => Some(b.approval_id.as_str()),
                    AgentState::WaitingQuestion(q) | AgentState::QueuedQuestion(q) => Some(q.question_id.as_str()),
                    _ => None,
                })
                .chain(decisions.iter().map(String::as_str))
                .chain(choosing.iter().map(String::as_str))
                .filter(|k| !keys.contains(&(act::WANTS.to_owned(), (*k).to_owned())))
                .collect();
            let files: Vec<&str> = file_ids.iter().map(String::as_str).filter(|k| !keys.contains(&(act::FILE.to_owned(), (*k).to_owned()))).collect();
            let mut older = self.db.activity_by_keys(tree, marks_of, act::WANTS, &standing)?;
            older.extend(self.db.activity_by_keys(tree, marks_of, act::FILE, &files)?);
            for r in older {
                take(&mut rows, &mut keys, r);
            }
        }
        // (A pin's changes in a row, nothing else of that pin between them, are one item:
        // new while any is unseen, its count of those while there are any, of all of them
        // otherwise. What is counted and not yet written is on it too.)
        // (Each pin's counted changes: how many, how many of them the person has seen, when
        // the first they haven't came, the event they are shown on, who made them all where
        // one did, and who made the last.)
        let counted: HashMap<String, Counting> = {
            let pending = self.pin_changes.pending.lock().unwrap_or_else(|e| e.into_inner());
            pending
                .counted
                .iter()
                .filter(|((t, _), p)| t == tree && p.count > 0)
                .map(|((_, name), p)| {
                    let m = p.marked.get(marks_of);
                    let said = m.and_then(|m| m.seen);
                    // (A person's own changes are no news to them, unless they made them so.)
                    let seen = if p.sole.as_deref() == Some(marks_of) && said != Some(0) { p.count } else { said.unwrap_or(0) };
                    let from_ms = m.filter(|_| seen > 0).map_or(p.first_ms, |m| m.from_ms);
                    (name.clone(), Counting { n: u64::from(p.count), seen: u64::from(seen), from_ms, last_seq: p.last_seq, alone: p.alone.clone(), last: said_by(&p.by) })
                })
                .collect()
        };
        for name in &pins {
            let Some(run) = self.db.pin_run(tree, marks_of, name)? else { continue };
            let pending = counted.get(name).filter(|c| c.last_seq == Some(run.head.seq));
            let (mut count, mut since, mut seen) = if run.unseen > 0 { (run.unseen, run.unseen_from.unwrap_or(run.from), false) } else { (run.total, run.from, true) };
            let mut pending_ms = None;
            // (Who made all the changes the row counts, where one did: the run's from where it
            // counts them, the counted ones', or both where they agree.)
            let mut alone = run.by.clone().filter(|_| (if person.is_some() { since } else { run.from }) >= run.by_from);
            if let Some(c) = pending {
                let unseen = c.n - c.seen;
                match (seen, unseen) {
                    // (Seen as it stood, what was counted with it too: no news.)
                    (true, 0) => count += c.n,
                    // (Seen before these came: they are the news.)
                    (true, _) => (count, seen, pending_ms) = (unseen, false, Some(c.from_ms)),
                    (false, _) => count += unseen,
                }
                since = if pending_ms.is_some() { run.head.seq } else { since };
                alone = if pending_ms.is_some() || alone == c.alone { c.alone.clone() } else { None };
            }
            let seen = person.is_some() && seen;
            let count = if person.is_some() { count } else { run.total + pending.map_or(0, |p| p.n) };
            let since = if person.is_some() { since } else { run.from };
            let by = run.head.handle.clone();
            let last = pending.map(|c| c.last.clone());
            rows.push(Row { seq: run.head.seq, kind: ActivityKind::Pin, by, key: Some(name.clone()), seen, archived: run.head.archived, of: Of::Run { count, since, pending_ms, alone, last } });
        }
        // (A top-level agent, whose lead is the person, waiting for them: one item while it
        // does, its newest turn's end.)
        let waiting: Vec<&str> = agents.values().filter(|a| a.parent.is_none() && matches!(a.state, AgentState::Idle) && a.wait_state == WaitState::WaitingForLead).map(|a| a.handle.as_str()).collect();
        for r in self.db.activity_by_keys(tree, marks_of, act::IDLE, &waiting)? {
            rows.push(Row { seq: r.seq, kind: ActivityKind::Agent, by: r.handle, key: None, seen: r.seen, archived: r.archived, of: Of::Waiting });
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r.seq));
        rows.dedup_by_key(|r| r.seq);
        // (An app below the wire's level 3 knows no People item: it would list each as one
        // it can't say, and count it. It is sent none.)
        if caller.wire.unwrap_or(0) < PEOPLE_ITEMS_WIRE {
            rows.retain(|r| r.kind != ActivityKind::People);
        }
        if let Who::Agent(me) = who
            && self.tree_owner(tree).as_deref() != Some(me.manifest.handle.as_str())
        {
            let mine = &me.manifest.handle;
            rows.retain(|r| r.by.as_deref().is_some_and(|by| by == mine || is_below(&agents, by, mine)));
        }
        if person.is_none() {
            for r in &mut rows {
                (r.seen, r.archived) = (false, false);
            }
        }
        let newest = rows.first().map_or(0, |r| r.seq);
        let marked = person.is_some();
        // (A job someone archived has been looked at: its items, a failure's end and its
        // asking at its terminal, are drawn seen for every person, and counted and told by
        // none, for as long as it is archived. Its archive is the project's, not one
        // person's mark.)
        if marked && rows.iter().any(|r| r.kind == ActivityKind::Job) {
            let archived = self.db.archived_job_ids(tree)?;
            for r in rows.iter_mut().filter(|r| r.kind == ActivityKind::Job && r.key.as_deref().is_some_and(|id| archived.contains(id))) {
                r.seen = true;
            }
        }
        // (The pins the person hasn't seen as they are, for the Pins tab: a pin there now
        // whose newest pinning (the add, as it is there) or run of changes isn't seen.)
        // (Two events a pin at most, its newest pinning and its run (`pin_run`, one a pin),
        // and the newest `PINS_NEW_MOST` pins: what one mark takes, the rest after.)
        let mut pins_new: Vec<olo_armada_proto::activity::PinNew> = Vec::new();
        if marked {
            let mut pinned: HashSet<&str> = HashSet::new();
            let mut listed: HashMap<&str, usize> = HashMap::new();
            for r in rows.iter().filter(|r| r.kind == ActivityKind::Pin) {
                let Some(name) = r.key.as_deref().filter(|n| pins.contains(*n)) else { continue };
                let added = matches!(r.of, Of::Event);
                if (added && !pinned.insert(name)) || r.seen || r.archived {
                    continue;
                }
                let at = match listed.get(name) {
                    Some(&at) => at,
                    None if pins_new.len() >= olo_armada_proto::activity::PINS_NEW_MOST => continue,
                    None => {
                        listed.insert(name, pins_new.len());
                        pins_new.push(olo_armada_proto::activity::PinNew { name: name.to_owned(), ..Default::default() });
                        pins_new.len() - 1
                    }
                };
                pins_new[at].added |= added;
                pins_new[at].seqs.push(r.seq);
            }
        }
        // (What people did is listed, not counted, nor told as news: the tab's count and its
        // notes are what concerns the person, and a person's doings are said to them as they
        // look.)
        // (What people did and completed host-update summaries are listed quietly: not counted
        // in unseen or popped as news.)
        let counted = |r: &&Row| r.kind != ActivityKind::People && !r.key.as_deref().is_some_and(|k| k.starts_with("host_update:updated:"));
        let unseen = rows.iter().filter(counted).filter(|r| marked && !r.seen && !r.archived).count() as u32;
        // (What is new since the app last heard, whatever its filter: its notes.)
        let news: Vec<&Row> = match asked.news_after {
            Some(after) if marked => rows.iter().take_while(|r| r.seq > after).filter(counted).filter(|r| !r.seen && !r.archived).take(NEWS_MAX).collect(),
            _ => Vec::new(),
        };
        let here: Vec<&Row> = rows.iter().filter(|r| r.archived == asked.archived && (asked.kinds.is_empty() || asked.kinds.contains(&r.kind))).collect();
        let total = here.len() as u32;
        let unseen_here = here.iter().filter(|r| marked && !r.seen).count() as u32;
        let limit = if asked.limit == 0 { ACTIVITY_PAGE_MAX } else { asked.limit.min(ACTIVITY_PAGE_MAX) } as usize;
        // (What the tree is now, to say items by: the page's files and who answered its
        // asks are put on it once the page is known.)
        let cut_off = agents.keys().filter(|h| self.endpoints.get(tree, h).is_some_and(|ep| ep.cut_off().is_some())).cloned().collect();
        let mut now = Now {
            agents,
            cut_off,
            files: HashMap::new(),
            file_ids,
            pins,
            pin_asks,
            decisions,
            answers: HashMap::new(),
            kept_msg_ids: HashSet::new(),
            moved_seq: HashMap::new(),
            stall_cleared_seq: HashMap::new(),
            at_prompt: HashSet::new(),
            host_pieces: self.host_sync.snapshot(),
        };
        // (In the order a person chose, the whole list, and the page past the first `skip` of
        // it: by When, the list's own order, turned where up; by Who or What, every item said
        // first, its events read whole as a page's are, to be sorted by its words. No file's
        // delivery is read for it, a read for each: a file's note, said in its line on the
        // page, is no part of the order, and two files alike but for their notes go newest
        // first. Who answered an ask is said apart from its line and Who, and read for the
        // page alone.)
        let mut here = here;
        // The line itself can name the sender and quote the held message.
        // Hide both wherever Watch would, before sorting by the line too.
        let visible = |mut ev: ArmadaEvent| {
            if let Who::Agent(me) = who {
                self.unknown_screen_event_as_seen(me, &mut ev);
            }
            (ev.seq, ev)
        };
        let mut events: HashMap<u64, ArmadaEvent> = HashMap::new();
        match asked.sort {
            None => here.retain(|r| asked.before_seq.is_none_or(|b| r.seq < b)),
            Some(ActivitySort { by: ActivitySortBy::When, up }) => {
                if up {
                    here.reverse();
                }
            }
            Some(sort) => {
                events = self.db.events_by_seqs(tree, &seqs_of(here.iter().copied()))?.into_iter().map(visible).collect();
                let said: HashMap<u64, ActivityItem> = here.iter().filter_map(|r| Some((r.seq, item_of(r, &events, &now, false)?))).collect();
                // (One whose event is gone, removed between the reads, after the rest: its row
                // is left off the page as it would be in any order.)
                here.sort_by(|a, b| match (said.get(&a.seq), said.get(&b.seq)) {
                    (Some(x), Some(y)) => sort.cmp(x, y),
                    (x, y) => x.is_none().cmp(&y.is_none()).then(b.seq.cmp(&a.seq)),
                });
            }
        }
        let skip = if asked.sort.is_some() { asked.skip as usize } else { 0 };
        let mut page: Vec<&Row> = here.into_iter().skip(skip).take(limit + 1).collect();
        let more = page.len() > limit;
        page.truncate(limit);

        // The page's own: its events read whole (those not read to sort it), its files', and
        // said.
        let seqs: Vec<u64> = seqs_of(page.iter().chain(news.iter()).copied()).into_iter().filter(|s| !events.contains_key(s)).collect();
        if !seqs.is_empty() {
            events.extend(self.db.events_by_seqs(tree, &seqs)?.into_iter().map(visible));
        }
        let mut files = HashMap::new();
        for ev in page.iter().chain(news.iter()).filter(|r| r.kind == ActivityKind::File).filter_map(|r| events.get(&r.seq)) {
            if let Some(id) = ev.payload.get("item_id").and_then(|v| v.as_str()).filter(|id| now.file_ids.contains(*id))
                && let Some(d) = self.db.get_delivery(tree, id)?
            {
                files.insert(id.to_owned(), d);
            }
        }
        // (A turn's end told again (`corrects`) is no news to an app that had heard of the one
        // it tells again: one turn's end, one note. Its row has the later's words, and the
        // earlier's marks, `Db::write_event`.)
        let told_before = |r: &&Row| {
            matches!(r.of, Of::Waiting) && events.get(&r.seq).and_then(|e| e.payload.get("corrects")?.as_u64()).is_some_and(|c| asked.news_after.is_some_and(|after| c <= after))
        };
        let news: Vec<&Row> = news.into_iter().filter(|r| !told_before(r)).collect();
        // (Who answered what the page's Wants You items asked, where a person did: the newest
        // People event about each, read by its own index.)
        let asked_of: Vec<&str> = page.iter().chain(news.iter()).filter(|r| r.kind == ActivityKind::WantsYou).filter_map(|r| r.key.as_deref()).collect();
        let answered = self.db.activity_by_keys(tree, marks_of, act::PEOPLE, &asked_of)?;
        let answer_seqs: Vec<u64> = answered.iter().map(|r| r.seq).collect();
        let answers: HashMap<String, (u64, PersonNamed)> = self
            .db
            .events_by_seqs(tree, &answer_seqs)?
            .into_iter()
            .filter_map(|ev| {
                let key = answered.iter().find(|r| r.seq == ev.seq)?.key.clone();
                Some((key, (ev.seq, person_named(&ev)?)))
            })
            .collect();
        (now.files, now.answers) = (files, answers);
        // (For any unled unknown-screen stall on this page or its news, read the live and durable
        // evidence needed to tell whether the stall still stands or the agent has moved past it:
        // zero extra queries on pages with none.)
        let mut stall_msg_ids: Vec<String> = Vec::new();
        let mut stall_agent_ids: Vec<String> = Vec::new();
        let mut stall_handles: Vec<String> = Vec::new();
        for ev in page.iter().chain(news.iter()).filter(|r| r.kind == ActivityKind::Agent).filter_map(|r| events.get(&r.seq)) {
            if ev.kind == EventKind::DaemonNotice
                && ev.payload.get("unknown_screen_hold").and_then(|v| v.as_bool()) == Some(true)
                && ev.payload.get("no_lead").and_then(|v| v.as_bool()) == Some(true)
            {
                if let Some(arr) = ev.payload.get("msg_ids").and_then(|v| v.as_array()) {
                    stall_msg_ids.extend(arr.iter().filter_map(|v| v.as_str().map(str::to_owned)));
                }
                if let Some(handle) = ev.handle.as_deref() {
                    if !stall_handles.iter().any(|h| h == handle) {
                        stall_handles.push(handle.to_owned());
                    }
                    if let Some(aid) = ev.agent_id.as_deref().or_else(|| now.agents.get(handle).map(|a| a.agent_id.as_str()))
                        && !stall_agent_ids.iter().any(|id| id == aid)
                    {
                        stall_agent_ids.push(aid.to_owned());
                    }
                }
            }
        }
        if !stall_msg_ids.is_empty() {
            stall_msg_ids.sort();
            stall_msg_ids.dedup();
            now.kept_msg_ids = self.db.undelivered_inbox_ids(&stall_msg_ids)?;
        }
        if !stall_agent_ids.is_empty() {
            now.moved_seq = self.db.latest_agent_move_seqs(&stall_agent_ids)?;
        }
        if !stall_handles.is_empty() {
            {
                let runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
                for handle in &stall_handles {
                    if let Some(marks) = runs.get(&(tree.to_owned(), handle.clone()))
                        && marks.unknown_screen_cleared_seq > 0
                    {
                        now.stall_cleared_seq.insert(handle.clone(), marks.unknown_screen_cleared_seq);
                    }
                }
            }
            for handle in &stall_handles {
                if let Some(sess) = self.ptys.get(tree, handle)
                    && let Ok(stored) = self.db.get_agent(tree, handle)
                    && let Some(agent) = crate::harness::screen_agent(stored.manifest.cli)
                    && olo_agent_screen::at_prompt(agent, &sess.active_bottom_text(u16::MAX))
                {
                    now.at_prompt.insert(handle.clone());
                }
            }
        }
        let said = |r: &Row| {
            let mut item = item_of(r, &events, &now, marked)?;
            // Only the rows a person will receive, after access checks, sorting and paging.
            if marked && item.kind == ActivityKind::People && item.wording.is_none() {
                item.wording = people_words(events.get(&r.seq)?, &item.line).map(Box::new);
            }
            Some(item)
        };
        Ok(ActivityPage {
            items: page.into_iter().filter_map(said).collect(),
            unseen,
            unseen_here,
            total,
            more,
            marked,
            news: news.into_iter().filter_map(said).collect(),
            newest,
            reading: None,
            pins_new,
        })
    }

    /// Full preview detail for one Activity item (`seq` of `tree`): what the list row leaves
    /// out (the whole words of an approval, question, decision, person's action or agent
    /// event, and what was answered). Held to the same visibility rules as [`Self::activity_page`].
    fn activity_detail(&self, who: &Who, caller: &CallerContext, tree: &str, seq: u64) -> Result<ActivityDetail, (String, String)> {
        let dbe = |e: crate::db::DbError| e.refusal();
        let Some(ev) = self.db.events_by_seqs(tree, &[seq]).map_err(dbe)?.into_iter().next() else {
            return Err(("not_found".into(), format!("no activity item `{seq}` in `{tree}`")));
        };
        let act_info = olo_armada_proto::activity::activity_of(ev.kind, ev.handle.as_deref(), &ev.payload);
        if act_info.is_none() {
            return Err(("not_found".into(), format!("event `{seq}` is not an activity item of `{tree}`")));
        }
        let is_people = matches!(act_info, Some((act::PEOPLE, _)));
        if is_people && caller.wire.unwrap_or(0) < PEOPLE_ITEMS_WIRE {
            return Err(("not_found".into(), format!("no activity item `{seq}` in `{tree}`")));
        }
        if let Who::Agent(me) = who
            && self.tree_owner(tree).as_deref() != Some(me.manifest.handle.as_str())
        {
            let agents: HashMap<String, AgentNow> = self.db.agents_now(tree).map_err(dbe)?.into_iter().map(|a| (a.handle.clone(), a)).collect();
            let mine = &me.manifest.handle;
            let by = ev.handle.as_deref().filter(|h| !h.starts_with('@'));
            if !by.is_some_and(|h| h == mine || is_below(&agents, h, mine)) {
                return Err(("forbidden".into(), format!("`{mine}` may read only its own activity and that of agents below it")));
            }
        }

        // Look up the newest People event about `key` written after `ev.seq`.
        let person_answer = |key: &str| -> Result<Option<ArmadaEvent>, (String, String)> {
            let rows = self.db.activity_by_keys(tree, "\u{0}", act::PEOPLE, &[key]).map_err(dbe)?;
            let Some(row) = rows.into_iter().find(|r| r.seq > ev.seq) else { return Ok(None) };
            Ok(self.db.events_by_seqs(tree, &[row.seq]).map_err(dbe)?.into_iter().next())
        };
        let fill_person = |detail: &mut ActivityDetail, res: &ArmadaEvent| {
            detail.answered_at_ms = Some(res.ts);
            if let Some(p) = person_named(res) {
                detail.answered_by = Some(DetailAnsweredBy::Person { name: p.name, known_by: p.known_by });
            }
        };

        let mut detail = ActivityDetail::default();
        if is_people {
            self.fill_people_detail(tree, &ev, &mut detail).map_err(dbe)?;
            return Ok(detail);
        }
        match ev.kind {
            EventKind::ApprovalNeeded => {
                if let Ok(AgentState::WaitingApproval(b)) = serde_json::from_value::<AgentState>(ev.payload.clone()) {
                    detail.tool = b.tool.as_deref().map(|t| if t == olo_armada_proto::FOLDER_TRUST_TOOL { DetailTool::FolderTrust } else { DetailTool::Named { name: t.to_owned() } });
                    detail.body = if !b.summary.trim().is_empty() {
                        b.summary.clone()
                    } else if !b.raw_box.trim().is_empty() {
                        b.raw_box.clone()
                    } else {
                        String::new()
                    };
                    detail.command = b.command.clone().filter(|c| !c.trim().is_empty());
                    detail.choices = b.choices.iter().map(|c| format!("{}. {}", c.index, c.label)).collect();
                    if b.unread {
                        detail.notes.push(DetailNote::BoxTaller);
                    }
                    if b.words_from == "hook_silent" {
                        detail.notes.push(DetailNote::ReadFromScreen);
                    }
                    let resolved = match person_answer(&b.approval_id)? {
                        Some(res) => Some(res),
                        None => self.db.approval_resolution(tree, ev.agent_id.as_deref(), ev.seq, &b.approval_id).map_err(dbe)?,
                    };
                    if let Some(res) = resolved {
                        fill_person(&mut detail, &res);
                        if detail.answered_by.is_none() {
                            detail.answered_by = match res.payload.get("by").and_then(|v| v.as_str()) {
                                Some("auto_approve") => Some(DetailAnsweredBy::AutoApprove),
                                Some("policy_rule") => Some(DetailAnsweredBy::AllowRule),
                                Some(other) if !other.is_empty() => Some(DetailAnsweredBy::Agent { handle: other.to_owned() }),
                                _ => None,
                            };
                        }
                        let choice_idx = res.payload.get("choice").and_then(|v| v.as_u64()).map(|n| n as usize);
                        let label = text(&res, "label");
                        let text_answer = |s: String| match s.as_str() {
                            "Yes" => DetailAnswer::Yes,
                            "No" => DetailAnswer::No,
                            _ => DetailAnswer::Text { text: s },
                        };
                        detail.answer = if !label.is_empty() {
                            Some(text_answer(label))
                        } else if let Some(found) = choice_idx.and_then(|idx| b.choices.iter().find(|c| c.index == idx).map(|c| c.label.clone())) {
                            Some(text_answer(found))
                        } else {
                            match (res.payload.get("answer").and_then(|v| v.as_str()), choice_idx) {
                                (Some("yes"), _) => Some(DetailAnswer::Yes),
                                (Some("no"), _) => Some(DetailAnswer::No),
                                (Some(other), _) if !other.is_empty() => Some(DetailAnswer::Text { text: other.to_owned() }),
                                (_, Some(idx)) => Some(DetailAnswer::Choice { index: idx }),
                                _ => None,
                            }
                        };
                    }
                }
            }
            EventKind::QuestionNeeded => {
                if let Ok(AgentState::WaitingQuestion(q) | AgentState::QueuedQuestion(q)) = serde_json::from_value::<AgentState>(ev.payload.clone()) {
                    detail.body = q.prompt;
                    detail.choices = q.options;
                    if let Some(res) = person_answer(&q.question_id)? {
                        fill_person(&mut detail, &res);
                        let ans = text(&res, "answer");
                        if !ans.is_empty() {
                            detail.answer = Some(DetailAnswer::Text { text: ans });
                        }
                    }
                }
            }
            EventKind::DecisionAsked => {
                detail.body = text(&ev, "text");
                let entry_id = text(&ev, "entry_id");
                if !entry_id.is_empty()
                    && let Some(res) = person_answer(&entry_id)?
                {
                    fill_person(&mut detail, &res);
                    let removed = res.payload.get("removed").and_then(|v| v.as_bool()) == Some(true);
                    let section = text(&res, "section");
                    detail.answer = if removed { Some(DetailAnswer::Dismissed) } else { parse_board_section(&section).map(|section| DetailAnswer::MovedTo { section }) };
                }
            }
            EventKind::PinAsked => {
                detail.body = text(&ev, "why");
                let ask_id = text(&ev, "ask_id");
                if !ask_id.is_empty()
                    && let Some(res) = person_answer(&format!("pin-ask:{ask_id}"))?
                {
                    fill_person(&mut detail, &res);
                    let action = text(&res, "action");
                    detail.answer = Some(if !action.is_empty() { DetailAnswer::PinPressed { action } } else { DetailAnswer::GotIt });
                }
            }
            EventKind::DaemonNotice if ev.payload.get("conversation_to_choose").and_then(|v| v.as_bool()) == Some(true) => {
                if let Some(handle) = ev.handle.as_deref()
                    && let Some(res) = person_answer(&format!("conversation:{handle}"))?
                {
                    fill_person(&mut detail, &res);
                    let to = text(&res, "to");
                    detail.answer = Some(if !to.is_empty() { DetailAnswer::ResumedConversation { conversation: to } } else { DetailAnswer::NewConversation });
                }
            }
            EventKind::DaemonNotice
                if ev.payload.get("unknown_screen_hold").and_then(|v| v.as_bool()) == Some(true)
                    && ev.payload.get("no_lead").and_then(|v| v.as_bool()) == Some(true) =>
            {
                let kept = ev.payload.get("messages_kept").and_then(|v| v.as_u64()).unwrap_or(1);
                let raw_tail = text(&ev, "screen_tail");
                let screen_blank = raw_tail == "(screen is blank)";
                detail.unknown_screen = Some(DetailUnknownScreen {
                    handle: ev.handle.clone().unwrap_or_default(),
                    kept,
                    screen_tail: if screen_blank { String::new() } else { raw_tail },
                    screen_blank,
                    first_words: text(&ev, "first_words"),
                });
            }
            EventKind::DaemonNotice if ev.payload.get("codex_filter_handover").and_then(|v| v.as_str()).is_some() => {
                detail.body = text(&ev, "detail");
            }
            EventKind::AgentIdle => {
                let msg = ev.last_message.clone().filter(|m| !m.trim().is_empty()).or_else(|| {
                    let handle = ev.handle.as_deref()?;
                    self.db.agents_now(tree).ok()?.into_iter().find(|a| a.handle == handle).and_then(|a| a.last_message)
                });
                detail.body = msg.unwrap_or_default();
            }
            EventKind::AgentExited => {
                detail.body = ev.last_message.clone().filter(|m| !m.trim().is_empty()).unwrap_or_default();
                if let Some(code) = ev.payload.get("code").and_then(|v| v.as_i64()) {
                    detail.notes.push(DetailNote::ExitCode { code });
                } else if ev.payload.get("reconciled_on_startup").and_then(|v| v.as_bool()) == Some(true) {
                    detail.notes.push(DetailNote::LostOnRestart);
                }
            }
            EventKind::StateChanged => {
                detail.body = text(&ev, "detail");
                let provider = text(&ev, "provider");
                if !provider.is_empty() {
                    detail.notes.push(DetailNote::Provider { provider });
                }
            }
            EventKind::CutOff => {
                detail.body = text(&ev, "why");
            }
            EventKind::PinSourceSet => {
                let words: Vec<String> = ev.payload.get("command").and_then(|c| c.as_array()).map(|c| c.iter().filter_map(|w| w.as_str().map(str::to_owned)).collect()).unwrap_or_default();
                if !words.is_empty() {
                    detail.command = Some(words.join(" "));
                }
                let cwd = text(&ev, "cwd");
                if !cwd.is_empty() {
                    detail.notes.push(DetailNote::Folder { path: cwd });
                }
                if let Some(every) = ev.payload.get("every_secs").and_then(|v| v.as_u64())
                    && every > 0
                {
                    detail.notes.push(DetailNote::RunsEvery { secs: every });
                }
            }
            _ => {}
        }
        Ok(detail)
    }

    /// Populate [`ActivityDetail`] for a [`ActivityKind::People`] event with its full verbatim
    /// words and typed secondary facts (never host-made sentences).
    fn fill_people_detail(&self, tree: &str, ev: &ArmadaEvent, detail: &mut ActivityDetail) -> Result<(), crate::db::DbError> {
        let flag = |key: &str| ev.payload.get(key).and_then(|v| v.as_bool()) == Some(true);
        match ev.kind {
            EventKind::PeerMessage if ev.payload.get("pin").is_some() => {
                let pin_name = text(ev, "pin");
                let title = text(ev, "title");
                let action = text(ev, "action");
                let msg_id = text(ev, "msg_id");
                let inbox = if !msg_id.is_empty() { self.db.list_inbox_ids(&[msg_id])?.into_iter().find(|i| i.tree_id == tree) } else { None };
                let fields = inbox.as_ref().map(|item| parse_pin_press_fields(&item.body, &pin_name, &title, &action)).unwrap_or_default();
                detail.pin_press = Some(DetailPinPress { title, action, fields });
                if let Some(n) = ev.payload.get("files").and_then(|v| v.as_u64())
                    && n > 0
                {
                    detail.notes.push(DetailNote::FilesAttached { count: n });
                }
                if let Some(handle) = ev.handle.as_deref() {
                    detail.notes.push(DetailNote::Agent { handle: handle.to_owned() });
                }
            }
            EventKind::PeerMessage => {
                let msg_id = text(ev, "msg_id");
                let inbox = if !msg_id.is_empty() { self.db.list_inbox_ids(&[msg_id])?.into_iter().find(|i| i.tree_id == tree) } else { None };
                if let Some(item) = inbox {
                    detail.body = item.body;
                    if !item.files.is_empty() {
                        let files = item.files.iter().map(|f| DetailAttachedFile { name: f.path.rsplit('/').next().unwrap_or(&f.path).to_owned(), size: f.size }).collect();
                        detail.notes.push(DetailNote::AttachedFiles { files });
                    }
                } else {
                    detail.body = ev
                        .last_message
                        .clone()
                        .filter(|m| !m.is_empty())
                        .or_else(|| {
                            let t = text(ev, "text");
                            (!t.is_empty()).then_some(t)
                        })
                        .unwrap_or_default();
                }
                if let Some(handle) = ev.handle.as_deref() {
                    detail.notes.push(DetailNote::ToAgent { handle: handle.to_owned() });
                }
                if flag("as_command") {
                    detail.notes.push(DetailNote::SentAsCommand);
                }
            }
            EventKind::BoardUpdated => {
                detail.body = text(ev, "text");
                if let Some(section) = parse_board_section(&text(ev, "section")) {
                    if flag("removed") {
                        detail.notes.push(DetailNote::RemovedFromSection { section });
                    } else {
                        detail.notes.push(DetailNote::BoardSection { section });
                    }
                }
                let owner = text(ev, "owner");
                if !owner.is_empty() {
                    detail.notes.push(DetailNote::Owner { owner });
                }
            }
            EventKind::ApprovalResolved => {
                detail.body = text(ev, "label");
                if let Some(handle) = ev.handle.as_deref() {
                    detail.notes.push(DetailNote::Agent { handle: handle.to_owned() });
                }
            }
            EventKind::PersonActed => {
                let did = text(ev, "did");
                if matches!(did.as_str(), "reminder_add" | "reminder_edit" | "reminder_remove" | "reminder_given") {
                    let item_id = text(ev, "item_id");
                    let inbox = if !item_id.is_empty() { self.db.list_inbox_ids(&[item_id])?.into_iter().find(|i| i.tree_id == tree) } else { None };
                    if let Some(item) = inbox {
                        detail.body = item.body;
                        if let Some(handle) = ev.handle.as_deref() {
                            detail.notes.push(DetailNote::Agent { handle: handle.to_owned() });
                        }
                    }
                } else if did == "answered" {
                    let ans = text(ev, "answer");
                    if !ans.is_empty() {
                        detail.body = ans;
                        if let Some(handle) = ev.handle.as_deref() {
                            detail.notes.push(DetailNote::Agent { handle: handle.to_owned() });
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Parse a board section stored in an event payload (`BoardSection::label()` or key).
fn parse_board_section(s: &str) -> Option<olo_armada_proto::BoardSection> {
    use olo_armada_proto::BoardSection;
    BoardSection::parse(s).or_else(|| match s.trim().to_ascii_lowercase().as_str() {
        "blocked on" => Some(BoardSection::BlockedOn),
        "decisions for owner" => Some(BoardSection::DecisionsForOwner),
        "up next" => Some(BoardSection::Next),
        _ => None,
    })
}

/// Extract typed pin-press field values from the owner's inbox message (never duplicated into
/// the `peer_message` event payload). Uses streaming JSON decoding after the exact `PinAction`
/// prefix so field values containing braces or daemon prose still parse cleanly.
fn parse_pin_press_fields(body: &str, pin_name: &str, title: &str, action: &str) -> Vec<(String, String)> {
    let head = format!("{}{}” ({pin_name}): “{action}” was pressed.", crate::db::PIN_PRESS_PREFIX, title);
    let Some(after) = body.strip_prefix(&head).and_then(|rest| rest.strip_prefix(" Its fields: ")) else {
        return Vec::new();
    };
    let mut stream = serde_json::Deserializer::from_str(after).into_iter::<serde_json::Value>();
    let Some(Ok(serde_json::Value::Object(obj))) = stream.next() else {
        return Vec::new();
    };
    obj.into_iter().map(|(k, v)| (k, v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()))).collect()
}

/// The events rows `rows` are said from, each once: a row's own, and a run's first too.
fn seqs_of<'a>(rows: impl Iterator<Item = &'a Row>) -> Vec<u64> {
    let mut seqs: Vec<u64> = rows
        .flat_map(|r| match r.of {
            Of::Run { since, .. } => vec![r.seq, since],
            _ => vec![r.seq],
        })
        .collect();
    seqs.sort_unstable();
    seqs.dedup();
    seqs
}

/// Event row `r` taken into the list as an item: once for each approval or question (its
/// newest asking, the first met).
fn take(rows: &mut Vec<Row>, keys: &mut HashSet<(String, String)>, r: ActRow) {
    if !keys.insert((r.act.clone(), r.key.clone())) && r.act == act::WANTS {
        return;
    }
    let kind = match r.act.as_str() {
        act::FILE => ActivityKind::File,
        act::PIN => ActivityKind::Pin,
        act::WANTS => ActivityKind::WantsYou,
        act::AGENT => ActivityKind::Agent,
        act::JOB => ActivityKind::Job,
        act::PEOPLE => ActivityKind::People,
        _ => return,
    };
    let by = r.handle.filter(|h| !h.starts_with('@'));
    // (What it asks, where it asks; the pin it is of, where it is one's; the job; host updates.)
    let key = (matches!(kind, ActivityKind::WantsYou | ActivityKind::Pin | ActivityKind::Job) || r.key.starts_with("host_update:")).then_some(r.key);
    rows.push(Row { seq: r.seq, kind, by, key, seen: r.seen, archived: r.archived, of: Of::Event });
}

/// Whether `handle` is below `ancestor` in the tree, by the agents' leads.
fn is_below(agents: &HashMap<String, AgentNow>, handle: &str, ancestor: &str) -> bool {
    let mut at = handle;
    for _ in 0..64 {
        match agents.get(at).and_then(|a| a.parent.as_deref()) {
            Some(parent) if parent == ancestor => return true,
            Some(parent) => at = parent,
            None => return false,
        }
    }
    false
}

/// Row `r` said, from its events, as what it is about stands now. None only where its event
/// is gone (removed between the list's two reads): a row the list counts is always said, so
/// it can always be seen and marked.
fn item_of(r: &Row, events: &HashMap<u64, ArmadaEvent>, now: &Now, words: bool) -> Option<ActivityItem> {
    let ev = events.get(&r.seq)?;
    let item = said_now(r, ev, events, now, words).unwrap_or_else(|| as_it_stood(ev, r, now, words));
    Some(ActivityItem { seen: r.seen, archived: r.archived, ..item })
}

/// Row `r`, of event `ev`, said as what it is about stands now; None where `ev`'s payload
/// can't be read as today's types read it (a waiting agent's reads none).
fn said_now(r: &Row, ev: &ArmadaEvent, events: &HashMap<u64, ArmadaEvent>, now: &Now, words: bool) -> Option<ActivityItem> {
    let read = ev.payload.is_object();
    Some(match &r.of {
        Of::Waiting => {
            let handle = ev.handle.clone()?;
            let said = now.agents.get(&handle).and_then(|a| a.last_message.as_deref()).map(|m| crate::engine::hooks::one_line(m, 160)).filter(|m| !m.is_empty());
            let line = match &said {
                Some(said) => format!("{handle} is waiting for you: {said}"),
                None => format!("{handle} is waiting for you"),
            };
            let wording = words.then(|| Box::new(ActivityWording::Waiting { excerpt: said }));
            ActivityItem { line, wording, target: ActivityTarget::Agent { handle: handle.clone() }, by: Some(handle), ..base(ev, ActivityKind::Agent) }
        }
        Of::Run { count, since, pending_ms, alone, last } if read => {
            let (count, since, pending_ms) = (*count, *since, *pending_ms);
            let name = text(ev, "name");
            let state = if now.pins.contains(&name) { ActivityState::Open } else { ActivityState::Removed };
            let since_ms = pending_ms.or_else(|| events.get(&since).and_then(|s| s.payload.get("first_ms").and_then(|v| v.as_i64()).filter(|f| *f > 0).or(Some(s.ts)))).unwrap_or(ev.ts);
            let count = count.min(u64::from(u32::MAX)) as u32;
            let last = last.clone().unwrap_or_else(|| actor(ev));
            let title = text(ev, "title");
            let line = changed_line(alone.as_deref(), &last, &title, count);
            let wording = words.then(|| {
                let multiple = count > 1 && alone.is_none();
                let last = if count > 1 { alone.clone().unwrap_or(last) } else { last };
                Box::new(ActivityWording::PinChanged { title, last, multiple })
            });
            ActivityItem { line, wording, target: ActivityTarget::Pin { name }, state, count, since_ms, ..base(ev, ActivityKind::Pin) }
        }
        Of::Event if read => event_item(ev, now, words)?,
        Of::Run { .. } | Of::Event => return None,
    })
}

/// Row `r`, of event `ev` whose payload today's types can't read (an older build's, which
/// they have since gained fields over; or none at all), said as the event itself keeps it:
/// its summary, agent, time and kind, offering only its agent. How it stands now is said
/// where that can be told without today's type, as a readable one's is: an approval or a
/// question its agent no longer stands on (its id is one field) is answered, an agent's
/// stop is "running again" once it runs. The rest, and one its agent still stands on, is
/// "as it stood".
fn as_it_stood(ev: &ArmadaEvent, r: &Row, now: &Now, words: bool) -> ActivityItem {
    let item = base(ev, r.kind);
    let target = match item.by.clone() {
        Some(handle) => ActivityTarget::Agent { handle },
        None => ActivityTarget::Unknown,
    };
    let standing = item.by.as_deref().and_then(|h| now.agents.get(h)).map(|a| &a.state);
    let id = |key: &str| ev.payload.get(key).and_then(|v| v.as_str()).filter(|v| !v.is_empty());
    let state = match (r.kind, &r.of) {
        (ActivityKind::WantsYou, Of::Event) => {
            let still = match (id("approval_id"), id("question_id")) {
                (Some(a), _) => matches!(standing, Some(AgentState::WaitingApproval(s)) if s.approval_id == a),
                (None, Some(q)) => matches!(standing, Some(AgentState::WaitingQuestion(s) | AgentState::QueuedQuestion(s)) if s.question_id == q),
                (None, None) => true,
            };
            if still { ActivityState::AsItStood } else { ActivityState::Answered }
        }
        (ActivityKind::Agent, Of::Event) if runs_again(standing) => ActivityState::RunningAgain,
        _ => ActivityState::AsItStood,
    };
    let count = match r.of {
        Of::Run { count, .. } => count.clamp(1, u64::from(u32::MAX)) as u32,
        _ => 1,
    };
    let line = if ev.summary.trim().is_empty() {
        let who = actor(ev);
        match r.kind {
            ActivityKind::File => format!("{who} sent a file"),
            ActivityKind::Pin => format!("{who} changed a pin"),
            ActivityKind::WantsYou => format!("{who} asked something of you"),
            ActivityKind::Agent => format!("{who} stopped"),
            ActivityKind::Job => "A job ended".to_owned(),
            ActivityKind::People => format!("{} did something", text(ev, "by_person")),
            ActivityKind::Unknown => who,
        }
    } else {
        crate::engine::hooks::one_line(&ev.summary, 200)
    };
    let wording = if words && ev.summary.trim().is_empty() {
        Some(Box::new(ActivityWording::Generic))
    } else if words && ev.kind == EventKind::DaemonNotice && ev.payload["vault_signature"].is_string() {
        // Keep the old target, state and 200-character limit. Do not
        // send a grant, digest or any part of a clipped signature line.
        let p = &ev.payload;
        let signed = || {
            let (actor, repo, tag, role, id) = (item.by.as_ref()?, p["repo"].as_str()?, p["tag"].as_str()?, p["role"].as_str()?, p["item_id"].as_str()?);
            (line == format!("{actor} signed {repo} {tag} with the {role} key ({id})."))
                .then(|| Box::new(ActivityWording::Signed { repo: repo.into(), tag: tag.into(), role: role.into(), item: id.into() }))
        };
        signed()
    } else {
        None
    };
    ActivityItem { line, wording, target, state, count, ..item }
}

/// Whether an unknown-screen stall event `ev` for `handle` still stands now: the same agent
/// still exists in a stallable state (`Idle` or `QuotaExhausted` with no dialog), at least one
/// of its recorded `msg_ids` is still undelivered, no later delivery/state/lifecycle event
/// exists for that agent (`seq > ev.seq`), and the live run has neither cleared the stall nor
/// returned to its prompt.
fn stall_stands(ev: &ArmadaEvent, handle: &str, now: &Now) -> bool {
    let Some(agent) = now.agents.get(handle) else { return false };
    if ev.agent_id.as_deref().is_some_and(|id| id != agent.agent_id) {
        return false;
    }
    if !matches!(agent.state, AgentState::Idle | AgentState::QuotaExhausted { dialog: None, .. }) {
        return false;
    }
    let msg_ids: Vec<&str> = ev.payload.get("msg_ids").and_then(|v| v.as_array()).map(|arr| arr.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
    if !msg_ids.is_empty() && !msg_ids.iter().any(|id| now.kept_msg_ids.contains(*id)) {
        return false;
    }
    let agent_id = ev.agent_id.as_deref().unwrap_or(agent.agent_id.as_str());
    if now.moved_seq.get(agent_id).is_some_and(|&seq| seq > ev.seq) {
        return false;
    }
    if now.stall_cleared_seq.get(handle).is_some_and(|&seq| seq >= ev.seq) {
        return false;
    }
    if now.at_prompt.contains(handle) {
        return false;
    }
    true
}

/// Whether an agent whose state is `standing` runs again (after a stop, or its quota run out).
fn runs_again(standing: Option<&AgentState>) -> bool {
    standing.is_some_and(|s| s.is_live() && !matches!(s, AgentState::QuotaExhausted { .. } | AgentState::Unknown { .. }))
}

/// What every item of event `ev` starts as. A person's doing (People) is theirs, whichever
/// agent it was done to; the rest are their agent's, else the person's who did it.
fn base(ev: &ArmadaEvent, kind: ActivityKind) -> ActivityItem {
    let people = kind == ActivityKind::People;
    let by = ev.handle.clone().filter(|h| !h.starts_with('@')).filter(|_| !people);
    let named = (ev.handle.is_none() || people).then(|| person_named(ev)).flatten();
    let (person, known_by) = named.map_or((None, None), |p| (Some(p.name), p.known_by));
    ActivityItem {
        seq: ev.seq,
        seqs: vec![ev.seq],
        at_ms: ev.ts,
        since_ms: ev.ts,
        kind,
        by,
        person,
        known_by,
        answered_by: None,
        wording: None,
        line: ev.summary.clone(),
        target: ActivityTarget::Unknown,
        state: ActivityState::Open,
        count: 1,
        seen: false,
        archived: false,
        file: None,
    }
}

fn text(ev: &ArmadaEvent, key: &str) -> String {
    ev.payload.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_owned()
}

/// The person event `ev` says did it, and how the host knew them where it says (none where
/// an older build wrote it).
fn person_named(ev: &ArmadaEvent) -> Option<PersonNamed> {
    let name = ev.payload.get("by_person").and_then(|v| v.as_str()).filter(|p| !p.is_empty())?.to_owned();
    let known_by = ev.payload.get("by_known").and_then(|k| serde_json::from_value(k.clone()).ok());
    Some(PersonNamed { name, known_by })
}

/// Project only the parts already shown in this row. Never send an event
/// payload as wording. It can contain an answer or settings the row omits.
fn people_words(ev: &ArmadaEvent, line: &str) -> Option<ActivityWording> {
    use ActivityWording as W;
    use crate::engine::hooks::one_line;
    let p = &ev.payload;
    let handle = ev.handle.clone().unwrap_or_default();
    let flag = |key: &str| p.get(key).and_then(|v| v.as_bool()).unwrap_or(false);
    let said = |key: &str| one_line(&text(ev, key), 160);
    Some(match ev.kind {
        EventKind::PeerMessage if p.get("pin").is_some() => W::Pressed { action: said("action"), title: said("title") },
        EventKind::PeerMessage if flag("as_command") => W::Command { handle, text: said("text") },
        EventKind::PeerMessage => W::Message { handle, text: said("text") },
        EventKind::AgentStarted => W::Started { handle },
        EventKind::DrainRequested if flag("pause_only") => W::Paused { handle },
        EventKind::DrainRequested => W::WindDown { handle },
        EventKind::ApprovalResolved => W::Approval { handle, label: said("label") },
        EventKind::BoardUpdated => W::Board { section: parse_board_section(&said("section"))?, text: said("text"), removed: flag("removed") },
        EventKind::DaemonNotice => W::Conversation { handle, fresh: p["to"].is_null() },
        // PersonActed has a 200-character limit across the whole line. If
        // it was shortened, don't put the missing tail back on the wire.
        EventKind::PersonActed if line == ev.summary && p.get("port_change").is_some() => port_words(p)?,
        EventKind::PersonActed if line == ev.summary => action_words(p, handle)?,
        _ => return None,
    })
}

fn port_words(p: &serde_json::Value) -> Option<ActivityWording> {
    let port = u16::try_from(p["port"].as_u64()?).ok()?;
    let person = p["for"].as_str()?.to_owned();
    Some(match p["action"].as_str()? {
        "forwarded" => ActivityWording::PortForwarded { port, person },
        "changed the forward to" => ActivityWording::PortChanged { port, person },
        "stopped forwarding" => ActivityWording::PortStopped { port, person },
        _ => return None,
    })
}

fn action_words(p: &serde_json::Value, handle: String) -> Option<ActivityWording> {
    use ActivityWording as W;
    let part = |key: &str| p.get(key)?.as_str().map(str::to_owned);
    let name = || part("name");
    let title = || part("title");
    let text = || part("excerpt");
    Some(match p["did"].as_str().or_else(|| p["elevation"].as_str())? {
        "made" => W::MadeProject { name: name()?, folder: part("shown_folder")? },
        "renamed" => W::RenamedProject { from: part("from")?, to: part("to")? },
        "folder" => W::MovedProject { name: name()?, folder: part("shown_folder")? },
        "changed" if p["from_manifest"] == true => W::AppliedManifest { name: name()? },
        "made_lead" => W::MadeLead { handle, fork: p["from_fork"].as_bool()? },
        "resumed" => W::Resumed { handle },
        "stopped" => W::Stopped { handle },
        "removed" => W::Removed { handle },
        "answered" => W::Answered { handle },
        "pin_fold" => {
            let fold = serde_json::from_value(p.get("fold")?.clone()).ok()?;
            if let Some(ids) = p["sections"].as_array() {
                if ids.len() == 1 {
                    W::FoldSection { title: title()?, section: part("section_title")?, fold }
                } else {
                    W::FoldSections { title: title()?, count: ids.len() as u64, fold }
                }
            } else if let Some(names) = p["pins"].as_array() {
                W::FoldPins { count: names.len() as u64, fold }
            } else {
                W::FoldPin { title: title()?, fold }
            }
        }
        "pin_got_it" => W::Acknowledged { title: title()? },
        "set" if p["setting"] == "keep_going_message" => W::KeepGoingMessage { handle },
        "set" if p["settings"].is_array() => W::ChangedSettings { handle, settings: serde_json::from_value(p["settings"].clone()).ok()? },
        "set" => W::Switched { handle, setting: part("setting")?, on: p["on"].as_bool()? },
        "held" => W::HeldCountdown { handle },
        "reminder_add" => W::AddedReminder { handle, text: text()? },
        "reminder_edit" => W::EditedReminder { handle, text: text()? },
        "reminder_remove" => W::RemovedReminder { handle, text: text()? },
        "reminder_given" => W::GaveReminder { handle, text: text()? },
        "changed_harness_or_model" => {
            let cli = |key: &str| {
                let kind: olo_armada_proto::CliKind = serde_json::from_value(p[key].get("cli")?.clone()).ok()?;
                Some(kind.display_name().to_owned())
            };
            let model = |key: &str| p[key]["model"].as_str().map(str::to_owned);
            let reported = part("reported_model");
            W::ChangedHarness { handle, from: cli("from")?, entry: reported.is_none(), from_model: reported.or_else(|| model("from")), to: cli("to")?, to_model: model("to") }
        }
        "granted" => W::Elevated { handle, minutes: p["minutes"].as_u64()?, until: p["until"].as_i64()? },
        "reset" => W::ResetElevation { handle, until: p["until"].as_i64()? },
        "ended" => W::EndedElevation { handle },
        _ => return None,
    })
}

/// What a person did ([`ActivityKind::People`]), in a line beginning with their name;
/// pressed, it goes to the agent it was done to, while it is there (or the Status Board's
/// entry).
fn people_item(ev: &ArmadaEvent, now: &Now) -> ActivityItem {
    let person = text(ev, "by_person");
    let handle = ev.handle.clone().unwrap_or_default();
    let flag = |key: &str| ev.payload.get(key).and_then(|v| v.as_bool()) == Some(true);
    let said = |key: &str| crate::engine::hooks::one_line(&text(ev, key), 160);
    let line = match ev.kind {
        EventKind::PeerMessage if ev.payload.get("pin").is_some() => format!("{person} pressed “{}” on the pin “{}”", said("action"), said("title")),
        EventKind::PeerMessage if flag("as_command") => format!("{person} gave {handle} its own command: {}", said("text")),
        EventKind::PeerMessage => match said("text") {
            t if t.is_empty() => format!("{person} sent {handle} a message"),
            t => format!("{person} told {handle}: {t}"),
        },
        EventKind::AgentStarted => format!("{person} started {handle}"),
        EventKind::DrainRequested if flag("pause_only") => format!("{person} paused {handle}"),
        EventKind::DrainRequested => format!("{person} asked {handle} to wind down and save its work"),
        EventKind::ApprovalResolved => match said("label") {
            l if l.is_empty() => format!("{person} answered {handle}’s approval"),
            l => format!("{person} answered {handle}’s approval: {l}"),
        },
        EventKind::BoardUpdated if flag("removed") => format!("{person} took “{}” off the Status Board, from {}", said("text"), said("section")),
        EventKind::BoardUpdated => format!("{person} put “{}” under {} on the Status Board", said("text"), said("section")),
        EventKind::DaemonNotice if ev.payload.get("to").is_some_and(|to| !to.is_null()) => format!("{person} chose the conversation {handle} resumes"),
        EventKind::DaemonNotice => format!("{person} chose a new conversation for {handle}"),
        _ => crate::engine::hooks::one_line(&ev.summary, 200),
    };
    let target = match ev.kind {
        // (Taken off, it is nowhere to be shown.)
        EventKind::BoardUpdated if flag("removed") => ActivityTarget::Unknown,
        EventKind::BoardUpdated => ActivityTarget::Decision { entry_id: text(ev, "entry_id") },
        EventKind::DaemonNotice if now.agents.contains_key(&handle) => ActivityTarget::Conversation { handle },
        _ if now.agents.contains_key(&handle) => ActivityTarget::Agent { handle },
        _ => ActivityTarget::Unknown,
    };
    ActivityItem { line, target, ..base(ev, ActivityKind::People) }
}

/// Use the same excerpt and the same omissions when writing the event
/// and reading it for Activity. A trust prompt never includes the call.
pub(super) fn approval_line(handle: &str, asked: &olo_armada_proto::ApprovalBox) -> (String, ActivityWording) {
    use super::hooks::one_line;
    if asked.unread {
        let what = match asked.tool.as_deref() {
            Some("Bash") => "run a command".to_owned(),
            tool => format!("use {}", tool.unwrap_or("a tool")),
        };
        let call = one_line(asked.command.as_deref().unwrap_or_default(), 200);
        let line = format!("{handle} asks to {what}: {call} (its box is taller than its terminal shows: a person answers it there)");
        return (line, ActivityWording::UnreadApproval { tool: asked.tool.clone(), call });
    }
    let summary = one_line(&asked.summary, 200);
    let call = asked.command.as_deref().filter(|_| asked.tool.as_deref() != Some(crate::harness::TRUST_TOOL)).map(|c| one_line(c, 200));
    let silent = asked.words_from == "hook_silent";
    let mut line = format!("{handle} asks: {summary}");
    if let Some(call) = &call {
        line.push_str(": ");
        line.push_str(call);
    }
    if silent {
        line.push_str(" (its hook said nothing of it: read from the screen)");
    }
    (line, ActivityWording::ApprovalNeeded { summary, call, silent })
}

fn ask_words(asked: &AgentState, handle: &str, line: &str) -> Option<ActivityWording> {
    let (shown, parts) = match asked {
        AgentState::WaitingApproval(b) => approval_line(handle, b),
        AgentState::WaitingQuestion(q) | AgentState::QueuedQuestion(q) => {
            let prompt = super::hooks::one_line(&q.prompt, 200);
            (format!("{handle} asks: {prompt}"), ActivityWording::Question { prompt, dialog: q.dialog.clone() })
        }
        _ => return None,
    };
    // An older host may have shown less of the call.
    (shown == line).then_some(parts)
}

fn stall_words(ev: &ArmadaEvent, handle: &str, line: &str) -> Option<ActivityWording> {
    let kept = ev.payload["messages_kept"].as_u64()?;
    let tries = ev.payload["tries"].as_u64()?;
    let sender = serde_json::from_value(ev.payload["oldest_sender"].clone()).ok()?;
    let first = ev.payload["first_words"].as_str()?;
    // Take a clipped excerpt from the displayed line. Never put the
    // hidden end of a message back into the reply.
    let prefix = super::deliver::held_prefix(handle, kept, tries, &sender);
    let inspect = format!("oa read {} {handle}", ev.tree_id);
    let full = format!("{prefix}{first}). Inspect with `{inspect}`");
    if full != ev.summary {
        return None;
    }
    let rest = line.strip_prefix(&prefix);
    let sender = rest.is_some().then_some(sender);
    let excerpt = rest.map(|shown| if shown.starts_with(first) { first } else { shown }.to_owned());
    let inspect = (line == full).then_some(inspect);
    Some(ActivityWording::UnknownScreen { kept, tries, sender, excerpt, inspect })
}

fn host_words(p: &serde_json::Value, kind: &str, target: &str) -> Option<ActivityWording> {
    use ActivityWording as W;
    if target.is_empty() {
        return None;
    }
    let target = target.to_owned();
    Some(match kind {
        "updated" => {
            let pieces = p["pieces"].as_array()?;
            let skills = pieces.iter().any(|piece| piece == "Skills");
            let screens = p["screens_updated"].as_bool().unwrap_or(false);
            // Older daemons named the previous release only in English.
            if pieces.len() != usize::from(skills) + usize::from(screens) || pieces.is_empty() {
                return None;
            }
            let from = p["screens_from"].as_str().filter(|s| screens && *s != target).map(str::to_owned);
            W::HostUpdated { target, skills, screens, from }
        }
        "needs_helper" => W::HostNeedsHelper { target },
        "held" => W::HostHeld { target, screens: serde_json::from_value(p["screens"].clone()).ok()? },
        "failed" => W::HostFailed { target, reason: p["reason"].as_str()?.into() },
        _ => return None,
    })
}

fn settings_words(ev: &ArmadaEvent, handle: &str) -> Option<ActivityWording> {
    use olo_armada_proto::{FolderBrings, Whose};
    let whose: Whose = serde_json::from_value(ev.payload["whose"].clone()).ok()?;
    let brings: FolderBrings = serde_json::from_value(ev.payload["brings"].clone()).ok()?;
    let line = brings.sentences(whose).join(". ");
    let start = if whose == Whose::Account { "as " } else { "" };
    if line.is_empty() || ev.summary != format!("{start}{handle} started: {}", super::lower_first(&line)) {
        return None;
    }
    let clauses = brings.clauses(whose);
    let unread = if whose == Whose::Folder { brings.unread } else { Vec::new() };
    Some(ActivityWording::Settings { whose, clauses, unread })
}

fn account_words(ev: &ArmadaEvent) -> Option<Box<ActivityWording>> {
    use serde::Deserialize;
    let program = olo_armada_proto::CliKind::deserialize(ev.payload.get("program")?).ok()?;
    let step = olo_armada_proto::activity::AccountStep::deserialize(ev.payload.get("account_step")?).ok()?;
    Some(Box::new(ActivityWording::Account { program, step }))
}

/// The item event `ev` makes, as what it is about stands now.
fn event_item(ev: &ArmadaEvent, now: &Now, words: bool) -> Option<ActivityItem> {
    use ActivityWording as W;
    let who = actor(ev);
    // (A person's doing, of whichever kind of event: see `activity_of`.)
    if matches!(olo_armada_proto::activity::activity_of(ev.kind, ev.handle.as_deref(), &ev.payload), Some((act::PEOPLE, _))) {
        return Some(people_item(ev, now));
    }
    match ev.kind {
        EventKind::FileSent => {
            let item_id = text(ev, "item_id");
            let file = now.files.get(&item_id).cloned();
            let size = ev.payload.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            // (Its note in a line: an agent's words, made one line and their hidden marks taken out.)
            let note = file.as_ref().map(|f| crate::engine::hooks::one_line(&f.note, 160)).filter(|n| !n.is_empty());
            let state = if now.file_ids.contains(&item_id) { ActivityState::Open } else { ActivityState::Removed };
            let name = text(ev, "name");
            let mut line = format!("{who} sent {name} ({})", olo_armada_proto::files::size_said(size));
            if let Some(note) = &note {
                line.push_str(": ");
                line.push_str(note);
            }
            let wording = words.then(|| Box::new(W::FileSent { name, size, note }));
            Some(ActivityItem { line, wording, target: ActivityTarget::File { item_id }, state, file, ..base(ev, ActivityKind::File) })
        }
        EventKind::PinAdded | EventKind::PinRemoved | EventKind::PinSourceSet | EventKind::PinSourceOff => {
            let (name, title) = (text(ev, "name"), text(ev, "title"));
            let state = if now.pins.contains(&name) { ActivityState::Open } else { ActivityState::Removed };
            let (line, parts) = match ev.kind {
                EventKind::PinAdded => (format!("{who} pinned “{title}”"), W::PinAdded { title }),
                EventKind::PinRemoved => (format!("{who} removed the pin “{title}”"), W::PinRemoved { title }),
                EventKind::PinSourceOff => match (text(ev, "from"), text(ev, "to")) {
                    (from, to) if !to.is_empty() => (format!("{who} gave the pin “{title}” to {to}: its source, {from}'s command, was taken off"), W::PinTransferred { title, from, to }),
                    _ => (format!("{who} took off the source of the pin “{title}”"), W::PinSourceOff { title }),
                },
                _ => {
                    let args: Vec<_> = ev.payload["command"].as_array().into_iter().flatten().filter_map(|w| w.as_str()).collect();
                    let seconds = ev.payload["every_secs"].as_u64().unwrap_or(0);
                    let command = crate::engine::hooks::one_line(&args.join(" "), 160);
                    let cwd = text(ev, "cwd");
                    (format!("{who} set the pin “{title}” to update itself: {command}, every {seconds} s, in {cwd}"), W::PinSourceSet { title, command, seconds, cwd })
                }
            };
            let wording = words.then(|| Box::new(parts));
            Some(ActivityItem { line, wording, target: ActivityTarget::Pin { name }, state, ..base(ev, ActivityKind::Pin) })
        }
        EventKind::ApprovalNeeded | EventKind::QuestionNeeded => {
            let handle = ev.handle.clone()?;
            let asked: AgentState = serde_json::from_value(ev.payload.clone()).ok()?;
            let standing = now.agents.get(&handle).map(|a| &a.state);
            let (target, still) = match &asked {
                AgentState::WaitingApproval(b) => {
                    let still = matches!(standing, Some(AgentState::WaitingApproval(s)) if s.approval_id == b.approval_id);
                    (ActivityTarget::Approval { handle, approval_id: b.approval_id.clone() }, still)
                }
                AgentState::WaitingQuestion(q) | AgentState::QueuedQuestion(q) => {
                    let still = matches!(standing, Some(AgentState::WaitingQuestion(s) | AgentState::QueuedQuestion(s)) if s.question_id == q.question_id);
                    (ActivityTarget::Question { handle, question_id: q.question_id.clone() }, still)
                }
                _ => return None,
            };
            let state = if still { ActivityState::Open } else { ActivityState::Answered };
            let answered_by = answered_by(&target, state, ev.seq, now);
            let wording = if words { ask_words(&asked, &who, &ev.summary).map(Box::new) } else { None };
            Some(ActivityItem { wording, target, state, answered_by, ..base(ev, ActivityKind::WantsYou) })
        }
        // (A pin's ask for the person: open while it stands; answered once they pressed the
        // pin or said Got It (who, by its key), or its owner took it back; gone with its pin.)
        EventKind::PinAsked => {
            let (name, ask_id) = (text(ev, "name"), text(ev, "ask_id"));
            let standing = now.pin_asks.get(&ask_id);
            let state = match (standing.is_some(), now.pins.contains(&name)) {
                (true, _) => ActivityState::Open,
                (false, true) => ActivityState::Answered,
                (false, false) => ActivityState::Removed,
            };
            let key = format!("pin-ask:{ask_id}");
            let answered_by = now.answers.get(&key).filter(|(seq, _)| state == ActivityState::Answered && *seq > ev.seq).map(|(_, by)| by.clone());
            // (Its words as they are while it stands: asked again, they changed, quietly.)
            let why = standing.filter(|w| !w.is_empty()).cloned().unwrap_or_else(|| text(ev, "why"));
            let waits = ev.payload.get("waits").and_then(|w| serde_json::from_value(w.clone()).ok());
            let title = text(ev, "title");
            let line = pin_ask_line(&who, &title, &why, waits);
            let wording = words.then(|| Box::new(W::PinAsked { title, waits, why }));
            Some(ActivityItem { line, wording, target: ActivityTarget::Pin { name }, state, answered_by, ..base(ev, ActivityKind::WantsYou) })
        }
        EventKind::DecisionAsked => {
            let entry_id = text(ev, "entry_id");
            let state = if now.decisions.contains(&entry_id) { ActivityState::Open } else { ActivityState::Answered };
            let target = ActivityTarget::Decision { entry_id };
            let answered_by = answered_by(&target, state, ev.seq, now);
            let text = text(ev, "text");
            let line = format!("{who} asks you to decide: {text}");
            let wording = words.then(|| Box::new(W::DecisionAsked { text }));
            Some(ActivityItem { line, wording, target, state, answered_by, ..base(ev, ActivityKind::WantsYou) })
        }
        EventKind::StateChanged | EventKind::DrainRequested if ev.payload["account_step"].is_object() => {
            let target = ev.handle.clone().map_or(ActivityTarget::Unknown, |handle| ActivityTarget::Agent { handle });
            let wording = if words { account_words(ev) } else { None };
            Some(ActivityItem { wording, target, state: ActivityState::AsItStood, ..base(ev, ActivityKind::Agent) })
        }
        EventKind::AgentExited | EventKind::StateChanged | EventKind::CutOff => {
            let handle = ev.handle.clone()?;
            let (line, parts) = match ev.kind {
                EventKind::StateChanged => {
                    let AgentState::QuotaExhausted { provider, dialog, .. } = serde_json::from_value(ev.payload.clone()).ok()? else { return None };
                    // (Its harness's menu at the limit, the person's alone to answer, said: what
                    // wants them.)
                    let menu = if dialog.is_some() { ": its menu is yours to answer" } else { "" };
                    (format!("{handle} ran out of quota ({provider}){menu}"), W::Quota { provider, menu: dialog.is_some() })
                }
                EventKind::CutOff => match ev.payload.get("why").and_then(|v| v.as_str()).filter(|why| !why.is_empty()) {
                    Some(why) => (format!("{handle} is cut off from the daemon: {why}"), W::CutOff { why: words.then(|| why.to_owned()) }),
                    None => (format!("{handle} is cut off from the daemon"), W::CutOff { why: None }),
                },
                _ => {
                    // (Ended as it started: its harness's own first line with its code, a
                    // setting its loader refused among them, never its code alone.)
                    let at_start = ev.payload.get("at_start").and_then(serde_json::Value::as_bool) == Some(true);
                    let said = ev.last_message.as_deref().filter(|_| at_start).and_then(|m| m.lines().map(str::trim).find(|l| !l.is_empty())).map(|l| crate::engine::hooks::one_line(l, 240));
                    match (ev.payload.get("code").and_then(|v| v.as_i64()), said) {
                        (Some(code), Some(said)) => (format!("{handle} stopped as it started: it exited with code {code}: {said}"), W::ExitAtStart { code, first: said }),
                        (Some(code), None) => (format!("{handle} stopped: it exited with code {code}"), W::Exited { code }),
                        (None, _) => (format!("{handle} stopped: it was lost as the host’s Olo Agent Armada restarted"), W::Lost),
                    }
                }
            };
            // (Its agent runs again now: said so, as an answered approval is. One cut off runs
            // on: again only once started again, in a run not cut off.)
            let state = if runs_again(now.agents.get(&handle).map(|a| &a.state)) && !now.cut_off.contains(&handle) { ActivityState::RunningAgain } else { ActivityState::Open };
            let wording = words.then(|| Box::new(parts));
            Some(ActivityItem { line, wording, target: ActivityTarget::Agent { handle }, state, ..base(ev, ActivityKind::Agent) })
        }
        // (An agent's conversation to choose: open while the marking it was raised by stands,
        // answered once a person chose, or it is marked again.)
        EventKind::DaemonNotice if ev.payload.get("conversation_to_choose").and_then(|v| v.as_bool()) == Some(true) && ev.payload.get("passed_over").is_none() => {
            let handle = ev.handle.clone()?;
            let at_ms = ev.payload.get("at_ms").and_then(|v| v.as_i64());
            let stands = at_ms.is_some() && now.agents.get(&handle).and_then(|a| a.unsure_at_ms) == at_ms;
            let state = if stands { ActivityState::Open } else { ActivityState::Answered };
            let line = format!("{handle}’s conversation may have changed: choose the one it resumes");
            let target = ActivityTarget::Conversation { handle };
            let answered_by = answered_by(&target, state, ev.seq, now);
            let wording = words.then(|| Box::new(W::ChooseConversation));
            Some(ActivityItem { line, wording, target, state, answered_by, ..base(ev, ActivityKind::WantsYou) })
        }
        // (An agent with no lead holding kept messages behind an unknown screen: an item for
        // the person directing it, pointing to its terminal; Open while the stall stands, and
        // AsItStood once the agent moves past it.)
        EventKind::DaemonNotice if ev.payload.get("unknown_screen_hold").and_then(|v| v.as_bool()) == Some(true) && ev.payload.get("no_lead").and_then(|v| v.as_bool()) == Some(true) => {
            let handle = ev.handle.clone()?;
            let state = if stall_stands(ev, &handle, now) { ActivityState::Open } else { ActivityState::AsItStood };
            let line = crate::engine::hooks::one_line(&ev.summary, 200);
            let wording = if words { stall_words(ev, &handle, &line).map(Box::new) } else { None };
            Some(ActivityItem { line, wording, target: ActivityTarget::Agent { handle }, state, ..base(ev, ActivityKind::Agent) })
        }
        EventKind::DaemonNotice if ev.payload.get("port_change").is_some() => {
            let wording = port_words(&ev.payload).map(Box::new);
            Some(ActivityItem { wording, state: ActivityState::AsItStood, ..base(ev, ActivityKind::Agent) })
        }
        EventKind::DaemonNotice if ev.payload.get("vault_share_expired").is_some() || ev.payload.get("vault_share_refused").is_some() => {
            let wording = words
                .then(|| {
                    let p = &ev.payload;
                    if let Some(id) = p["vault_share_expired"].as_str() {
                        Some(W::ShareExpired { item: id.into() })
                    } else {
                        Some(W::ShareRefused { item: p["vault_share_refused"].as_str()?.into(), caller: p["refused_caller"].as_str()?.into() })
                    }
                })
                .flatten()
                .map(Box::new);
            Some(ActivityItem { wording, state: ActivityState::AsItStood, ..base(ev, ActivityKind::Agent) })
        }
        EventKind::DaemonNotice if ev.payload["account_operation"].is_string() => {
            let wording = if words { account_words(ev) } else { None };
            Some(ActivityItem { wording, state: ActivityState::AsItStood, ..base(ev, ActivityKind::Agent) })
        }
        EventKind::DaemonNotice if ev.payload.get("account_hold").is_some() => {
            let hold = serde_json::from_value(ev.payload["account_hold"].clone()).ok()?;
            let wording = Some(Box::new(ActivityWording::AccountHold { hold }));
            Some(ActivityItem { wording, ..base(ev, ActivityKind::Agent) })
        }
        // (Host piece catch-up: held, failed, or missing helper asks the person; a completed
        // upgrade is one quiet item naming every piece that moved.)
        EventKind::DaemonNotice if ev.payload.get("host_update").and_then(|v| v.as_str()).is_some() => {
            let kind = ev.payload.get("host_update").and_then(|v| v.as_str())?;
            let target_rel = ev.payload.get("target").and_then(|v| v.as_str()).unwrap_or_default();
            let wording = if words { host_words(&ev.payload, kind, target_rel).map(Box::new) } else { None };
            match kind {
                "updated" => Some(ActivityItem { wording, target: ActivityTarget::HostUpdate, state: ActivityState::Answered, ..base(ev, ActivityKind::Agent) }),
                "held" | "failed" | "needs_helper" => {
                    let still_open = now.host_pieces.as_ref().is_some_and(|hp| {
                        let same_target = target_rel.is_empty() || hp.daemon_release.as_deref() == Some(target_rel);
                        same_target
                            && match kind {
                                "held" => matches!(hp.screens.sync, olo_armada_proto::PieceSyncState::Held { .. }),
                                "failed" => matches!(hp.screens.sync, olo_armada_proto::PieceSyncState::Failed { .. }),
                                "needs_helper" => matches!(hp.screens.sync, olo_armada_proto::PieceSyncState::NeedsHelper),
                                _ => false,
                            }
                    });
                    let state = if still_open { ActivityState::Open } else { ActivityState::Answered };
                    Some(ActivityItem { wording, target: ActivityTarget::HostUpdate, state, ..base(ev, ActivityKind::WantsYou) })
                }
                _ => None,
            }
        }
        // (What an agent's folder's settings (or the account's own Codex settings) bring,
        // told as it started: an item of its agent's, which wants nobody, said as the event
        // said it.)
        EventKind::FolderBringsChanged => {
            let handle = ev.handle.clone()?;
            let wording = if words { settings_words(ev, &handle).map(Box::new) } else { None };
            Some(ActivityItem { wording, target: ActivityTarget::Agent { handle }, state: ActivityState::Open, ..base(ev, ActivityKind::Agent) })
        }
        EventKind::DaemonNotice if ev.payload.get("codex_rate_limit_menu").is_some() => {
            let handle = ev.handle.clone()?;
            let wording = ev.payload["codex_rate_limit_menu"].as_str().filter(|_| words).map(|outcome| Box::new(W::CodexMenu { outcome: outcome.into() }));
            Some(ActivityItem { wording, target: ActivityTarget::Agent { handle }, state: ActivityState::AsItStood, ..base(ev, ActivityKind::Agent) })
        }
        EventKind::DaemonNotice if ev.payload.get("codex_filter_handover").and_then(|v| v.as_str()).is_some() => {
            let handle = ev.handle.clone()?;
            let outcome = ev.payload["codex_filter_handover"].as_str()?;
            let line = crate::engine::hooks::one_line(&ev.summary, 200);
            match outcome {
                "handover" => Some(ActivityItem { line, wording: None, target: ActivityTarget::Agent { handle }, state: ActivityState::AsItStood, ..base(ev, ActivityKind::Agent) }),
                "stopped" | "failed" => {
                    let standing = now.agents.get(&handle).map(|a| &a.state);
                    let open = match outcome {
                        "stopped" => matches!(standing, Some(AgentState::ContentFiltered { .. })),
                        _ => matches!(standing, Some(AgentState::ContentFiltered { .. })) || !runs_again(standing),
                    };
                    let state = if open { ActivityState::Open } else { ActivityState::Answered };
                    Some(ActivityItem { line, wording: None, target: ActivityTarget::Agent { handle }, state, ..base(ev, ActivityKind::WantsYou) })
                }
                _ => None,
            }
        }
        EventKind::JobFinished => {
            let job: olo_armada_proto::JobRecord = serde_json::from_value(ev.payload.clone()).ok()?;
            let line = match job.status {
                olo_armada_proto::JobStatus::Succeeded => format!("job {} passed", job.name),
                olo_armada_proto::JobStatus::Cancelled => format!("job {} was cancelled", job.name),
                _ => format!("job {} failed ({})", job.name, job.exit_code.map_or_else(|| "no exit code".to_owned(), |c| format!("exit {c}"))),
            };
            let wording = words.then(|| {
                let code = match job.status {
                    olo_armada_proto::JobStatus::Succeeded | olo_armada_proto::JobStatus::Cancelled => None,
                    _ => job.exit_code,
                };
                Box::new(W::JobResult { name: job.name, status: job.status, code })
            });
            Some(ActivityItem { line, wording, target: ActivityTarget::Job { job_id: job.job_id }, ..base(ev, ActivityKind::Job) })
        }
        EventKind::JobAsking => {
            let job: olo_armada_proto::JobRecord = serde_json::from_value(ev.payload.clone()).ok().filter(|j: &olo_armada_proto::JobRecord| j.asking)?;
            let line = format!("job {} may be waiting at its terminal for an answer", job.name);
            let wording = words.then(|| Box::new(W::JobAsking { name: job.name }));
            Some(ActivityItem { line, wording, target: ActivityTarget::Job { job_id: job.job_id }, ..base(ev, ActivityKind::Job) })
        }
        _ => None,
    }
}

/// Who answered what an item asked (`target`, at `asked`), where a person did and it is
/// answered: after it was asked (an agent's conversation is asked of again by one key).
fn answered_by(target: &ActivityTarget, state: ActivityState, asked: u64, now: &Now) -> Option<PersonNamed> {
    let key = match target {
        ActivityTarget::Approval { approval_id, .. } => approval_id.clone(),
        ActivityTarget::Question { question_id, .. } => question_id.clone(),
        ActivityTarget::Decision { entry_id } => entry_id.clone(),
        ActivityTarget::Conversation { handle } => format!("conversation:{handle}"),
        _ => return None,
    };
    now.answers.get(&key).filter(|(seq, _)| state == ActivityState::Answered && *seq > asked).map(|(_, by)| by.clone())
}

/// Who did what `ev` says: its agent, or the person its payload names.
fn actor(ev: &ArmadaEvent) -> String {
    ev.handle.clone().or_else(|| ev.payload.get("by_person").and_then(|v| v.as_str()).map(str::to_owned)).unwrap_or_else(|| "someone".into())
}

/// A pin's changes in a line: which, how many times, by whom. Said to be one's only where
/// `alone` made them all; else whose was the last (`last`), and no one is given another's.
fn changed_line(alone: Option<&str>, last: &str, title: &str, count: u32) -> String {
    match (count, alone) {
        (1, _) => format!("{last} changed the pin “{title}”"),
        (n, Some(who)) => format!("{who} changed the pin “{title}” {n} times"),
        (n, None) => format!("The pin “{title}” was changed {n} times, last by {last}"),
    }
}

/// A pin's changes counted and not yet written, as a list needs them ([`Pending`]).
struct Counting {
    n: u64,
    seen: u64,
    from_ms: i64,
    last_seq: Option<u64>,
    alone: Option<String>,
    last: String,
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use olo_armada_proto::activity::ActivityReading;
    use olo_armada_proto::files::Delivery;
    use olo_armada_proto::project::OLD_TERMINALS;
    use olo_armada_proto::{AgentManifest, ApprovalBox, AuthLevel, BoardSection, CliKind, JobRecord, JobStatus, MessageEnvelope, QuestionBox, RpcEnvelope, TargetSelector, UserIdentity};

    use super::super::tests::{agent_caller, project, test_engine};
    use super::*;

    /// Project `site`: `lead` (Claude Code, the project's lead), `b-1` below it, `b-2` below
    /// `b-1`, and `c-1` below the lead beside `b-1`.
    fn site(eng: &Arc<ArmadaEngine>) {
        project(eng, "site");
        for (handle, parent, cli) in [("lead", None, CliKind::Claude), ("b-1", Some("lead"), CliKind::Command), ("b-2", Some("b-1"), CliKind::Command), ("c-1", Some("lead"), CliKind::Command)] {
            let mut m = AgentManifest::minimal("site", handle, cli, "/srv/site");
            m.parent_handle = parent.map(Into::into);
            m.role = parent.is_none().then(|| "lead".into());
            let made = eng.handle(RpcEnvelope { id: 1, caller: CallerContext::operator(), request: Request::AgentUpsert { manifest: m, start_now: false } });
            assert!(made.ok, "{handle}: {:?}", made.error);
        }
    }

    /// A person as a bridge from elsewhere stamps them, by their key.
    fn person(handle: &str) -> CallerContext {
        let user = UserIdentity { handle: handle.into(), email: String::new(), display_name: handle.into(), auth_level: AuthLevel::VerifiedKey { fingerprint: format!("SHA256:{handle}") } };
        CallerContext { user: Some(user), ..CallerContext::operator() }
    }

    fn ask(eng: &Arc<ArmadaEngine>, caller: &CallerContext, request: Request) -> Result<ResponseData, String> {
        let reply = eng.handle(RpcEnvelope { id: 2, caller: caller.clone(), request });
        if reply.ok { Ok(reply.data.unwrap_or(ResponseData::Ok)) } else { Err(format!("{:?}: {:?}", reply.error_code, reply.error)) }
    }

    /// A pin's view: a new pin needs one.
    fn a_view() -> serde_json::Value {
        serde_json::json!({ "type": "column", "children": [{ "type": "stat", "label": "Done", "value": "{{n}}" }] })
    }

    fn list(eng: &Arc<ArmadaEngine>, caller: &CallerContext, kinds: &[ActivityKind], archived: bool) -> ActivityPage {
        match ask(eng, caller, Request::ActivityList { tree_id: "site".into(), kinds: kinds.to_vec(), archived, before_seq: None, limit: 0, news_after: None, sort: None, skip: 0 }) {
            Ok(ResponseData::Activity(page)) => page,
            other => panic!("no page: {other:?}"),
        }
    }

    /// An agent's event, as the daemon's own parts write it.
    fn event(eng: &Arc<ArmadaEngine>, handle: &str, kind: EventKind, summary: &str, payload: serde_json::Value) -> u64 {
        let agent = eng.db.get_agent("site", handle).unwrap();
        eng.emit("site", Some(&agent.agent_id), Some(handle), kind, summary.into(), payload, None).unwrap().seq
    }

    /// A person's write held off past the busy wait by another program's write lock is
    /// refused to them, `busy`, in words they can act on, and nothing is changed; a read
    /// meanwhile is answered at once, never waiting on that lock. (Refused, it was "sqlite
    /// error: database is locked", `db_error`, as a broken database is told.)
    #[test]
    fn a_write_held_off_past_the_busy_wait_is_refused_in_words_and_a_read_is_not() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let ana = person("ana");
        event(&eng, "b-1", EventKind::FileSent, "sent", serde_json::json!({ "item_id": "kept", "name": "report.pdf", "size": 2_100_000 }));
        let page = list(&eng, &ana, &[], false);
        assert_eq!(page.unseen, 1);
        let seqs = page.items.into_iter().flat_map(|i| i.seqs).collect();
        // (Another program's write, begun and held past the daemon's busy wait: closed as the
        // test ends, however it does.)
        let other = rusqlite::Connection::open(eng.db.path()).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let read = std::time::Instant::now();
        assert_eq!(list(&eng, &ana, &[], false).unseen, 1);
        assert!(read.elapsed() < Duration::from_secs(1), "a read waited on the write lock: {:?}", read.elapsed());
        let refused = super::super::tests::ask(&eng, &ana, Request::ActivityMark { tree_id: "site".into(), seqs, seen: Some(true), archived: None });
        drop(other);
        assert_eq!((refused.ok, refused.error_code.as_deref()), (false, Some("busy")), "{:?}", refused.error);
        assert_eq!(refused.error.as_deref(), Some("Olo Agent Armada’s state on this host was held by another program for over 5 s, and nothing was changed: try again"));
        assert_eq!(list(&eng, &ana, &[], false).unseen, 1, "a refused mark changed something");
    }

    fn state(eng: &Arc<ArmadaEngine>, handle: &str, state: AgentState) {
        let mut agent = eng.db.get_agent("site", handle).unwrap();
        agent.state = state;
        eng.db.save_agent(&mut agent).unwrap();
    }

    /// The list is what concerns a person, each item as what it is about stands now: an
    /// approval asked again is one item, said answered once it is; a file taken off the
    /// host, removed; a decision moved off the board's Decisions, answered; a pin removed,
    /// removed; a clean exit, a job that succeeded, a state's change and a turn's end of an
    /// agent below the lead are none; what a person did themselves comes to them seen. An
    /// older app's list of sent files still answers.
    #[test]
    fn activity_lists_what_concerns_a_person_as_it_stands_now() {
        let (eng, dir) = test_engine();
        site(&eng);
        let asked = AgentState::WaitingApproval(ApprovalBox {
            approval_id: "ap-1".into(),
            tool: Some("Bash".into()),
            command: Some("rm -rf target".into()),
            summary: "Bash".into(),
            choices: Vec::new(),
            raw_box: String::new(),
            raised_at: now_ms(),
            reraise_count: 0,
            screen_key: String::new(),
            words_from: String::new(),
            shown_whole: true,
            unread: false,
        });
        state(&eng, "b-1", asked.clone());
        event(&eng, "b-1", EventKind::ApprovalNeeded, "b-1 asks to run: rm -rf target", serde_json::to_value(&asked).unwrap());
        event(&eng, "b-1", EventKind::ApprovalNeeded, "b-1 asks to run: rm -rf target", serde_json::to_value(&asked).unwrap());
        let kept = Delivery {
            item_id: "kept".into(),
            tree_id: "site".into(),
            kind: Default::default(),
            from_handle: "b-1".into(),
            from_agent_id: None,
            at_ms: now_ms(),
            name: "report.pdf".into(),
            size: 2_100_000,
            sha256: String::new(),
            note: "the numbers".into(),
            owner: Default::default(),
            pixels: None,
        };
        eng.db.save_delivery(&kept).unwrap();
        event(&eng, "b-1", EventKind::FileSent, "sent", serde_json::json!({ "item_id": "kept", "name": "report.pdf", "size": 2_100_000 }));
        event(&eng, "b-1", EventKind::FileSent, "sent", serde_json::json!({ "item_id": "gone", "name": "old.log", "size": 10 }));
        event(&eng, "c-1", EventKind::AgentExited, "exited", serde_json::json!({ "code": 0 }));
        event(&eng, "b-2", EventKind::AgentExited, "exited", serde_json::json!({ "code": 1 }));
        event(&eng, "b-1", EventKind::StateChanged, "running", serde_json::to_value(AgentState::Working).unwrap());
        event(&eng, "b-1", EventKind::AgentIdle, "idle", serde_json::Value::Null);
        let quota = AgentState::QuotaExhausted { provider: "anthropic".into(), account: None, reset_at: None, detail: String::new(), dialog: Some(olo_armada_proto::CLAUDE_LIMIT_MENU_DIALOG.into()) };
        event(&eng, "c-1", EventKind::StateChanged, "out of quota", serde_json::to_value(&quota).unwrap());
        // (Its menu at the limit gone, still out of quota: no second item.)
        let mut still = serde_json::to_value(&quota).unwrap();
        still["still"] = true.into();
        event(&eng, "c-1", EventKind::StateChanged, "still out of quota", still);
        let job = |id: &str, status| JobRecord {
            job_id: id.into(),
            tree_id: "site".into(),
            requested_by: Some("b-1".into()),
            name: format!("build-{id}"),
            command: vec!["true".into()],
            cwd: "/srv/site".into(),
            lock_name: None,
            slot_name: None,
            status,
            exit_code: Some(if status == JobStatus::Failed { 101 } else { 0 }),
            output_path: None,
            summary: None,
            retry_on_capacity: false,
            retries: 0,
            created_at: now_ms(),
            started_at: None,
            finished_at: None,
            signal: None,
            start_error: None,
            cancelled_by: None,
            quiet: false,
            pid: None,
            pid_started: None,
            end_unknown: None, rerun_by: None, rerun_of: None, cancel_asked: false, tty: false, asking: false, archived_at: None, archived_by: None,
        };
        event(&eng, "b-1", EventKind::JobFinished, "failed", serde_json::to_value(job("j-1", JobStatus::Failed)).unwrap());
        event(&eng, "b-1", EventKind::JobFinished, "succeeded", serde_json::to_value(job("j-2", JobStatus::Succeeded)).unwrap());
        let b1 = agent_caller(&eng, "site", "b-1");
        let Ok(ResponseData::Board(board)) = ask(&eng, &b1, Request::BoardAdd { tree_id: "site".into(), section: BoardSection::DecisionsForOwner, text: "Ship on Friday?".into(), owner: None }) else { panic!("no board") };
        let decision = board.iter().find(|e| e.text == "Ship on Friday?").unwrap().id.clone();
        let ana = person("ana");
        ask(
            &eng,
            &ana,
            Request::PinSet {
                tree_id: "site".into(),
                name: "release".into(),
                title: Some("Release".into()),
                view: Some(a_view()),
                data: None,
                owner: Some("b-1".into()),
                wide: None,
                pictures: None,
                look: false,
                kind: None,
            },
        )
        .unwrap();
        ask(&eng, &ana, Request::PinRemove { tree_id: "site".into(), name: "release".into() }).unwrap();

        let kim = person("kim");
        let said = |page: &ActivityPage| page.items.iter().map(|i| (i.kind, i.line.clone(), i.state)).collect::<Vec<_>>();
        let page = list(&eng, &kim, &[], false);
        let open = ActivityState::Open;
        assert_eq!(
            said(&page),
            vec![
                (ActivityKind::Pin, "ana removed the pin “Release”".into(), ActivityState::Removed),
                (ActivityKind::Pin, "ana pinned “Release”".into(), ActivityState::Removed),
                (ActivityKind::WantsYou, "b-1 asks you to decide: Ship on Friday?".into(), open),
                (ActivityKind::Job, "job build-j-1 failed (exit 101)".into(), open),
                (ActivityKind::Agent, "c-1 ran out of quota (anthropic): its menu is yours to answer".into(), open),
                (ActivityKind::Agent, "b-2 stopped: it exited with code 1".into(), open),
                (ActivityKind::File, "b-1 sent old.log (10\u{a0}bytes)".into(), ActivityState::Removed),
                (ActivityKind::File, "b-1 sent report.pdf (2.1\u{a0}MB): the numbers".into(), open),
                (ActivityKind::WantsYou, "b-1 asks to run: rm -rf target".into(), open),
            ],
        );
        assert_eq!(page.items.iter().find(|i| i.kind == ActivityKind::File && i.state == open).and_then(|i| i.file.as_ref()).map(|f| f.item_id.as_str()), Some("kept"));
        // This old host used a shorter approval line. Its payload cannot
        // restore a command or other words absent from that line.
        assert!(page.items[..8].iter().all(|row| row.wording.is_some()));
        assert!(page.items[8].wording.is_none());
        assert_eq!((page.unseen, page.total), (9, 9));
        // (Answered: the box gone from the agent, the entry moved off Decisions.)
        state(&eng, "b-1", AgentState::Working);
        ask(&eng, &kim, Request::BoardMove { tree_id: "site".into(), entry_id: decision, section: BoardSection::Next, owner: None }).unwrap();
        let wants = list(&eng, &kim, &[ActivityKind::WantsYou], false);
        assert_eq!(wants.items.iter().map(|i| i.state).collect::<Vec<_>>(), vec![ActivityState::Answered, ActivityState::Answered]);
        assert_eq!(wants.total, 2);
        // (What a person did themselves is no news to them, a pin or a decision; to another
        // person it is.)
        ask(&eng, &ana, Request::BoardAdd { tree_id: "site".into(), section: BoardSection::DecisionsForOwner, text: "Rename the site?".into(), owner: None }).unwrap();
        let newest = |caller: &CallerContext| {
            let page = list(&eng, caller, &[], false);
            (page.items[0].line.clone(), page.items[0].seen, page.unseen)
        };
        assert_eq!(newest(&ana), ("ana asks you to decide: Rename the site?".to_owned(), true, 7));
        assert_eq!(newest(&kim), ("ana asks you to decide: Rename the site?".to_owned(), false, 10));
        // (An agent stopped on a failure that runs again says so; one lost as the daemon
        // restarted stopped on no failure of its own, and is listed.)
        state(&eng, "b-2", AgentState::Working);
        event(&eng, "c-1", EventKind::AgentExited, "lost", serde_json::json!({ "reconciled_on_startup": true, "terminal": false }));
        assert_eq!(
            said(&list(&eng, &kim, &[ActivityKind::Agent], false)),
            vec![
                (ActivityKind::Agent, "c-1 stopped: it was lost as the host’s Olo Agent Armada restarted".into(), open),
                (ActivityKind::Agent, "c-1 ran out of quota (anthropic): its menu is yours to answer".into(), open),
                (ActivityKind::Agent, "b-2 stopped: it exited with code 1".into(), ActivityState::RunningAgain),
            ],
        );
        // (An older app asks for what was sent as it did.)
        let Ok(ResponseData::Deliveries(sent)) = ask(&eng, &kim, Request::DeliveryList { tree_id: "site".into() }) else { panic!("no deliveries") };
        assert_eq!(sent.iter().map(|d| d.item_id.as_str()).collect::<Vec<_>>(), vec!["kept"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pin_updates_reach_both_windows_and_hold_presses_until_publish_or_expiry() {
        let (eng, dir) = test_engine();
        site(&eng);
        for handle in ["lead", "b-1", "b-2"] {
            let mut agent = eng.db.get_agent("site", handle).unwrap();
            agent.state = AgentState::Working;
            eng.db.save_agent(&mut agent).unwrap();
        }
        let owner = agent_caller(&eng, "site", "b-1");
        let lead = agent_caller(&eng, "site", "lead");
        let peer = agent_caller(&eng, "site", "b-2");
        let op = CallerContext::operator();
        let set = |view, owner| Request::PinSet { tree_id: "site".into(), name: "build".into(), title: None, view, data: None, owner, wide: None, pictures: None, look: false, kind: None };
        ask(&eng, &owner, set(Some(a_view()), None)).unwrap();
        let report = |percent, clear| Request::PinUpdating { tree_id: "site".into(), name: "build".into(), note: None, percent, clear };
        let listed = || {
            let ResponseData::Pins(pins) = ask(&eng, &op, Request::PinList { tree_id: "site".into() }).unwrap() else { panic!() };
            pins[0].updating.clone()
        };
        assert!(ask(&eng, &peer, report(Some(1), false)).is_err());
        assert!(ask(&eng, &owner, report(Some(101), false)).is_err());
        let windows = [eng.subscribe_push(), eng.subscribe_push()];
        let pushed = |active| {
            let until = Instant::now() + Duration::from_secs(10);
            for window in &windows {
                loop {
                    if let ServerPush::PinsUpdated { pins, .. } = window.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap()
                        && pins[0].updating.is_some() == active
                    {
                        assert_eq!(pins[0].updating, listed());
                        break;
                    }
                }
            }
        };
        ask(&eng, &owner, report(Some(42), false)).unwrap();
        pushed(true);
        assert_eq!(listed().unwrap().percent, Some(42));
        assert!(eng.db.get_pin("site", "build").unwrap().unwrap().updating.is_none());
        let press = Request::PinAction { tree_id: "site".into(), name: "build".into(), action: "go".into(), values: serde_json::Value::Null, attached: None, grid: None, ticked: None };
        assert!(ask(&eng, &op, press).unwrap_err().contains("pin_updating"));
        assert!(ask(&eng, &owner, set(Some(serde_json::Value::Null), None)).is_err());
        assert!(listed().is_some());
        ask(&eng, &owner, Request::PinData { tree_id: "site".into(), name: "build".into(), data: serde_json::json!({"n":4}), merge: false, look: false }).unwrap();
        pushed(false);
        ask(&eng, &lead, report(None, false)).unwrap();
        assert_eq!(listed().unwrap().by, "lead");
        ask(&eng, &owner, report(None, true)).unwrap();
        assert!(listed().is_none());
        ask(&eng, &lead, report(None, false)).unwrap();
        pushed(true);
        // Move the deadline forward so both windows have to hear the expiry from the writer.
        eng.pin_changes.pending.lock().unwrap().updating.values_mut().next().unwrap().until = Instant::now();
        eng.pin_changes.woken.notify_all();
        pushed(false);
        for handle in ["lead", "b-1"] {
            ask(&eng, &lead, report(None, false)).unwrap();
            let mut agent = eng.db.get_agent("site", handle).unwrap();
            agent.state = AgentState::Stopped;
            eng.broadcast(ServerPush::AgentUpdated(eng.view_of(&agent)));
            assert!(listed().is_none());
        }
        ask(&eng, &owner, report(None, false)).unwrap();
        ask(&eng, &owner, set(Some(a_view()), None)).unwrap();
        assert!(listed().is_none());
        ask(&eng, &owner, report(None, false)).unwrap();
        ask(&eng, &op, set(None, Some("b-2".into()))).unwrap();
        assert!(listed().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A pin changed every 100 ms for 3 s is one event and one item: the first change told
    /// at once, the rest counted, and the item says them all. What was counted is written as
    /// the daemon hands itself over, and is still that one item; a person who saw the item,
    /// counted changes and all, isn't told of them again once written.
    #[test]
    fn a_pin_changed_every_100_ms_for_3_s_is_one_event_one_item_and_a_push_a_second() {
        let (eng, dir) = test_engine();
        site(&eng);
        let b1 = agent_caller(&eng, "site", "b-1");
        let pushes = eng.subscribe_push();
        let began = std::time::Instant::now();
        ask(
            &eng,
            &b1,
            Request::PinSet {
                tree_id: "site".into(),
                name: "build".into(),
                title: Some("Build".into()),
                view: Some(a_view()),
                data: Some(serde_json::json!({ "n": 0 })),
                owner: None,
                wide: None,
                pictures: None,
                look: false,
                kind: None,
            },
        )
        .unwrap();
        for n in 1..=30 {
            ask(&eng, &b1, Request::PinData { tree_id: "site".into(), name: "build".into(), data: serde_json::json!({ "n": n }), merge: false, look: false }).unwrap();
            std::thread::sleep(Duration::from_millis(100));
        }
        let changed = || eng.db.list_events_since("site", 0, &[EventKind::PinChanged], 100).unwrap();
        assert_eq!(changed().len(), 1, "{:?}", changed());
        let items = |eng: &Arc<ArmadaEngine>| list(eng, &person("kim"), &[ActivityKind::Pin], false).items.into_iter().map(|i| i.line).collect::<Vec<_>>();
        assert_eq!(items(&eng), vec!["b-1 changed the pin “Build” 30 times".to_owned(), "b-1 pinned “Build”".to_owned()]);
        // (Ana sees the list as it is, counted changes and all: none of it is news to her
        // once they are written.)
        let ana = person("ana");
        let seqs = list(&eng, &ana, &[], false).items.into_iter().flat_map(|i| i.seqs).collect();
        ask(&eng, &ana, Request::ActivityMark { tree_id: "site".into(), seqs, seen: Some(true), archived: None }).unwrap();
        // (The apps told once a second, the first at once, the last the newest: waited for,
        // the writer making its held push by the real clock, later on a busy computer: a
        // fixed second and 0.3 s heard 26 and 28 of 30 last. 30 s is only a busy computer's.)
        let mut told: Vec<serde_json::Value> = Vec::new();
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while told.last() != Some(&serde_json::json!(30)) {
            match pushes.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
                Ok(ServerPush::PinsUpdated { pins, .. }) => told.push(pins[0].data["n"].clone()),
                Ok(_) => {}
                Err(_) => panic!("the newest, 30, not pushed in 30 s; pushed: {told:?}"),
            }
        }
        // (However loaded the machine: the first at once, then never two in a second.)
        let most = 1 + began.elapsed().as_millis().div_ceil(PINS_PUSHED_EVERY.as_millis()) as usize;
        assert!((2..=most).contains(&told.len()), "{} pushes in {:?}: {told:?}", told.len(), began.elapsed());
        assert_eq!((told.first(), told.last()), (Some(&serde_json::json!(0)), Some(&serde_json::json!(30))));
        eng.write_counted_pin_changes();
        assert_eq!(changed().iter().map(|e| e.payload["count"].as_u64()).collect::<Vec<_>>(), vec![Some(1), Some(29)]);
        assert_eq!(items(&eng), vec!["b-1 changed the pin “Build” 30 times".to_owned(), "b-1 pinned “Build”".to_owned()]);
        assert_eq!(list(&eng, &ana, &[], false).unseen, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A job's end is the person's to hear where it failed, whoever asked for it, and where a
    /// person asked for it or ran it again, however it ended; an agent's own that passed or
    /// was cancelled is that agent's; a quiet one's (`--quiet`) is news only where it failed.
    /// Its line says how it ended. (B5. Before: a job a person asked for that passed was told
    /// to nobody, and every job's line said it failed.)
    #[test]
    fn a_persons_job_is_listed_however_it_ends_an_agents_when_it_fails() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let job = |id: &str, status, by: &str, rerun_by: Option<&str>, quiet: bool| JobRecord {
            job_id: id.into(),
            tree_id: "site".into(),
            requested_by: Some(by.into()),
            name: format!("build-{id}"),
            command: vec!["true".into()],
            cwd: "/srv/site".into(),
            lock_name: None,
            slot_name: None,
            status,
            exit_code: match status {
                JobStatus::Failed => Some(101),
                JobStatus::Succeeded => Some(0),
                _ => None,
            },
            output_path: None,
            summary: None,
            retry_on_capacity: false,
            retries: 0,
            created_at: now_ms(),
            started_at: None,
            finished_at: None,
            signal: None,
            start_error: None,
            cancelled_by: None,
            quiet,
            pid: None,
            pid_started: None,
            end_unknown: None,
            rerun_by: rerun_by.map(Into::into),
            rerun_of: rerun_by.map(|_| "j-0".into()),
            cancel_asked: false,
            tty: false,
            asking: false,
            archived_at: None,
            archived_by: None,
        };
        for (id, status, by, again, quiet) in [
            ("j-1", JobStatus::Failed, "b-1", None, false),
            ("j-2", JobStatus::Succeeded, "b-1", None, false),
            ("j-3", JobStatus::Cancelled, "b-1", None, false),
            ("j-4", JobStatus::Succeeded, "@ana", None, false),
            ("j-5", JobStatus::Cancelled, "@ana", None, false),
            ("j-6", JobStatus::Succeeded, "b-1", Some("@ana"), false),
            ("j-7", JobStatus::Succeeded, "@ana", None, true),
            ("j-8", JobStatus::Failed, "@ana", None, true),
        ] {
            // (As the runner writes it: by its agent, or by nobody for a person's.)
            let agent = (!by.starts_with('@')).then(|| eng.db.get_agent("site", by).unwrap().agent_id);
            let handle = (!by.starts_with('@')).then_some(by);
            eng.emit("site", agent.as_deref(), handle, EventKind::JobFinished, format!("job {id} ended"), serde_json::to_value(job(id, status, by, again, quiet)).unwrap(), None).unwrap();
        }
        let page = list(&eng, &person("sam"), &[ActivityKind::Job], false);
        let lines = page.items.iter().map(|i| i.line.as_str()).collect::<Vec<_>>();
        assert_eq!(lines, ["job build-j-8 failed (exit 101)", "job build-j-6 passed", "job build-j-5 was cancelled", "job build-j-4 passed", "job build-j-1 failed (exit 101)"]);
        super::super::tests::ended(eng);
    }

    /// The list in each order a person can choose, both ways, and paged in it: by when
    /// (oldest first, or newest as it comes); by who (by name, the newest first among one
    /// name's, one with no one under Who after the rest either way); by what (files, then
    /// agents, then jobs, as the Show menu lists them, each by its words, then the newest
    /// first); and a sorted list's pages, by `skip`, make up the whole in that order.
    #[test]
    fn the_list_comes_in_the_order_asked_and_pages_in_it() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let job = |id: &str, by: &str| serde_json::json!({ "job_id": id, "tree_id": "site", "requested_by": by, "name": format!("build-{id}"), "command": ["true"], "cwd": "/srv/site", "status": "failed", "exit_code": 101, "created_at": now_ms() });
        let s1 = event(&eng, "b-2", EventKind::AgentExited, "exited", serde_json::json!({ "code": 1 }));
        let s2 = event(&eng, "b-1", EventKind::FileSent, "sent", serde_json::json!({ "item_id": "f-2", "name": "report.pdf", "size": 10 }));
        let s3 = event(&eng, "c-1", EventKind::AgentExited, "exited", serde_json::json!({ "code": 1 }));
        // (A person's job: by nobody the list can name.)
        let s4 = eng.emit("site", None, None, EventKind::JobFinished, "failed".into(), job("j-1", "@ana"), None).unwrap().seq;
        let s5 = event(&eng, "b-1", EventKind::FileSent, "sent", serde_json::json!({ "item_id": "f-5", "name": "notes.txt", "size": 10 }));
        let s6 = event(&eng, "c-1", EventKind::JobFinished, "failed", job("j-2", "c-1"));
        let sam = person("sam");
        let sorted = |by, up, skip, limit| match ask(
            &eng,
            &sam,
            Request::ActivityList { tree_id: "site".into(), kinds: Vec::new(), archived: false, before_seq: None, limit, news_after: None, sort: Some(ActivitySort { by, up }), skip },
        ) {
            Ok(ResponseData::Activity(page)) => page,
            other => panic!("no page: {other:?}"),
        };
        let seqs = |page: &ActivityPage| page.items.iter().map(|i| i.seq).collect::<Vec<u64>>();
        let newest = list(&eng, &sam, &[], false);
        assert_eq!(seqs(&newest), [s6, s5, s4, s3, s2, s1], "as it comes: {:?}", newest.items.iter().map(|i| &i.line).collect::<Vec<_>>());
        for (by, up, order) in [
            (ActivitySortBy::When, true, [s1, s2, s3, s4, s5, s6]),
            (ActivitySortBy::When, false, [s6, s5, s4, s3, s2, s1]),
            (ActivitySortBy::Who, true, [s5, s2, s1, s6, s3, s4]),
            (ActivitySortBy::Who, false, [s6, s3, s1, s5, s2, s4]),
            (ActivitySortBy::What, true, [s5, s2, s1, s3, s4, s6]),
            (ActivitySortBy::What, false, [s6, s4, s3, s1, s2, s5]),
        ] {
            let whole = sorted(by, up, 0, 0);
            assert_eq!((seqs(&whole), whole.total, whole.more), (order.to_vec(), 6, false), "{by:?}, up {up}: {:?}", whole.items.iter().map(|i| &i.line).collect::<Vec<_>>());
            let pages: Vec<ActivityPage> = [0, 4].into_iter().map(|skip| sorted(by, up, skip, 4)).collect();
            assert_eq!(pages.iter().map(|p| p.more).collect::<Vec<_>>(), [true, false], "{by:?}, up {up}");
            assert_eq!(pages.iter().flat_map(seqs).collect::<Vec<_>>(), order, "{by:?}, up {up}: its pages, one after another");
        }
        super::super::tests::ended(eng);
    }

    /// A failed job's line is news to nobody once the job is archived: shown seen and
    /// counted for no person, whoever archived it; put back, it is news again to those who
    /// hadn't seen it. (Before: a failed job stayed in every person's count till each saw its
    /// line, archived or not.)
    #[test]
    fn an_archived_jobs_line_is_news_to_nobody() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let job: JobRecord = serde_json::from_value(serde_json::json!({ "job_id": "j-1", "tree_id": "site", "requested_by": "b-1", "name": "build", "command": ["false"], "cwd": "/srv/site", "status": "failed", "exit_code": 1, "created_at": 1, "started_at": 1, "finished_at": 2 })).unwrap();
        eng.db.save_job(&job).unwrap();
        let agent = eng.db.get_agent("site", "b-1").unwrap().agent_id;
        eng.emit("site", Some(&agent), Some("b-1"), EventKind::JobFinished, "job build ended".into(), serde_json::to_value(&job).unwrap(), None).unwrap();
        let news = |who: &str| {
            let page = list(&eng, &person(who), &[], false);
            (page.unseen, page.items.iter().find(|i| i.kind == ActivityKind::Job).map(|i| i.seen))
        };
        assert_eq!(news("sam"), (1, Some(false)));
        let archive = |archived: bool| ask(&eng, &person("ana"), Request::JobArchive { job_ids: vec!["j-1".into()], archived }).unwrap();
        archive(true);
        assert_eq!((news("sam"), news("ana")), ((0, Some(true)), (0, Some(true))), "an archived job's line still news");
        archive(false);
        assert_eq!(news("sam"), (1, Some(false)));
        super::super::tests::ended(eng);
    }

    /// What one person sees or archives is theirs: another, through another key, still has
    /// it new; an app on this computer by the first one's handle is them, one person with
    /// one set of marks (each record says how the host knew them); an agent has no marks to
    /// put.
    #[test]
    fn marks_are_each_persons_own() {
        let (eng, dir) = test_engine();
        site(&eng);
        let seq = event(&eng, "b-2", EventKind::AgentExited, "exited", serde_json::json!({ "code": 1 }));
        let ana = person("ana");
        ask(&eng, &ana, Request::ActivityMark { tree_id: "site".into(), seqs: vec![seq], seen: Some(true), archived: Some(true) }).unwrap();
        let theirs = list(&eng, &ana, &[], true);
        assert_eq!((theirs.items.len(), theirs.items[0].seen, theirs.items[0].archived, theirs.unseen), (1, true, true, 0));
        assert!(list(&eng, &ana, &[], false).items.is_empty());
        let page = list(&eng, &person("kim"), &[], false);
        assert_eq!((page.items.len(), page.items[0].seen, page.unseen), (1, false, 1));
        let theirs_here = list(&eng, &local("ana"), &[], true);
        assert_eq!((theirs_here.items.len(), theirs_here.items[0].seen, theirs_here.unseen), (1, true, 0));
        let refused = ask(&eng, &agent_caller(&eng, "site", "lead"), Request::ActivityMark { tree_id: "site".into(), seqs: vec![seq], seen: Some(true), archived: None });
        assert!(refused.is_err_and(|e| e.contains("persons_marks")));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A turn's end told again with its words (`corrects`: its record wrote them after its
    /// screen showed it at rest) is that turn's end to a person: its row has the later's
    /// words and stays as each person marked the earlier, seen or archived; a mark put on the
    /// earlier once the later has come (by an app that listed the earlier) is on the later
    /// too; and the later is no news to an app that had heard of the earlier. (Before: the
    /// later was the agent's newest turn's end, unmarked: what a person had seen was new
    /// again, and noted again.)
    #[test]
    fn a_turns_end_told_again_stays_as_a_person_marked_it() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let mut lead = eng.db.get_agent("site", "lead").unwrap();
        (lead.state, lead.wait_state) = (AgentState::Idle, WaitState::WaitingForLead);
        eng.db.save_agent(&mut lead).unwrap();
        let (ana, kim) = (person("ana"), person("kim"));
        let mark = |seq: u64, seen: Option<bool>, archived: Option<bool>| ask(&eng, &kim, Request::ActivityMark { tree_id: "site".into(), seqs: vec![seq], seen, archived }).unwrap();
        let ended = || event(&eng, "lead", EventKind::AgentIdle, "lead -> idle", serde_json::to_value(AgentState::Idle).unwrap());
        // (Told again as the daemon tells it: the agent's state, and the turn's end it corrects.)
        let again = |words: &str| {
            let mut lead = eng.db.get_agent("site", "lead").unwrap();
            lead.last_message = Some(words.into());
            eng.db.save_agent(&mut lead).unwrap();
            event(&eng, "lead", EventKind::AgentIdle, "lead -> idle (final turn text)", eng.correcting(&lead))
        };
        let rows = |who: &CallerContext, archived: bool| list(&eng, who, &[ActivityKind::Agent], archived).items.iter().map(|i| (i.seq, i.line.clone(), i.seen, i.archived)).collect::<Vec<_>>();
        let news = |after: u64| match ask(
            &eng,
            &kim,
            Request::ActivityList { tree_id: "site".into(), kinds: Vec::new(), archived: false, before_seq: None, limit: 0, news_after: Some(after), sort: None, skip: 0 },
        ) {
            Ok(ResponseData::Activity(page)) => page.news.iter().map(|i| i.seq).collect::<Vec<_>>(),
            other => panic!("no page: {other:?}"),
        };

        let first = ended();
        mark(first, Some(true), None);
        let second = again("Done: the site is up.");
        let line = "lead is waiting for you: Done: the site is up.".to_owned();
        assert_eq!(rows(&kim, false), vec![(second, line.clone(), true, false)], "seen, told again");
        assert_eq!(rows(&ana, false), vec![(second, line, false, false)], "another person's marks are theirs");
        mark(second, None, Some(true));
        let third = again("Done: the site is up, and its docs.");
        assert_eq!(rows(&kim, true), vec![(third, "lead is waiting for you: Done: the site is up, and its docs.".into(), true, true)], "archived, told again");
        assert!(rows(&kim, false).is_empty());

        // (A turn after: told again before an app that listed its end marks it.)
        let fourth = ended();
        let fifth = again("Ready for review.");
        assert_eq!(news(fourth), Vec::<u64>::new(), "an app that heard of its end isn't told it again");
        assert_eq!(news(fourth - 1), vec![fifth], "one that hadn't is told it once");
        mark(fourth, Some(true), None);
        assert_eq!(rows(&kim, false), vec![(fifth, "lead is waiting for you: Ready for review.".into(), true, false)], "its earlier marked after it came");
    }

    /// An agent that isn't the lead lists what it and the agents below it did, never a
    /// sibling's; the lead lists the tree's.
    #[test]
    fn an_agent_lists_its_own_and_those_below_it() {
        let (eng, dir) = test_engine();
        site(&eng);
        for handle in ["b-1", "b-2", "c-1"] {
            event(&eng, handle, EventKind::AgentExited, "exited", serde_json::json!({ "code": 2 }));
        }
        let by = |handle: &str| {
            let page = list(&eng, &agent_caller(&eng, "site", handle), &[], false);
            // (An agent has no marks: nothing in its list is new to it.)
            assert!(!page.marked && page.unseen == 0 && page.items.iter().all(|i| !i.seen && !i.archived), "{page:?}");
            page.items.into_iter().filter_map(|i| i.by).collect::<Vec<_>>()
        };
        assert_eq!(by("b-1"), vec!["b-2", "b-1"]);
        assert_eq!(by("lead"), vec!["c-1", "b-2", "b-1"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Pin `name`'s changes as the pin writer writes them, a minute's at a time: `count`
    /// changes each, `times` times (written straight, as a day of them would be).
    fn pin_written(eng: &Arc<ArmadaEngine>, name: &str, times: usize) {
        let agent = eng.db.get_agent("site", "b-1").unwrap();
        for _ in 0..times {
            let payload = serde_json::json!({ "name": name, "title": name, "count": 1, "first_ms": now_ms() });
            eng.db.append_event("site", Some(&agent.agent_id), Some("b-1"), EventKind::PinChanged, format!("b-1 changed the pin “{name}”"), payload, None).unwrap();
        }
    }

    fn pin(eng: &Arc<ArmadaEngine>, name: &str) {
        let b1 = agent_caller(eng, "site", "b-1");
        ask(
            eng,
            &b1,
            Request::PinSet {
                tree_id: "site".into(),
                name: name.into(),
                title: Some(name.into()),
                view: Some(a_view()),
                data: Some(serde_json::json!({ "n": 0 })),
                owner: None,
                wide: None,
                pictures: None,
                look: false,
                kind: None,
            },
        )
        .unwrap();
    }

    /// A page says the newest `PINS_NEW_MOST` pins new to the person, two events each at
    /// most, so that one mark (which takes `ACTIVITY_REACH`) marks them all; marked, the
    /// one past them comes on the next page. (Fault: with more pins new than one mark takes,
    /// the Pins tab's mark was refused, `too_many`, and its pins stayed new for good.)
    #[test]
    fn a_pages_new_pins_are_the_newest_one_mark_takes_and_the_rest_come_after() {
        let (eng, _dir) = test_engine();
        site(&eng);
        pin(&eng, "p0");
        let made = eng.db.get_pin("site", "p0").unwrap().unwrap();
        let b1 = Actor { handle: Some("b-1".into()), agent_id: Some(eng.db.get_agent("site", "b-1").unwrap().agent_id), person: None, known: None };
        let most = olo_armada_proto::activity::PINS_NEW_MOST;
        for n in 1..=most {
            let name = format!("p{n}");
            eng.db.save_pin(&olo_armada_proto::PinInfo { name: name.clone(), title: name.clone(), ..made.clone() }).unwrap();
            eng.pin_told("site", &name, &name, EventKind::PinAdded, &b1);
        }
        pin_written(&eng, &format!("p{most}"), 3);
        let sam = person("sam");
        let page = list(&eng, &sam, &[], false);
        assert_eq!(page.pins_new.len(), most);
        assert!(page.pins_new.iter().all(|p| p.added && p.name != "p0" && p.seqs.len() <= 2), "the newest, each pinned, two events at most");
        let seqs: Vec<u64> = page.pins_new.iter().flat_map(|p| p.seqs.clone()).collect();
        ask(&eng, &sam, Request::ActivityMark { tree_id: "site".into(), seqs, seen: Some(true), archived: None }).expect("one mark takes them");
        let left = list(&eng, &sam, &[], false).pins_new;
        assert_eq!(left.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["p0"], "{left:?}");
    }

    /// A pin's changes in a row are one row, seen or not: seen, it says them all; changed
    /// again, it is new again and says the changes since; seen, all of them again. Made
    /// new again by the person, it is new with them all. The person's own changes are no
    /// news to them; an agent's among them are, whoever changed it last. Seen while its
    /// changes are still counted, it is new again with those after alone.
    #[test]
    fn a_pins_changes_are_one_row_new_again_when_it_changes_after_being_seen() {
        let (eng, dir) = test_engine();
        site(&eng);
        pin(&eng, "build");
        let b1 = agent_caller(&eng, "site", "b-1");
        let change = |n: u64| ask(&eng, &b1, Request::PinData { tree_id: "site".into(), name: "build".into(), data: serde_json::json!({ "n": n }), merge: false, look: false }).unwrap();
        let kim = person("kim");
        let pins = |eng: &Arc<ArmadaEngine>| list(eng, &kim, &[ActivityKind::Pin], false).items.into_iter().map(|i| (i.line, i.seen, i.count)).collect::<Vec<_>>();
        let see = |eng: &Arc<ArmadaEngine>| {
            let seqs = list(eng, &kim, &[], false).items.into_iter().flat_map(|i| i.seqs).collect();
            ask(eng, &kim, Request::ActivityMark { tree_id: "site".into(), seqs, seen: Some(true), archived: None }).unwrap();
        };
        let changed = |n: u32| if n == 1 { "b-1 changed the pin “build”".to_owned() } else { format!("b-1 changed the pin “build” {n} times") };
        let pinned = ("b-1 pinned “build”".to_owned(), true, 1);
        change(1);
        see(&eng);
        assert_eq!(pins(&eng), vec![(changed(1), true, 1), pinned.clone()]);
        // (Changed again within the minute: counted, not yet written, and new.)
        change(2);
        change(3);
        assert_eq!(pins(&eng), vec![(changed(2), false, 2), pinned.clone()]);
        // (Written, as the daemon hands itself over: still the one row, still new.)
        eng.write_counted_pin_changes();
        assert_eq!(pins(&eng), vec![(changed(2), false, 2), pinned.clone()]);
        see(&eng);
        assert_eq!(pins(&eng), vec![(changed(3), true, 3), pinned.clone()]);
        // (Written a minute's at a time for an hour: one row.)
        pin_written(&eng, "build", 60);
        assert_eq!(pins(&eng), vec![(changed(60), false, 60), pinned.clone()]);
        // (Made new again by the person: new, with them all.)
        let head = list(&eng, &kim, &[ActivityKind::Pin], false).items[0].seqs.clone();
        ask(&eng, &kim, Request::ActivityMark { tree_id: "site".into(), seqs: head.clone(), seen: Some(true), archived: None }).unwrap();
        ask(&eng, &kim, Request::ActivityMark { tree_id: "site".into(), seqs: head, seen: Some(false), archived: None }).unwrap();
        assert_eq!(pins(&eng), vec![(changed(63), false, 63), pinned]);
        // (The person's own changes are no news to them, written or still counted; an
        // agent's among them are.)
        see(&eng);
        let own = |n: u64| ask(&eng, &kim, Request::PinData { tree_id: "site".into(), name: "build".into(), data: serde_json::json!({ "n": n }), merge: false, look: false }).unwrap();
        own(10);
        own(11);
        assert!(pins(&eng)[0].1, "{:?}", pins(&eng));
        eng.write_counted_pin_changes();
        assert!(pins(&eng)[0].1, "{:?}", pins(&eng));
        own(12);
        change(13);
        own(14);
        assert!(!pins(&eng)[0].1, "{:?}", pins(&eng));
        eng.write_counted_pin_changes();
        // (Not said to be kim's: one of the two was b-1's.)
        assert_eq!(pins(&eng)[0], ("The pin “build” was changed 2 times, last by kim".to_owned(), false, 2));
        // (Seen while still counted, then changed again: new, with the changes since alone,
        // counted and as written; the apps told once, as each count became news.)
        let pushes = eng.subscribe_push();
        let told = || pushes.try_iter().filter(|p| matches!(p, ServerPush::PinNews { .. })).count();
        change(20);
        change(21);
        assert_eq!(told(), 1);
        see(&eng);
        assert!(pins(&eng)[0].1, "{:?}", pins(&eng));
        change(22);
        change(23);
        assert_eq!(told(), 1);
        assert_eq!(pins(&eng)[0], (changed(2), false, 2));
        eng.write_counted_pin_changes();
        assert_eq!(pins(&eng)[0], (changed(2), false, 2));
        see(&eng);
        // (b-1's two alone, counted or written; the run seen whole, kim's among them.)
        assert_eq!(pins(&eng)[0], ("The pin “build” was changed 72 times, last by b-1".to_owned(), true, 72));
        // (And their own after it, among an agent's, still none: no news, nothing told.)
        change(30);
        change(31);
        see(&eng);
        let _ = told();
        own(32);
        assert_eq!((pins(&eng)[0].1, told()), (true, 0), "{:?}", pins(&eng));
        change(33);
        assert_eq!((pins(&eng)[0].clone(), told()), ((changed(1), false, 1), 1));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A pin's changes counted when their minute has passed, the writer not yet there, are
    /// written before the next change, which begins the next minute: all of them listed.
    /// (The next change replaced them, and they were never written.)
    #[test]
    fn a_pins_changes_counted_past_their_minute_are_written_before_the_next() {
        let (eng, dir) = test_engine();
        site(&eng);
        pin(&eng, "build");
        // (The writer said to be there, and none started: nothing but the next change can
        // write what is counted. One started woke for the push held after the first change,
        // a second on, and under load wrote the counted changes itself after the minute was
        // turned back below and before the next change: "2 times", where 4.)
        eng.pin_changes.writer.store(true, std::sync::atomic::Ordering::SeqCst);
        let b1 = agent_caller(&eng, "site", "b-1");
        let change = |n: u64| ask(&eng, &b1, Request::PinData { tree_id: "site".into(), name: "build".into(), data: serde_json::json!({ "n": n }), merge: false, look: false }).unwrap();
        for n in 1..=3 {
            change(n);
        }
        // (Its minute passed, and the writer, asleep till then, not yet woken.)
        if let Some(p) = eng.pin_changes.pending.lock().unwrap().counted.get_mut(&("site".to_owned(), "build".to_owned())) {
            assert_eq!(p.count, 2);
            p.written -= PIN_CHANGES_EVERY + Duration::from_secs(1);
        }
        change(4);
        let items = list(&eng, &person("kim"), &[ActivityKind::Pin], false).items;
        assert_eq!((items[0].line.as_str(), items[0].count), ("b-1 changed the pin “build” 4 times", 4));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What is still asked of the person is listed however far back it was asked: a
    /// decision under Decisions, a file still on the host, whatever came after it (6,000
    /// pin changes, and 5,000 items more than the list reaches).
    #[test]
    fn what_is_still_asked_is_listed_however_far_back() {
        let (eng, dir) = test_engine();
        site(&eng);
        let b1 = agent_caller(&eng, "site", "b-1");
        ask(&eng, &b1, Request::BoardAdd { tree_id: "site".into(), section: BoardSection::DecisionsForOwner, text: "Ship on Friday?".into(), owner: None }).unwrap();
        for name in ["build", "deploy", "tests"] {
            pin(&eng, name);
            pin_written(&eng, name, 2_000);
        }
        let kim = person("kim");
        let wants = |eng: &Arc<ArmadaEngine>| list(eng, &kim, &[ActivityKind::WantsYou], false).items.into_iter().map(|i| (i.line, i.state)).collect::<Vec<_>>();
        let decision = vec![("b-1 asks you to decide: Ship on Friday?".to_owned(), ActivityState::Open)];
        assert_eq!(wants(&eng), decision);
        let agent = eng.db.get_agent("site", "b-2").unwrap();
        for _ in 0..ACTIVITY_REACH + 1 {
            eng.db.append_event("site", Some(&agent.agent_id), Some("b-2"), EventKind::AgentExited, "b-2 exited with code 1", serde_json::json!({ "code": 1 }), None).unwrap();
        }
        assert_eq!(wants(&eng), decision);
        let took = std::time::Instant::now();
        let all = list(&eng, &kim, &[], false);
        let took = took.elapsed();
        let held = std::time::Instant::now();
        let reach = eng.db.activity_reach("site", "kim", ACTIVITY_REACH).unwrap().len();
        eprintln!("a full reach ({reach} items, 6,000 pin changes and 3 runs, a decision past it): the list in {took:?}, the reach's hold of the lock {:?}", held.elapsed());
        // (Every item reached, the three pins' rows and the decision: the page the newest.)
        assert_eq!((all.total as usize, all.items.len(), all.more), (ACTIVITY_REACH + 3 + 1, ACTIVITY_PAGE_MAX as usize, true));
        // (A mark of as many as a list reaches, its one transaction; more, refused in words.)
        let mut seqs: Vec<u64> = eng.db.activity_reach("site", "kim", ACTIVITY_REACH).unwrap().into_iter().map(|r| r.seq).collect();
        let took = std::time::Instant::now();
        ask(&eng, &kim, Request::ActivityMark { tree_id: "site".into(), seqs: seqs.clone(), seen: Some(true), archived: None }).unwrap();
        eprintln!("a mark of {} items: {:?}", seqs.len(), took.elapsed());
        seqs.push(1);
        let refused = ask(&eng, &kim, Request::ActivityMark { tree_id: "site".into(), seqs, seen: Some(true), archived: None }).expect_err("more than a list reaches, marked");
        assert!(refused.contains("at most 5000 items are marked at once"), "{refused}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A list costs what it lists, not what the tree has done: a tree of a million events
    /// of other kinds and 200 of Activity's is listed for what a tree of those 200 alone
    /// is, and so is the read that holds the database's one lock (the reach). Counted in
    /// what SQLite does, its machine's steps, not in milliseconds: a busy computer stretched
    /// a sound list past the 200 ms it was given (207 ms to 1.18 s, cost-tests). (Before,
    /// every event of the tree was read under the lock: 0.9 s at 1.35 million.)
    #[test]
    fn a_list_costs_what_it_lists_not_what_the_tree_has_done() {
        let (eng, dir) = test_engine();
        site(&eng);
        // (The same 200 alone, in a tree of their own.)
        project(&eng, "calm");
        let calm = eng.handle(RpcEnvelope { id: 1, caller: CallerContext::operator(), request: Request::AgentUpsert { manifest: AgentManifest::minimal("calm", "b-2", CliKind::Command, "/srv/calm"), start_now: false } });
        assert!(calm.ok, "{:?}", calm.error);
        let calm = eng.db.get_agent("calm", "b-2").unwrap();
        let made = std::time::Instant::now();
        let agent = eng.db.get_agent("site", "b-2").unwrap();
        let kind = serde_json::to_string(&EventKind::PeerMessage).unwrap();
        for block in 0..200 {
            eng.db.with_conn(|c| {
                let tx = c.transaction().unwrap();
                {
                    let mut add = tx.prepare("INSERT INTO events(ts, tree_id, agent_id, handle, kind, summary, payload_json) VALUES(?1, 'site', ?2, 'b-2', ?3, 'message to lead', '{\"to\":\"lead\"}')").unwrap();
                    for _ in 0..5_000 {
                        add.execute(rusqlite::params![now_ms(), agent.agent_id, kind]).unwrap();
                    }
                }
                tx.commit().unwrap();
            });
            let item = format!("f-{block}");
            eng.db.append_event("site", Some(&agent.agent_id), Some("b-2"), EventKind::FileSent, "sent", serde_json::json!({ "item_id": item, "name": "out.log", "size": 10 }), None).unwrap();
            eng.db.append_event("calm", Some(&calm.agent_id), Some("b-2"), EventKind::FileSent, "sent", serde_json::json!({ "item_id": item, "name": "out.log", "size": 10 }), None).unwrap();
        }
        let made = made.elapsed();
        // (The steps of the daemon's one connection taken on this thread: what the list and
        // the reach ask of it, nothing another thread of the engine reads meanwhile.)
        let steps = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (counted, me) = (steps.clone(), std::thread::current().id());
        eng.db.with_conn(|c| {
            c.progress_handler(
                1,
                Some(move || {
                    if std::thread::current().id() == me {
                        counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    false
                }),
            )
            .unwrap()
        });
        let step = || steps.load(std::sync::atomic::Ordering::Relaxed);
        let dana = person("dana");
        // (A tree's list, then its reach: each one's steps and time.)
        let cost = |tree: &str| {
            let (from, at) = (step(), std::time::Instant::now());
            let page = match ask(&eng, &dana, Request::ActivityList { tree_id: tree.into(), kinds: Vec::new(), archived: false, before_seq: None, limit: 0, news_after: None, sort: None, skip: 0 }) {
                Ok(ResponseData::Activity(page)) => page,
                other => panic!("{tree}: no page: {other:?}"),
            };
            let listed = (step() - from, at.elapsed());
            assert_eq!((page.total, page.items.len()), (200, 200), "{tree}");
            let (from, at) = (step(), std::time::Instant::now());
            let reach = eng.db.activity_reach(tree, "dana", ACTIVITY_REACH).unwrap();
            assert_eq!(reach.len(), 200, "{tree}");
            (listed, (step() - from, at.elapsed()))
        };
        let (calm, site) = (cost("calm"), cost("site"));
        eprintln!(
            "1,000,000 events and 200 of Activity's (made in {made:?}): the list {} steps ({:?}), the reach under the lock {} ({:?}); the 200 alone: {} ({:?}), {} ({:?})",
            site.0.0, site.0.1, site.1.0, site.1.1, calm.0.0, calm.0.1, calm.1.0, calm.1.1
        );
        // (What each costs there, twice and a little over at most: a list that read the
        // tree's every event would be thousands of times what the 200 alone cost.)
        let within = |there: u64, alone: u64| there <= 2 * alone + 1_000;
        assert!(within(site.0.0, calm.0.0), "the list cost {} steps, the 200 alone {}", site.0.0, calm.0.0);
        assert!(within(site.1.0, calm.1.0), "the reach held the lock for {} steps, the 200 alone {}", site.1.0, calm.1.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A person's marks go with their events, whatever removes them; a mark asked of
    /// another tree's event changes nothing of it.
    #[test]
    fn marks_go_with_their_events_and_stay_in_their_tree() {
        let (eng, dir) = test_engine();
        site(&eng);
        let seq = event(&eng, "b-2", EventKind::AgentExited, "exited", serde_json::json!({ "code": 1 }));
        let ana = person("ana");
        ask(&eng, &ana, Request::ActivityMark { tree_id: "site".into(), seqs: vec![seq], seen: Some(true), archived: None }).unwrap();
        // (Asked under another tree: nothing of it changed.)
        eng.db.mark_activity("other", "ana", &[seq], Some(false), Some(true)).unwrap();
        let page = list(&eng, &ana, &[], false);
        assert_eq!((page.items.len(), page.items[0].seen, page.unseen), (1, true, 0));
        let marks = |eng: &Arc<ArmadaEngine>| eng.db.with_conn(|c| c.query_row("SELECT COUNT(*) FROM activity_marks", [], |r| r.get::<_, i64>(0)).unwrap());
        assert_eq!(marks(&eng), 1);
        eng.db.with_conn(|c| c.execute("DELETE FROM events WHERE seq = ?1", [seq as i64]).unwrap());
        assert_eq!(marks(&eng), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A row the list counts is always said, so it can be seen and marked: two approvals as
    /// an older build wrote them (no `choices`, which today's type needs) and a job's end
    /// whose payload can't be read at all are each listed once, as their events put them,
    /// offering their agent alone. Where it stands is said where it can be told: the
    /// approval its agent no longer stands on is answered, the one it still stands on is "as
    /// it stood". Marked seen by a person, nothing is left unseen.
    #[test]
    fn what_an_older_build_wrote_is_said_and_can_be_marked_seen() {
        let (eng, dir) = test_engine();
        site(&eng);
        let older = |id: &str| serde_json::json!({ "kind": "waiting_approval", "approval_id": id, "summary": "Run make?", "raw_box": "", "raised_at": 1 });
        let answered = event(&eng, "b-1", EventKind::ApprovalNeeded, "b-1 needs approval: Run make?", older("a-old"));
        let standing = event(&eng, "b-2", EventKind::ApprovalNeeded, "b-2 needs approval: Run make?", older("a-now"));
        let stands = ApprovalBox {
            approval_id: "a-now".into(),
            tool: None,
            command: None,
            summary: "Run make?".into(),
            choices: Vec::new(),
            raw_box: String::new(),
            raised_at: 1,
            reraise_count: 0,
            screen_key: String::new(),
            words_from: String::new(),
            shown_whole: true,
            unread: false,
        };
        state(&eng, "b-2", AgentState::WaitingApproval(stands));
        let unread = event(&eng, "c-1", EventKind::JobFinished, "job `build` failed (exit 2)", serde_json::json!({ "job_id": "j-1", "status": "failed" }));
        eng.db.with_conn(|c| c.execute("UPDATE events SET payload_json = '{\"job_id\": \"j-1\", ' WHERE seq = ?1", [unread as i64]).unwrap());
        let ana = person("ana");
        let page = list(&eng, &ana, &[], false);
        let said: Vec<_> = page.items.iter().map(|i| (i.seq, i.kind, i.line.as_str(), i.state, i.target.clone())).collect();
        let agent = |h: &str| ActivityTarget::Agent { handle: h.into() };
        assert_eq!(
            said,
            vec![
                (unread, ActivityKind::Job, "job `build` failed (exit 2)", ActivityState::AsItStood, agent("c-1")),
                (standing, ActivityKind::WantsYou, "b-2 needs approval: Run make?", ActivityState::AsItStood, agent("b-2")),
                (answered, ActivityKind::WantsYou, "b-1 needs approval: Run make?", ActivityState::Answered, agent("b-1")),
            ]
        );
        assert_eq!((page.total, page.unseen), (3, 3));
        ask(&eng, &ana, Request::ActivityMark { tree_id: "site".into(), seqs: vec![answered, standing, unread], seen: Some(true), archived: None }).unwrap();
        let page = list(&eng, &ana, &[], false);
        assert_eq!((page.total, page.items.len(), page.unseen), (3, 3, 0));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A host's database from before Activity's columns lists its events as a new one does
    /// once this build has read its history, after it answers, a step at a time: a file, a
    /// stop on a failure, a terminal's end (none), a decision a person asked (theirs, seen
    /// by them), a pin's changes counted into their run (and not said to be one's where
    /// another's are among them). Till it is read whole nothing is listed, and how far is
    /// said; a daemon ended half way leaves it to the next start to go on from there, never
    /// from nothing and never taken for read; a change written meanwhile is counted into
    /// its run once it is.
    #[test]
    fn an_older_databases_history_is_read_on_from_where_it_stopped() {
        let (eng, dir) = test_engine();
        site(&eng);
        let mut term = AgentManifest::minimal("site", "shell", CliKind::Command, "/srv/site");
        term.role = Some(olo_armada_proto::TERMINAL_ROLE.into());
        term.parent_handle = Some("lead".into());
        assert!(eng.handle(RpcEnvelope { id: 1, caller: CallerContext::operator(), request: Request::AgentUpsert { manifest: term, start_now: false } }).ok);
        event(&eng, "b-1", EventKind::FileSent, "sent", serde_json::json!({ "item_id": "f-1", "name": "a.txt", "size": 3 }));
        event(&eng, "b-2", EventKind::AgentExited, "exited", serde_json::json!({ "code": 1 }));
        // (As an older daemon wrote a terminal's end: no word of it on the event.)
        event(&eng, "shell", EventKind::AgentExited, "exited", serde_json::json!({ "code": 1 }));
        ask(&eng, &person("ana"), Request::BoardAdd { tree_id: "site".into(), section: BoardSection::DecisionsForOwner, text: "Ship it?".into(), owner: None }).unwrap();
        pin(&eng, "build");
        pin_written(&eng, "build", 3);
        // (Ana's change and b-1's, written as one: by_others_too.)
        let mixed = serde_json::json!({ "name": "build", "title": "build", "count": 2, "first_ms": now_ms(), "by_person": "ana", "by_others_too": true });
        eng.db.append_event("site", None, None, EventKind::PinChanged, "two changes", mixed, None).unwrap();
        let said = |eng: &Arc<ArmadaEngine>, who: &str| list(eng, &person(who), &[], false).items.into_iter().map(|i| (i.line, i.seen, i.count)).collect::<Vec<_>>();
        let listed = vec![
            ("The pin “build” was changed 5 times, last by ana".to_owned(), false, 5),
            ("b-1 pinned “build”".to_owned(), false, 1),
            ("ana asks you to decide: Ship it?".to_owned(), true, 1),
            ("b-2 stopped: it exited with code 1".to_owned(), false, 1),
            ("b-1 sent a.txt (3\u{a0}bytes)".to_owned(), false, 1),
        ];
        // (Written live, the terminal's end that says nothing of a terminal is listed: the
        // reading knows it from the agent's record, and leaves it out.)
        let live: Vec<_> = said(&eng, "ana").into_iter().filter(|l| !l.0.starts_with("shell ")).collect();
        assert_eq!(live, listed);
        eng.db.with_conn(|c| {
            c.execute_batch(
                "DROP INDEX idx_events_listed; DROP INDEX idx_events_act_key;
                 ALTER TABLE events DROP COLUMN act; ALTER TABLE events DROP COLUMN act_key; ALTER TABLE events DROP COLUMN act_n; ALTER TABLE events DROP COLUMN act_from;
                 ALTER TABLE events DROP COLUMN act_by; ALTER TABLE events DROP COLUMN act_by_from;
                 DELETE FROM activity_marks;",
            )
            .unwrap()
        });
        // (Each a start of this build on that database, as the daemon is: its reading begun
        // by the test, a step of 3 events at a time.)
        let start = || ArmadaEngine::open_in(dir.join("state"), dir.join("armadad.sock"), dir.join("home"), "olo-agent-armada".into(), dir.join("run")).unwrap();
        let first = start();
        let (read, of) = first.db.activity_filling().expect("taken for read");
        assert_eq!(read, 0);
        let page = list(&first, &person("ana"), &[], false);
        assert_eq!((page.items.len(), page.reading), (0, Some(ActivityReading { read: 0, of })));
        let mut state = crate::db::FillState::default();
        // (3 events: ended there. Another program writing as the step begins: the step
        // waits for it. Begun DEFERRED, the step read and was then refused its write. Its
        // commit waits on no disk: at SQLite's own `synchronous = FULL`, on a computer writing
        // hard, it held the lock past the step's 5 s, and the step said `Busy`, as it should.)
        let other = rusqlite::Connection::open(dir.join("state/armada.db")).unwrap();
        other.execute_batch("PRAGMA synchronous = OFF; BEGIN IMMEDIATE; INSERT INTO daemon_meta(key, value) VALUES('another_program', 'wrote')").unwrap();
        let commit = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            other.execute_batch("COMMIT").unwrap();
        });
        let stepped = first.db.fill_activity_step(&mut state, 3);
        commit.join().unwrap();
        assert!(stepped.unwrap());
        assert_eq!(first.db.activity_filling(), Some((3, of)));
        // (Ended whole before the next opens on its database, and each after: an open or a
        // close of one file as another closes it stops the whole test program for good.)
        super::super::tests::ended(first);
        let again = start();
        assert_eq!(again.db.activity_filling(), Some((3, of)), "begun again from nothing, or taken for read");
        assert_eq!(list(&again, &person("ana"), &[], false).reading, Some(ActivityReading { read: 3, of }));
        // (b-1's change, written before the pin's others are read: counted into their run
        // once they are.)
        pin_written(&again, "build", 1);
        let mut state = crate::db::FillState::default();
        while again.db.fill_activity_step(&mut state, 3).unwrap() {}
        assert_eq!(again.db.activity_filling(), None);
        let now = said(&again, "ana");
        assert_eq!(now[0], ("The pin “build” was changed 6 times, last by b-1".to_owned(), false, 6));
        assert_eq!(now[1..], listed[1..]);
        let last = start();
        assert_eq!(last.db.activity_filling(), None);
        for eng in [last, again, eng] {
            super::super::tests::ended(eng);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn account_activity_gives_the_project_the_step_without_the_operator_details() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let waiting = event(&eng, "b-1", EventKind::StateChanged, "Waiting for quota.", serde_json::json!({
            "program":"codex", "account_change":"private-id", "transcript":"private-path",
            "account_step":{"step":"waiting_for_quota", "wake":24000, "expected":20000}
        }));
        let changed = eng.emit("site", None, None, EventKind::DaemonNotice, "Account changed.".into(), serde_json::json!({
            "account_operation":"private-operation", "label":"private-label", "program":"claude",
            "account_step":{"step":"changed"}
        }), None).unwrap().seq;
        let page = list(&eng, &person_now("sam"), &[ActivityKind::Agent], false);
        let row = |seq| page.items.iter().find(|i| i.seq == seq).unwrap();
        assert_eq!(row(waiting).target, ActivityTarget::Agent { handle: "b-1".into() });
        assert!(!serde_json::to_string(&page).unwrap().contains("private-"));
        assert_eq!(serde_json::to_value(&row(waiting).wording).unwrap(), serde_json::json!({
            "kind":"account","program":"codex","step":{"step":"waiting_for_quota","wake":24000,"expected":20000}
        }));
        assert_eq!(serde_json::to_value(&row(changed).wording).unwrap(), serde_json::json!({
            "kind":"account","program":"claude","step":{"step":"changed"}
        }));
    }

    /// A person on an app that knows Activity's People (wire level 3), as a bridge from
    /// elsewhere stamps them.
    fn person_now(handle: &str) -> CallerContext {
        CallerContext { wire: Some(olo_armada_proto::WIRE_LEVEL), ..person(handle) }
    }

    /// A person on an app of this computer, by the handle it gives.
    fn local(handle: &str) -> CallerContext {
        let user = UserIdentity { handle: handle.into(), email: String::new(), display_name: handle.into(), auth_level: AuthLevel::LocalPeer { uid: 1000 } };
        CallerContext { user: Some(user), wire: Some(olo_armada_proto::WIRE_LEVEL), ..CallerContext::operator() }
    }

    fn send(eng: &Arc<ArmadaEngine>, caller: &CallerContext, to: &str, text: &str, envelope: MessageEnvelope) {
        let selector = TargetSelector { tree_id: "site".into(), handles: vec![to.into()], ..Default::default() };
        ask(eng, caller, Request::Send { selector, text: text.into(), envelope, pin: false, place: None, about: None, files: Vec::new() }).unwrap();
    }

    /// What a person did is an item of People, theirs whichever agent it was done to, with
    /// how the host knew them: listed for everyone of the tree, seen by the one who did it,
    /// never counted as new nor told as news, and sent to no app that doesn't know People
    /// (it would list each as one it can't say). An agent's own request is the agent's,
    /// whatever person its envelope names. Who answered what was asked is said with it; a
    /// Status Board card says a person changed it.
    #[test]
    fn what_people_do_is_listed_for_everyone_and_counted_for_no_one() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let (sam, ana) = (person_now("sam"), person_now("ana"));
        let asked = AgentState::WaitingQuestion(QuestionBox { question_id: "q-1".into(), prompt: "Which region?".into(), options: Vec::new(), queued: false, raised_at: now_ms(), dialog: None });
        state(&eng, "c-1", asked.clone());
        event(&eng, "c-1", EventKind::QuestionNeeded, "c-1 asks: Which region?", serde_json::to_value(&asked).unwrap());
        let b1 = agent_caller(&eng, "site", "b-1");
        let Ok(ResponseData::Board(board)) = ask(&eng, &b1, Request::BoardAdd { tree_id: "site".into(), section: BoardSection::DecisionsForOwner, text: "Ship on Friday?".into(), owner: None }) else { panic!("no board") };
        let decision = board.iter().find(|e| e.text == "Ship on Friday?").unwrap().id.clone();
        let news_from = list(&eng, &ana, &[], false).newest;

        let claims_sam = MessageEnvelope::Human { user: UserIdentity { handle: "sam".into(), email: String::new(), display_name: "sam".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } }, place: None };
        send(&eng, &sam, "b-1", "Rebase on main first.", claims_sam.clone());
        ask(&eng, &sam, Request::AgentStop { tree_id: "site".into(), handle: "b-2".into(), tree_subtree: false }).unwrap();
        // (The lead's, a harness's: a command shows no box to answer, and is refused it.)
        let assist = Request::AgentSetAssist { tree_id: "site".into(), handle: "lead".into(), auto_approve: Some(true), keep_going: None, full_permissions: None, keep_going_message: None, account_mcp: None };
        ask(&eng, &sam, assist).unwrap();
        ask(&eng, &sam, Request::ReminderAdd { tree_id: "site".into(), handle: "b-1".into(), text: "Run the tests before you commit.".into(), give_now: false, place: None }).unwrap();
        ask(&eng, &sam, Request::AnswerQuestion { tree_id: "site".into(), handle: "c-1".into(), question_id: "q-1".into(), answer: "eu-west".into() }).unwrap();
        ask(&eng, &sam, Request::BoardMove { tree_id: "site".into(), entry_id: decision.clone(), section: BoardSection::Next, owner: None }).unwrap();
        // (b-1's own message, its envelope naming sam: b-1's, never sam's.)
        send(&eng, &b1, "c-1", "Done with billing.", claims_sam);

        let page = list(&eng, &ana, &[], false);
        let people: Vec<(String, Option<String>, Option<KnownBy>, bool)> =
            page.items.iter().filter(|i| i.kind == ActivityKind::People).map(|i| (i.line.clone(), i.person.clone(), i.known_by, i.seen)).collect();
        let sams = |line: &str| (line.to_owned(), Some("sam".to_owned()), Some(KnownBy::OwnKey), false);
        assert_eq!(
            people,
            vec![
                sams("sam put “Ship on Friday?” under Next on the Status Board"),
                sams("sam answered c-1’s question"),
                sams("sam added a reminder for b-1: Run the tests before you commit."),
                sams("sam turned Auto Approve on for lead"),
                sams("sam stopped b-2"),
                sams("sam told b-1: Rebase on main first."),
            ],
        );
        assert!(page.items.iter().all(|i| !i.line.contains("Done with billing")), "an agent's message was listed as a person's: {:?}", page.items);
        let agents_own = eng.db.list_events_since("site", 0, &[EventKind::PeerMessage], 100).unwrap().into_iter().find(|e| e.summary.contains("Done with billing")).unwrap();
        assert!(agents_own.payload.get("by_person").is_none() && matches!(serde_json::from_value(agents_own.payload["envelope"].clone()), Ok(MessageEnvelope::Peer { .. })), "{:?}", agents_own.payload);
        // (Who answered is said with what was asked.)
        let answered = |page: &ActivityPage| {
            page.items.iter().filter(|i| i.kind == ActivityKind::WantsYou).map(|i| (i.line.clone(), i.state, i.answered_by.as_ref().map(|a| (a.name.clone(), a.known_by)))).collect::<Vec<_>>()
        };
        let by_sam = Some(("sam".to_owned(), Some(KnownBy::OwnKey)));
        assert_eq!(
            answered(&page),
            vec![
                ("b-1 asks you to decide: Ship on Friday?".to_owned(), ActivityState::Answered, by_sam.clone()),
                ("c-1 asks: Which region?".to_owned(), ActivityState::Answered, by_sam),
            ],
        );
        // (Not counted, nor news: ana has only what was asked of her, both answered and new.)
        assert_eq!(page.unseen, 2);
        let Ok(ResponseData::Activity(news)) =
            ask(&eng, &ana, Request::ActivityList { tree_id: "site".into(), kinds: Vec::new(), archived: false, before_seq: None, limit: 0, news_after: Some(news_from), sort: None, skip: 0 })
        else {
            panic!("no page")
        };
        assert!(news.news.iter().all(|i| i.kind != ActivityKind::People), "{:?}", news.news);
        // (Sam's own are no news to sam: seen.)
        let theirs = list(&eng, &sam, &[ActivityKind::People], false);
        assert_eq!((theirs.items.len(), theirs.items.iter().all(|i| i.seen)), (6, true));
        // (An app that doesn't know People is sent none, and counts what it is sent.)
        let older = list(&eng, &person("ana"), &[], false);
        assert!(older.items.iter().all(|i| i.kind != ActivityKind::People));
        assert_eq!((older.total, older.unseen), (2, 2));
        // (An agent is told who, never how the host knew them.)
        let to_lead = list(&eng, &CallerContext { wire: Some(olo_armada_proto::WIRE_LEVEL), ..agent_caller(&eng, "site", "lead") }, &[], false);
        assert!(to_lead.items.iter().any(|i| i.kind == ActivityKind::People && i.person.as_deref() == Some("sam")));
        assert!(to_lead.items.iter().all(|i| i.wording.is_none()));
        assert!(to_lead.items.iter().all(|i| i.known_by.is_none() && i.answered_by.as_ref().is_none_or(|a| a.known_by.is_none())), "{:?}", to_lead.items);
        // (Nor in the events it reads, where a person reads it.)
        let watch = Request::Watch { tree_id: "site".into(), since: None, role_cursor: None, kinds: Vec::new(), timeout_secs: 0, limit: 500, ack_seq: None, auto_ack: false, handles: Vec::new(), full: false };
        let read = |caller: &CallerContext| match ask(&eng, caller, watch.clone()) {
            Ok(ResponseData::Events { events, .. }) => events.into_iter().filter(|e| e.payload.get("by_known").is_some()).map(|e| e.summary).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        assert!(!read(&CallerContext::operator()).is_empty(), "no event of a person's, with how the host knew them");
        assert_eq!(read(&agent_caller(&eng, "site", "lead")), Vec::<String>::new(), "an agent was told how the host knew a person");
        // (The board's card: whose, and a person's.)
        let Ok(ResponseData::Board(board)) = ask(&eng, &ana, Request::BoardGet { tree_id: "site".into() }) else { panic!("no board") };
        let card = board.iter().find(|e| e.id == decision).unwrap();
        assert_eq!((card.updated_by.as_str(), card.updated_by_person, card.updated_by_known), ("sam", Some(true), Some(KnownBy::OwnKey)));
        ask(&eng, &b1, Request::BoardMove { tree_id: "site".into(), entry_id: decision.clone(), section: BoardSection::Doing, owner: None }).unwrap();
        let Ok(ResponseData::Board(board)) = ask(&eng, &ana, Request::BoardGet { tree_id: "site".into() }) else { panic!("no board") };
        let card = board.iter().find(|e| e.id == decision).unwrap();
        assert_eq!((card.updated_by.as_str(), card.updated_by_person, card.updated_by_known), ("b-1", Some(false), None));
        // (A person's Dismiss is theirs too, said as what it did, and leads nowhere: the
        // item is gone.)
        ask(&eng, &sam, Request::BoardRemove { tree_id: "site".into(), entry_id: decision }).unwrap();
        let page = list(&eng, &ana, &[ActivityKind::People], false);
        let took = page.items.iter().find(|i| i.line.contains("off the Status Board")).map(|i| (i.line.as_str(), i.person.as_deref(), &i.target));
        assert_eq!(took, Some(("sam took “Ship on Friday?” off the Status Board, from Doing", Some("sam"), &ActivityTarget::Unknown)), "{:?}", page.items);
    }

    /// The row tells what the reminder said then. The current reminder,
    /// a full message and an agent's settings have no place in its wording.
    #[test]
    fn activity_keeps_the_reminder_excerpt_and_model_shown_at_the_time() {
        use ActivityWording as W;
        let (eng, _dir) = test_engine();
        site(&eng);
        let sam = person_now("sam");
        let ana = person_now("ana");
        let add = Request::ReminderAdd { tree_id: "site".into(), handle: "b-1".into(), text: format!("{}keep private", "a".repeat(120)), give_now: false, place: None };
        let Ok(ResponseData::Reminder { item, .. }) = ask(&eng, &sam, add) else { panic!("no reminder") };
        ask(&eng, &sam, Request::ReminderEdit { tree_id: "site".into(), handle: "b-1".into(), item_id: item.id, text: "kim started\nstudio".into() }).unwrap();
        // A host from before wording stored the two model choices but only
        // a reminder id. It may no longer have the reminder itself.
        let old = |line, payload| event(&eng, "b-1", EventKind::PersonActed, line, payload);
        let reminder = old("sam removed a reminder of b-1’s: Tuesday", serde_json::json!({"by_person":"sam", "did":"reminder_remove", "item_id":"old"}));
        let changed = old(
            "sam changed b-1 from Claude Code (claude-sonnet-5-5) to Pi (CLI default)",
            serde_json::json!({
                "by_person": "sam", "did": "changed_harness_or_model", "from": {"cli":"claude","model":"unused"},
                "reported_model": "claude-sonnet-5-5", "to":{"cli":"pi","model":null}, "removed":{"env":["private"]}
            }),
        );
        let page = list(&eng, &ana, &[ActivityKind::People], false);
        let wire = serde_json::to_string(&page).unwrap();
        assert!(!wire.contains("private") && !wire.contains("unused"));
        let page: ActivityPage = serde_json::from_str(&wire).unwrap();
        let find = |seq| page.items.iter().find(|i| i.seq == seq).unwrap();
        assert!(find(reminder).wording.is_none());
        assert_eq!(find(reminder).line, "sam removed a reminder of b-1’s: Tuesday");
        assert_eq!(
            find(changed).wording.as_deref(),
            Some(&W::ChangedHarness { handle: "b-1".into(), from: "Claude Code".into(), from_model: Some("claude-sonnet-5-5".into()), entry: false, to: "Pi".into(), to_model: None })
        );
        let excerpts: Vec<_> = page
            .items
            .iter()
            .filter_map(|i| match i.wording.as_deref()? {
                W::EditedReminder { text, .. } | W::AddedReminder { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(excerpts, ["kim started studio".to_owned(), format!("{}…", "a".repeat(119))]);
    }

    /// The reader in v2026.12.12.3 predates wording altogether. Read a real
    /// page with its two wire types, then send it back as that daemon would.
    #[test]
    fn a_release_without_wording_and_a_current_app_can_read_each_others_pages() {
        fn one() -> u32 {
            1
        }
        #[derive(serde::Serialize, serde::Deserialize)]
        struct OldItem {
            seq: u64,
            seqs: Vec<u64>,
            at_ms: i64,
            since_ms: i64,
            kind: ActivityKind,
            #[serde(default)]
            by: Option<String>,
            #[serde(default)]
            person: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            known_by: Option<KnownBy>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            answered_by: Option<PersonNamed>,
            line: String,
            target: ActivityTarget,
            #[serde(default)]
            state: ActivityState,
            #[serde(default = "one")]
            count: u32,
            #[serde(default)]
            seen: bool,
            #[serde(default)]
            archived: bool,
            #[serde(default)]
            file: Option<Delivery>,
        }
        #[derive(serde::Serialize, serde::Deserialize)]
        struct OldPage {
            items: Vec<OldItem>,
            unseen: u32,
            unseen_here: u32,
            total: u32,
            more: bool,
            #[serde(default)]
            marked: bool,
            #[serde(default)]
            news: Vec<OldItem>,
            #[serde(default)]
            newest: u64,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            reading: Option<ActivityReading>,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            pins_new: Vec<olo_armada_proto::activity::PinNew>,
        }

        let (eng, _dir) = test_engine();
        site(&eng);
        pin(&eng, "draft");
        let mut lead = eng.db.get_agent("site", "lead").unwrap();
        (lead.state, lead.wait_state) = (AgentState::Idle, WaitState::WaitingForLead);
        lead.last_message = Some(format!("{}private tail", "a".repeat(160)));
        eng.db.save_agent(&mut lead).unwrap();
        event(&eng, "lead", EventKind::AgentIdle, "idle", serde_json::to_value(AgentState::Idle).unwrap());
        for writer in ["b-1", "b-2"] {
            event(&eng, writer, EventKind::PinChanged, "changed", serde_json::json!({"name":"draft", "title":"Draft", "count":1}));
        }
        event(
            &eng,
            "b-1",
            EventKind::PinSourceSet,
            "source",
            serde_json::json!({
                "name":"report", "title":"Report", "command":["make", "x".repeat(180), "private tail"], "every_secs":60, "cwd":"/srv/site"
            }),
        );
        // Read real start and refusal notices, and the public part of a
        // made-up signature. No key or service is involved.
        let items = ["check", "test", "report", "format", "review", "private tail"].map(|name| serde_json::json!({"kind":"hook","name":name,"file":"private tail","detail":"private tail"}));
        let mut brings: olo_armada_proto::FolderBrings = serde_json::from_value(serde_json::json!({"hash":"private tail","items":items})).unwrap();
        brings.items.push(serde_json::from_value(serde_json::json!({"kind":"mcp_named","held_off":true,"file":"x","name":"private tail"})).unwrap());
        brings.items.push(serde_json::from_value(serde_json::json!({"kind":"plugin","whose":"account","file":"x","name":"private tail"})).unwrap());
        eng.tell_brings(&lead, &brings, "", &eng.home_dir);
        eng.vault_share_refused("site", "b-2", "v1");
        event(
            &eng,
            "b-1",
            EventKind::DaemonNotice,
            "b-1 signed sam/site v2 with the crx key (v2).",
            serde_json::json!({
                "vault_signature":"sig","actor":"b-1","item_id":"v2","role":"crx","repo":"sam/site","tag":"v2","grant":"private tail","sha256":"private tail"
            }),
        );
        event(&eng, "b-2", EventKind::DaemonNotice, "Armada kept the model at Codex’s rate-limit menu.", serde_json::json!({"codex_rate_limit_menu":"kept_model"}));
        eng.emit(
            "site",
            None,
            None,
            EventKind::DaemonNotice,
            "Updated host to v2: Agent Screens v1 → v2, Skills".into(),
            serde_json::json!({
                "host_update":"updated","target":"v2","pieces":["Agent Screens v1 → v2","Skills"],"screens_updated":true,"screens_from":"v1"
            }),
            None,
        )
        .unwrap();
        let mut page = list(&eng, &person_now("sam"), &[], false);
        let wire = serde_json::to_string(&page).unwrap();
        assert!(!wire.contains("private tail"));
        use ActivityWording as W;
        let words: Vec<_> = page.items.iter().filter_map(|item| item.wording.as_deref()).collect();
        assert!(words.iter().any(|w| matches!(w, W::PinSourceSet { .. })));
        assert!(words.iter().any(|w| matches!(w, W::PinChanged { last, multiple: true, .. } if last == "b-2")));
        assert!(words.iter().any(|w| matches!(w, W::Waiting { excerpt: Some(_) })));
        assert!(words.iter().any(|w| matches!(w, W::ShareRefused { item, caller } if item == "v1" && caller == "b-2")));
        assert!(words.iter().any(|w| matches!(w, W::Signed { repo, .. } if repo == "sam/site")));
        assert!(words.iter().any(|w| matches!(w, W::CodexMenu { outcome } if outcome == "kept_model")));
        assert!(words.iter().any(|w| matches!(w, W::HostUpdated { from: Some(v), screens: true, skills: true, .. } if v == "v1")));
        assert!(words.iter().any(|w| matches!(w, W::Settings { clauses, .. } if clauses.len() == 2 && clauses[0].count == 6 && clauses[0].names.len() == 5)));
        // Readers at 7b825f9c3 know the field and ignore unfamiliar kinds.
        assert_eq!(words.len(), page.items.len());
        #[derive(serde::Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum EarlierWording {
            Started { handle: String },
            #[serde(other)]
            Unknown,
        }
        for item in &page.items {
            let words: EarlierWording = serde_json::from_value(serde_json::to_value(&item.wording).unwrap()).unwrap();
            if let EarlierWording::Started { handle } = words {
                panic!("older reader mistook the event for a start of {handle}");
            }
        }
        let old: OldPage = serde_json::from_str(&wire).unwrap();
        assert!(old.items.iter().any(|i| i.line == "The pin “Draft” was changed 2 times, last by b-2"));
        let read: ActivityPage = serde_json::from_value(serde_json::to_value(old).unwrap()).unwrap();
        for item in &mut page.items {
            item.wording = None;
        }
        assert_eq!(read, page);
    }

    /// What a person does to a project itself is an item of People in it, as what they do to
    /// its agents is: made (from a name, or a manifest), renamed, given another folder, given
    /// another lead; going nowhere when pressed. A change that leaves it as it was is none,
    /// and the daemon's own settle of the old tree of terminals, which names that tree, is no
    /// one's.
    #[test]
    fn what_people_do_to_a_project_is_listed_in_it() {
        let (eng, dir) = test_engine();
        let (sam, ana) = (person_now("sam"), person_now("ana"));
        let folder = |path: &std::path::Path| {
            std::fs::create_dir_all(path).unwrap();
            std::fs::canonicalize(path).unwrap().to_string_lossy().into_owned()
        };
        let (shop, web) = (folder(&dir.join("shop")), folder(&eng.home_dir.join("web")));
        let Ok(ResponseData::Project { tree_id, .. }) = ask(&eng, &sam, Request::ProjectCreate { name: "Shop".into(), root_cwd: shop.clone(), make_folder: false }) else { panic!("not made") };
        let edit = |by: &CallerContext, name: Option<&str>, folder: Option<&str>| {
            ask(&eng, by, Request::ProjectEdit { tree_id: tree_id.clone(), name: name.map(Into::into), root_cwd: folder.map(Into::into), make_folder: false }).unwrap();
        };
        edit(&sam, Some("Storefront"), None);
        edit(&ana, Some("Storefront"), Some(&shop));
        edit(&ana, None, Some(&web));
        for (handle, parent) in [("lead", None), ("b-1", Some("lead"))] {
            let mut m = AgentManifest::minimal(&tree_id, handle, CliKind::Claude, &web);
            m.parent_handle = parent.map(Into::into);
            m.role = parent.is_none().then(|| "lead".into());
            ask(&eng, &CallerContext::operator(), Request::AgentUpsert { manifest: m, start_now: false }).unwrap();
        }
        ask(&eng, &sam, Request::TreeAdopt { tree_id: tree_id.clone(), new_owner_handle: "b-1".into(), from_fork: false }).unwrap();
        let docs = serde_json::from_value(serde_json::json!({ "tree_id": "docs", "name": "Docs", "root_cwd": web })).unwrap();
        ask(&eng, &ana, Request::TreeCreate { manifest: docs }).unwrap();
        // (The tree an app from before made for terminals, holding one, named "Terminals" by
        // the daemon as it starts.)
        eng.db.upsert_tree(&serde_json::from_value(serde_json::json!({ "tree_id": OLD_TERMINALS, "name": OLD_TERMINALS, "root_cwd": "/var/tmp" })).unwrap()).unwrap();
        let mut term = AgentManifest::minimal(OLD_TERMINALS, "term-1", CliKind::Command, "/var/tmp");
        term.role = Some(olo_armada_proto::TERMINAL_ROLE.into());
        eng.db.upsert_agent(&term).unwrap();
        eng.settle_old_terminals(true);
        assert_eq!(eng.db.get_tree(OLD_TERMINALS).unwrap().name, "Terminals");

        let people = |tree: &str| match ask(
            &eng,
            &ana,
            Request::ActivityList { tree_id: tree.into(), kinds: vec![ActivityKind::People], archived: false, before_seq: None, limit: 0, news_after: None, sort: None, skip: 0 },
        ) {
            Ok(ResponseData::Activity(page)) => page.items.into_iter().map(|i| (i.line, i.person, i.known_by, i.target)).collect::<Vec<_>>(),
            other => panic!("no page: {other:?}"),
        };
        let did = |who: &str, line: String, target| (format!("{who} {line}"), Some(who.to_owned()), Some(KnownBy::OwnKey), target);
        assert_eq!(
            people(&tree_id),
            vec![
                did("sam", "made b-1 the project’s lead".into(), ActivityTarget::Agent { handle: "b-1".into() }),
                did("ana", "changed the folder of the project “Storefront” to ~/web".into(), ActivityTarget::Unknown),
                did("sam", "renamed the project “Shop” to “Storefront”".into(), ActivityTarget::Unknown),
                did("sam", format!("made the project “Shop”, in {shop}"), ActivityTarget::Unknown),
            ],
        );
        assert_eq!(people("docs"), vec![did("ana", "made the project “Docs”, in ~/web".into(), ActivityTarget::Unknown)]);
        assert_eq!(people(OLD_TERMINALS), Vec::new(), "the daemon's own settle was said as a person's");
    }

    /// A person's choice of an agent's conversation is theirs, an item of People that leads
    /// to its Conversation, and it answers what asked it of them only when it came after it:
    /// the daemon asks of an agent's conversation again and again, under one key.
    #[test]
    fn a_conversation_chosen_answers_only_what_was_asked_before_it() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let (sam, ana) = (person_now("sam"), person_now("ana"));
        let choose = |who: &CallerContext| ask(&eng, who, Request::SessionUse { tree_id: "site".into(), handle: "b-1".into(), conversation_id: None, conversation_cli: None }).unwrap();
        let asked = |page: &ActivityPage| page.items.iter().filter(|i| i.kind == ActivityKind::WantsYou).map(|i| (i.state, i.answered_by.as_ref().map(|a| a.name.clone()))).collect::<Vec<_>>();
        choose(&sam);
        // (Asked after sam chose, and answered since by no one: not sam's answer.)
        event(&eng, "b-1", EventKind::DaemonNotice, "b-1's conversation may have changed", serde_json::json!({ "conversation_to_choose": true, "at_ms": 1 }));
        assert_eq!(asked(&list(&eng, &ana, &[], false)), [(ActivityState::Answered, None)]);
        choose(&ana);
        let page = list(&eng, &sam, &[], false);
        assert_eq!(asked(&page), [(ActivityState::Answered, Some("ana".to_owned()))]);
        let to = ActivityTarget::Conversation { handle: "b-1".into() };
        let people: Vec<(&str, &ActivityTarget)> = page.items.iter().filter(|i| i.kind == ActivityKind::People).map(|i| (i.line.as_str(), &i.target)).collect();
        assert_eq!(people, [("ana chose a new conversation for b-1", &to), ("sam chose a new conversation for b-1", &to)]);
    }

    /// An app of this computer is the person its handle names: what they do is said to be
    /// theirs, known by this computer (never by a key), and the first time that handle is
    /// used, the account's marks are carried over to it, once; a handle with marks of its
    /// own (the same person through SSH) keeps its own. `oa` with no handle is the account.
    #[test]
    fn an_app_of_this_computer_is_its_handles_person_with_the_accounts_marks_once() {
        let (eng, dir) = test_engine();
        site(&eng);
        let first = event(&eng, "b-2", EventKind::AgentExited, "exited", serde_json::json!({ "code": 1 }));
        let second = event(&eng, "c-1", EventKind::AgentExited, "exited", serde_json::json!({ "code": 1 }));
        let account = CallerContext { wire: Some(olo_armada_proto::WIRE_LEVEL), ..CallerContext::operator() };
        ask(&eng, &account, Request::ActivityMark { tree_id: "site".into(), seqs: vec![first], seen: Some(true), archived: None }).unwrap();
        // (Sam came through SSH by their own key first, and saw the second.)
        ask(&eng, &person_now("sam"), Request::ActivityMark { tree_id: "site".into(), seqs: vec![second], seen: Some(true), archived: None }).unwrap();
        let seen = |caller: &CallerContext| list(&eng, caller, &[ActivityKind::Agent], false).items.into_iter().map(|i| (i.seq, i.seen)).collect::<Vec<_>>();
        assert_eq!(seen(&local("jo")), vec![(second, false), (first, true)], "the account's marks weren't carried over to jo");
        assert_eq!(seen(&local("sam")), vec![(second, true), (first, false)], "sam's own marks were written over");
        // (Once: what jo and the account mark after is each's own.)
        ask(&eng, &local("jo"), Request::ActivityMark { tree_id: "site".into(), seqs: vec![first], seen: Some(false), archived: None }).unwrap();
        ask(&eng, &account, Request::ActivityMark { tree_id: "site".into(), seqs: vec![second], seen: Some(true), archived: None }).unwrap();
        let again = ArmadaEngine::open_in(dir.join("state"), dir.join("armadad.sock"), dir.join("home"), "olo-agent-armada".into(), dir.join("run")).unwrap();
        let seen_again = list(&again, &local("jo"), &[ActivityKind::Agent], false).items.into_iter().map(|i| (i.seq, i.seen)).collect::<Vec<_>>();
        assert_eq!(seen_again, vec![(second, false), (first, false)], "carried over again after a restart");
        // (What jo does is jo's, known by this computer.)
        send(
            &again,
            &local("jo"),
            "b-1",
            "Look at the logs.",
            MessageEnvelope::Human { user: UserIdentity { handle: "jo".into(), email: String::new(), display_name: "jo".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } }, place: None },
        );
        let item = list(&again, &local("jo"), &[ActivityKind::People], false).items.remove(0);
        assert_eq!((item.line.as_str(), item.person.as_deref(), item.known_by, item.seen), ("jo told b-1: Look at the logs.", Some("jo"), Some(KnownBy::ThisComputer), true));
        // (Two engines on one database: each ended whole before the other.)
        super::super::tests::ended(again);
        super::super::tests::ended(eng);
    }

    /// An unled agent's unknown-screen stall Activity item stays `Open` while the stall
    /// stands (including when another message arrives behind it) and turns `AsItStood` once
    /// the agent moves past it: its held `msg_ids` delivered, its live run seeing movement
    /// (prompt back while a draft still holds the message), or its run ending or starting
    /// again with a later lifecycle event.
    #[test]
    fn unknown_screen_stall_activity_item_follows_present() {
        let (eng, _dir) = test_engine();
        project(&eng, "site");
        let solo = AgentManifest::minimal("site", "solo", CliKind::Antigravity, "/srv/site");
        assert!(ask(&eng, &CallerContext::operator(), Request::AgentUpsert { manifest: solo, start_now: false }).is_ok());
        eng.db.update_agent("site", "solo", |a| a.state = AgentState::Idle).unwrap();

        let ana = person("ana");
        let env = MessageEnvelope::Human {
            user: UserIdentity { handle: "ana".into(), email: String::new(), display_name: "ana".into(), auth_level: AuthLevel::LocalPeer { uid: 0 } },
            place: None,
        };
        let stall_states = || -> Vec<(u64, ActivityState)> {
            list(&eng, &ana, &[ActivityKind::Agent], false)
                .items
                .into_iter()
                .filter(|i| i.by.as_deref() == Some("solo") && i.line.contains("unknown screen"))
                .map(|i| (i.seq, i.state))
                .collect()
        };

        // 1. Open while standing, even if another message arrives behind it.
        let m1 = eng.db.add_inbox_entry("site", "solo", "first held", &env, false, olo_armada_proto::InboxKind::Message, None).unwrap();
        let s1 = event(
            &eng,
            "solo",
            EventKind::DaemonNotice,
            "solo: 1 message kept behind an unknown screen after 100 delivery tries",
            serde_json::json!({ "unknown_screen_hold": true, "no_lead": true, "msg_ids": [m1.id] }),
        );
        assert_eq!(stall_states(), vec![(s1, ActivityState::Open)]);
        event(&eng, "solo", EventKind::PeerMessage, "another held message", serde_json::json!({ "text": "second" }));
        assert_eq!(stall_states(), vec![(s1, ActivityState::Open)]);

        // 2. Delivering the held `msg_ids` flips the item to `AsItStood` even without a later event.
        eng.db.take_kept("site", "solo", olo_armada_proto::DeliveryRoad::Typed, |_| true).unwrap();
        assert_eq!(stall_states(), vec![(s1, ActivityState::AsItStood)]);

        // 3. A second stall is `Open` while the older one stays `AsItStood`, and live movement
        //    (e.g. prompt returning behind a draft, message still kept) flips it to `AsItStood`.
        let m2 = eng.db.add_inbox_entry("site", "solo", "second held", &env, false, olo_armada_proto::InboxKind::Message, None).unwrap();
        let s2 = event(
            &eng,
            "solo",
            EventKind::DaemonNotice,
            "solo: 1 message kept behind an unknown screen after 100 delivery tries",
            serde_json::json!({ "unknown_screen_hold": true, "no_lead": true, "msg_ids": [m2.id] }),
        );
        let key = ("site".to_owned(), "solo".to_owned());
        eng.with_run(&key, |m| {
            m.unknown_screen_told = true;
            m.unknown_screen_seq = Some(s2);
        });
        assert_eq!(stall_states(), vec![(s2, ActivityState::Open), (s1, ActivityState::AsItStood)]);
        eng.unknown_screen_moved(&key);
        assert_eq!(stall_states(), vec![(s2, ActivityState::AsItStood), (s1, ActivityState::AsItStood)]);

        // 4. A third stall turns `AsItStood` when the run ends and stays `AsItStood` even if
        //    the agent starts again and reaches `Idle` with `m3` still undelivered.
        let m3 = eng.db.add_inbox_entry("site", "solo", "third held", &env, false, olo_armada_proto::InboxKind::Message, None).unwrap();
        let s3 = event(
            &eng,
            "solo",
            EventKind::DaemonNotice,
            "solo: 1 message kept behind an unknown screen after 100 delivery tries",
            serde_json::json!({ "unknown_screen_hold": true, "no_lead": true, "msg_ids": [m3.id] }),
        );
        assert_eq!(stall_states(), vec![(s3, ActivityState::Open), (s2, ActivityState::AsItStood), (s1, ActivityState::AsItStood)]);
        eng.db.update_agent("site", "solo", |a| a.state = AgentState::Stopped).unwrap();
        event(&eng, "solo", EventKind::AgentExited, "solo exited", serde_json::json!({ "code": 0 }));
        assert_eq!(stall_states(), vec![(s3, ActivityState::AsItStood), (s2, ActivityState::AsItStood), (s1, ActivityState::AsItStood)]);
        event(&eng, "solo", EventKind::AgentStarted, "solo started", serde_json::json!({}));
        eng.db.update_agent("site", "solo", |a| a.state = AgentState::Idle).unwrap();
        assert_eq!(stall_states(), vec![(s3, ActivityState::AsItStood), (s2, ActivityState::AsItStood), (s1, ActivityState::AsItStood)]);

        super::super::tests::ended(eng);
    }

    /// `Request::ActivityDetail` returns full untruncated words and answers across item kinds
    /// (open and person-answered questions/approvals/decisions, non-person Auto Approve
    /// resolutions, >300-char person messages and reminders from inbox, and >300-char agent
    /// events), refuses sibling agents, and clears `answered_known_by` for agents.
    #[test]
    fn activity_detail_returns_full_words_answers_and_enforces_access() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let (sam, ana) = (person_now("sam"), person_now("ana"));
        let b1 = agent_caller(&eng, "site", "b-1");
        let b2 = agent_caller(&eng, "site", "b-2");
        let lead = CallerContext { wire: Some(olo_armada_proto::WIRE_LEVEL), ..agent_caller(&eng, "site", "lead") };
        let detail = |caller: &CallerContext, seq: u64| match ask(&eng, caller, Request::ActivityDetail { tree_id: "site".into(), seq }) {
            Ok(ResponseData::ActivityDetail(d)) => Ok(d),
            Err(e) => Err(e),
            other => panic!("unexpected: {other:?}"),
        };

        // 1. Question: >300-char prompt and options, open then answered by sam with >260-char text.
        let long_prompt = format!("Should we migrate the payment queue before Friday? {}", "Details about rollover window and fallback path. ".repeat(7));
        assert!(long_prompt.len() > 300);
        let long_answer = format!("Yes, run the migration at 02:00 UTC with shadow traffic enabled. {}", "Keep old consumers alive for 48 hours. ".repeat(6));
        assert!(long_answer.len() > 260);
        let q = QuestionBox {
            question_id: "q-detail".into(),
            prompt: long_prompt.clone(),
            options: vec!["Migrate now".into(), "Wait for Monday".into()],
            queued: false,
            raised_at: now_ms(),
            dialog: None,
        };
        state(&eng, "c-1", AgentState::WaitingQuestion(q.clone()));
        let q_seq = event(&eng, "c-1", EventKind::QuestionNeeded, &format!("c-1 asks: {}", &long_prompt[..40]), serde_json::to_value(AgentState::WaitingQuestion(q)).unwrap());

        let open_q = detail(&ana, q_seq).unwrap();
        assert_eq!(open_q.body, long_prompt);
        assert_eq!(open_q.choices, vec!["Migrate now", "Wait for Monday"]);
        assert_eq!((open_q.answer, open_q.answered_by), (None, None));

        ask(&eng, &sam, Request::AnswerQuestion { tree_id: "site".into(), handle: "c-1".into(), question_id: "q-detail".into(), answer: long_answer.clone() }).unwrap();
        let ans_q = detail(&ana, q_seq).unwrap();
        assert_eq!(ans_q.body, long_prompt);
        assert_eq!(ans_q.answer, Some(DetailAnswer::Text { text: long_answer.clone() }));
        assert_eq!(ans_q.answered_by, Some(DetailAnsweredBy::Person { name: "sam".into(), known_by: Some(KnownBy::OwnKey) }));
        assert!(ans_q.answered_at_ms.is_some());

        // Lead agent sees the answer and who answered, never known_by; sibling c-1 is
        // outside b-2's scope and refused.
        let lead_q = detail(&lead, q_seq).unwrap();
        assert_eq!(lead_q.answer, Some(DetailAnswer::Text { text: long_answer.clone() }));
        assert_eq!(lead_q.answered_by, Some(DetailAnsweredBy::Person { name: "sam".into(), known_by: None }));
        assert!(detail(&b2, q_seq).unwrap_err().contains("forbidden"));

        // 2. Approval resolved by Auto Approve (non-person ApprovalResolved via Db::approval_resolution).
        let long_cmd = format!("cargo test --workspace -- {}", "--test-threads=1 ".repeat(22));
        let ab = ApprovalBox {
            approval_id: "ap-auto".into(),
            tool: Some("Bash".into()),
            command: Some(long_cmd.clone()),
            summary: "Run workspace test suite".into(),
            choices: vec![
                olo_armada_proto::ApprovalChoice { index: 1, label: "Yes".into(), changes_mode: false, safe_once: true, is_reject: false },
                olo_armada_proto::ApprovalChoice { index: 2, label: "No".into(), changes_mode: false, safe_once: false, is_reject: true },
            ],
            raw_box: String::new(),
            raised_at: now_ms(),
            reraise_count: 0,
            screen_key: String::new(),
            words_from: String::new(),
            shown_whole: true,
            unread: false,
        };
        let ap_seq = event(&eng, "b-1", EventKind::ApprovalNeeded, "b-1 asks approval", serde_json::to_value(AgentState::WaitingApproval(ab)).unwrap());
        event(&eng, "b-1", EventKind::ApprovalResolved, "approved by Auto Approve", serde_json::json!({ "approval_id": "ap-auto", "choice": 1, "by": "auto_approve", "answer": "yes" }));
        let ap_d = detail(&ana, ap_seq).unwrap();
        assert_eq!(ap_d.tool, Some(DetailTool::Named { name: "Bash".into() }));
        assert_eq!(ap_d.command.as_deref(), Some(long_cmd.as_str()));
        assert_eq!(ap_d.choices, vec!["1. Yes", "2. No"]);
        assert_eq!(ap_d.answer, Some(DetailAnswer::Yes));
        assert_eq!(ap_d.answered_by, Some(DetailAnsweredBy::AutoApprove));

        // 3. Decision: open, then moved by sam to Next (returned as BoardSection::Next).
        let long_dec = format!("Choose rollout region for phase two: {}", "Evaluate latency and compliance across EU and US nodes. ".repeat(6));
        assert!(long_dec.len() > 300);
        let Ok(ResponseData::Board(b)) = ask(&eng, &b1, Request::BoardAdd { tree_id: "site".into(), section: BoardSection::DecisionsForOwner, text: long_dec.clone(), owner: Some("b-1".into()) })
        else {
            panic!("board add failed")
        };
        let dec_id = b[0].id.clone();
        let dec_seq = list(&eng, &ana, &[ActivityKind::WantsYou], false).items.into_iter().find(|i| matches!(&i.target, ActivityTarget::Decision { entry_id } if entry_id == &dec_id)).unwrap().seq;
        assert_eq!(detail(&ana, dec_seq).unwrap().body, long_dec);
        ask(&eng, &sam, Request::BoardMove { tree_id: "site".into(), entry_id: dec_id.clone(), section: BoardSection::Next, owner: None }).unwrap();
        let dec_moved = detail(&ana, dec_seq).unwrap();
        assert_eq!(dec_moved.answer, Some(DetailAnswer::MovedTo { section: BoardSection::Next }));
        assert_eq!(dec_moved.answered_by, Some(DetailAnsweredBy::Person { name: "sam".into(), known_by: Some(KnownBy::OwnKey) }));

        // 4. People: >300-char message (resolved whole from inbox) and >300-char reminder.
        let long_msg = format!("Please inspect the retry backoff before merging: {}", "Verify jitter bounds and deadline propagation across streams. ".repeat(6));
        assert!(long_msg.len() > 300);
        let claims_sam = MessageEnvelope::Human { user: sam.user.clone().unwrap(), place: None };
        send(&eng, &sam, "b-1", &long_msg, claims_sam);
        let long_rem = format!("Check migration checksums after rebase: {}", "Compare both SQLite schemas and WAL checkpoints carefully. ".repeat(6));
        assert!(long_rem.len() > 300);
        ask(&eng, &sam, Request::ReminderAdd { tree_id: "site".into(), handle: "b-1".into(), text: long_rem.clone(), give_now: false, place: None }).unwrap();

        let people = list(&eng, &ana, &[ActivityKind::People], false).items;
        let msg_item = people.iter().find(|i| i.line.starts_with("sam told b-1:")).unwrap();
        assert!(msg_item.line.len() < long_msg.len(), "row line should stay compact");
        let msg_detail = detail(&ana, msg_item.seq).unwrap();
        assert_eq!(msg_detail.body, long_msg, "person message detail must return full untruncated inbox body");
        assert_eq!(msg_detail.notes, vec![DetailNote::ToAgent { handle: "b-1".into() }]);

        let rem_item = people.iter().find(|i| i.line.starts_with("sam added a reminder for b-1:")).unwrap();
        assert!(rem_item.line.len() < long_rem.len(), "reminder row line should stay compact");
        let rem_detail = detail(&ana, rem_item.seq).unwrap();
        assert_eq!(rem_detail.body, long_rem, "reminder detail must return full untruncated inbox body");
        assert_eq!(rem_detail.notes, vec![DetailNote::Agent { handle: "b-1".into() }]);

        // 5. Agent event: AgentIdle with >300-char last_message.
        let long_idle = format!("Finished refactoring the scheduler: {}", "All 42 unit tests and clippy checks passed cleanly. ".repeat(6));
        assert!(long_idle.len() > 300);
        let lead_id = eng.db.get_agent("site", "lead").unwrap().agent_id;
        let idle_seq = eng.emit("site", Some(&lead_id), Some("lead"), EventKind::AgentIdle, "lead finished".into(), serde_json::json!({}), Some(long_idle.clone())).unwrap().seq;
        let idle_detail = detail(&ana, idle_seq).unwrap();
        assert_eq!(idle_detail.body, long_idle);
    }

    /// `Request::ActivityDetail` returns structured typed data (`DetailTool`, `DetailAnswer`,
    /// `DetailAnsweredBy`, `DetailNote`) and never host-formatted English prose across every
    /// item kind so the desktop app words every fact through its 13 language catalogs.
    #[test]
    fn activity_detail_carries_typed_data_without_host_sentences() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let (sam, ana) = (person_now("sam"), person_now("ana"));
        let b1 = agent_caller(&eng, "site", "b-1");
        let detail = |seq: u64| match ask(&eng, &ana, Request::ActivityDetail { tree_id: "site".into(), seq }) {
            Ok(ResponseData::ActivityDetail(d)) => d,
            other => panic!("unexpected: {other:?}"),
        };
        let assert_no_host_prose = |d: &ActivityDetail, label: &str| {
            let wire = serde_json::to_string(d).unwrap();
            for forbidden in [
                "Folder trust",
                "Auto Approve",
                "Allow rule",
                "Its box was taller",
                "Read from the screen",
                "Exit code ",
                "Lost when the host",
                "Provider: ",
                "Folder: ",
                "Runs every ",
                "With 1 file",
                "With 2 files",
                "Attached files:",
                "Sent as harness",
                "Removed from ",
                "Section: ",
                "Owner: ",
                "Agent: ",
                "To b-1",
                "Moved to ",
                "Dismissed",
                "Pressed “",
                "Got It",
                "Resumed conversation",
                "Started a new conversation",
                "Choice ",
            ] {
                assert!(!wire.contains(forbidden), "{label}: host-made English sentence {forbidden:?} leaked into ActivityDetail wire JSON: {wire}");
            }
        };

        // FolderTrust approval, unread + hook_silent, resolved by policy_rule with choice index only.
        let ab = ApprovalBox {
            approval_id: "ap-trust".into(),
            tool: Some(olo_armada_proto::FOLDER_TRUST_TOOL.into()),
            command: None,
            summary: "Trust /srv/shop?".into(),
            choices: Vec::new(),
            raw_box: String::new(),
            raised_at: now_ms(),
            reraise_count: 0,
            screen_key: String::new(),
            words_from: "hook_silent".into(),
            shown_whole: false,
            unread: true,
        };
        let ap_seq = event(&eng, "b-1", EventKind::ApprovalNeeded, "b-1 asks folder trust", serde_json::to_value(AgentState::WaitingApproval(ab)).unwrap());
        event(&eng, "b-1", EventKind::ApprovalResolved, "auto-approved by rule", serde_json::json!({ "approval_id": "ap-trust", "choice": 3, "by": "policy_rule" }));
        let d_ap = detail(ap_seq);
        assert_eq!(d_ap.tool, Some(DetailTool::FolderTrust));
        assert_eq!(d_ap.notes, vec![DetailNote::BoxTaller, DetailNote::ReadFromScreen]);
        assert_eq!(d_ap.answered_by, Some(DetailAnsweredBy::AllowRule));
        assert_eq!(d_ap.answer, Some(DetailAnswer::Choice { index: 3 }));
        assert_no_host_prose(&d_ap, "folder_trust approval");

        // Dismissed decision -> DetailAnswer::Dismissed, People BoardUpdated -> RemovedFromSection.
        let Ok(ResponseData::Board(b)) = ask(&eng, &b1, Request::BoardAdd { tree_id: "site".into(), section: BoardSection::DecisionsForOwner, text: "Drop legacy API?".into(), owner: Some("b-1".into()) }) else {
            panic!("board add failed");
        };
        let dec_id = b[0].id.clone();
        let dec_seq = list(&eng, &ana, &[ActivityKind::WantsYou], false).items.into_iter().find(|i| matches!(&i.target, ActivityTarget::Decision { entry_id } if entry_id == &dec_id)).unwrap().seq;
        ask(&eng, &sam, Request::BoardRemove { tree_id: "site".into(), entry_id: dec_id.clone() }).unwrap();
        let d_dec = detail(dec_seq);
        assert_eq!(d_dec.answer, Some(DetailAnswer::Dismissed));
        assert_no_host_prose(&d_dec, "dismissed decision");

        let board_rm_seq = list(&eng, &ana, &[ActivityKind::People], false).items.into_iter().find(|i| i.line.contains("Drop legacy API?")).unwrap().seq;
        let d_board_rm = detail(board_rm_seq);
        assert_eq!(d_board_rm.notes, vec![DetailNote::RemovedFromSection { section: BoardSection::DecisionsForOwner }, DetailNote::Owner { owner: "b-1".into() }]);
        assert_no_host_prose(&d_board_rm, "people board remove");

        // AgentExited with exit code, AgentExited reconciled_on_startup, QuotaExhausted with provider, PinSourceSet with cwd & every_secs.
        let exit_seq = event(&eng, "b-1", EventKind::AgentExited, "b-1 exited (3)", serde_json::json!({ "code": 3 }));
        let d_exit = detail(exit_seq);
        assert!(d_exit.body.is_empty());
        assert_eq!(d_exit.notes, vec![DetailNote::ExitCode { code: 3 }]);
        assert_no_host_prose(&d_exit, "agent exited");

        let lost_seq = event(&eng, "b-1", EventKind::AgentExited, "b-1 lost on restart", serde_json::json!({ "reconciled_on_startup": true }));
        let d_lost = detail(lost_seq);
        assert!(d_lost.body.is_empty());
        assert_eq!(d_lost.notes, vec![DetailNote::LostOnRestart]);
        assert_no_host_prose(&d_lost, "agent lost on restart");

        let quota_seq = event(&eng, "b-1", EventKind::StateChanged, "b-1 out of quota", serde_json::json!({ "kind": "quota_exhausted", "detail": "Usage limit reached", "provider": "anthropic" }));
        let d_quota = detail(quota_seq);
        assert_eq!(d_quota.body, "Usage limit reached");
        assert_eq!(d_quota.notes, vec![DetailNote::Provider { provider: "anthropic".into() }]);
        assert_no_host_prose(&d_quota, "quota exhausted");

        let src_seq = event(&eng, "b-1", EventKind::PinSourceSet, "b-1 set source on checks", serde_json::json!({ "name": "checks", "command": ["make", "check"], "cwd": "/srv/shop", "every_secs": 60 }));
        let d_src = detail(src_seq);
        assert!(d_src.body.is_empty());
        assert_eq!(d_src.command.as_deref(), Some("make check"));
        assert_eq!(d_src.notes, vec![DetailNote::Folder { path: "/srv/shop".into() }, DetailNote::RunsEvery { secs: 60 }]);
        assert_no_host_prose(&d_src, "pin source set");

        // Conversation prompt resolved by resuming & starting new.
        let conv_seq = event(&eng, "b-1", EventKind::DaemonNotice, "b-1 conversation unsure", serde_json::json!({ "conversation_to_choose": true }));
        let conv_ans = sam.user.as_ref().unwrap().handle.clone();
        event(&eng, "b-1", EventKind::DaemonNotice, "sam chose conversation", serde_json::json!({ "by_person": conv_ans, "conversation_changed": true, "to": "sess-42" }));
        let d_conv = detail(conv_seq);
        assert!(d_conv.body.is_empty());
        assert_eq!(d_conv.answer, Some(DetailAnswer::ResumedConversation { conversation: "sess-42".into() }));
        assert_no_host_prose(&d_conv, "conversation resumed");

        // PinAsked answered with Got It.
        let ask_seq = event(&eng, "b-1", EventKind::PinAsked, "b-1 asks about pin", serde_json::json!({ "name": "release", "ask_id": "ask-1", "why": "Review checks" }));
        event(&eng, "b-1", EventKind::PersonActed, "sam acknowledged pin", serde_json::json!({ "by_person": "sam", "about": "pin-ask:ask-1", "did": "pin_got_it" }));
        let d_ask = detail(ask_seq);
        assert_eq!(d_ask.body, "Review checks");
        assert_eq!(d_ask.answer, Some(DetailAnswer::GotIt));
        assert_no_host_prose(&d_ask, "pin ask got it");
    }

    /// `Request::PinAction` stores no second copy of typed field `values` in the `peer_message`
    /// event payload (keeping only `msg_id`), while `Request::ActivityDetail` reads the owner's
    /// inbox message by `msg_id` and returns structured `DetailPinPress` (title, action, fields)
    /// without a host-made English heading.
    #[test]
    fn pin_action_event_keeps_no_values_copy_and_detail_reads_inbox() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let (sam, ana) = (person_now("sam"), person_now("ana"));
        let lead = agent_caller(&eng, "site", "lead");

        let view = serde_json::json!({
            "type": "column",
            "children": [
                { "type": "field", "id": "token_hint", "label": "Token hint" },
                { "type": "field", "id": "note", "label": "Note" },
                { "type": "button", "label": "Deploy", "action": "deploy" }
            ]
        });
        ask(&eng, &lead, Request::PinSet { tree_id: "site".into(), name: "release".into(), title: Some("Release Checks".into()), view: Some(view), data: None, owner: None, wide: None, pictures: None, look: false, kind: None }).unwrap();

        let secret_note = "Rotate staging key (do not duplicate into event log); braces } ok";
        let values = serde_json::json!({ "token_hint": "eu-west-2", "note": secret_note });
        ask(
            &eng,
            &sam,
            Request::PinAction { tree_id: "site".into(), name: "release".into(), action: "deploy".into(), values, attached: None, grid: None, ticked: None },
        )
        .unwrap();

        let people = list(&eng, &ana, &[ActivityKind::People], false).items;
        let press_item = people.iter().find(|i| i.line.contains("pressed “deploy” on the pin “Release Checks”")).expect("pin press item");
        let ev = eng.db.events_by_seqs("site", &[press_item.seq]).unwrap().into_iter().next().expect("peer_message event");
        assert!(ev.payload.get("values").is_none(), "PinAction must not store a second copy of values in the event payload: {}", ev.payload);
        assert!(!ev.payload.to_string().contains(secret_note), "typed pin field text leaked into event payload: {}", ev.payload);
        assert!(ev.payload.get("msg_id").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty()), "event payload must keep msg_id");

        let Ok(ResponseData::ActivityDetail(d)) = ask(&eng, &ana, Request::ActivityDetail { tree_id: "site".into(), seq: press_item.seq }) else {
            panic!("ActivityDetail failed");
        };
        assert!(d.body.is_empty(), "pin press heading must be built in the app, not sent in detail.body: {:?}", d.body);
        assert_eq!(
            d.pin_press,
            Some(DetailPinPress {
                title: "Release Checks".into(),
                action: "deploy".into(),
                fields: vec![("token_hint".into(), "eu-west-2".into()), ("note".into(), secret_note.into())],
            })
        );
        assert_eq!(d.notes, vec![DetailNote::Agent { handle: "lead".into() }]);
    }

    /// `unknown_screen:HANDLE` returns typed `DetailUnknownScreen` (no host-made English prose,
    /// converting `"(screen is blank)"` to `screen_blank: true`), and narrows `screen_tail`,
    /// `screen_blank`, and `first_words` identically to `unknown_screen_event_as_seen`: full to
    /// people, the tree's lead, and agents strictly above the stalled agent; stripped for the
    /// stalled agent itself; forbidden to siblings.
    #[test]
    fn unknown_screen_detail_is_typed_and_narrowed_like_events() {
        let (eng, _dir) = test_engine();
        site(&eng);
        let solo_m = AgentManifest::minimal("site", "solo", CliKind::Antigravity, "/srv/site");
        assert!(ask(&eng, &CallerContext::operator(), Request::AgentUpsert { manifest: solo_m, start_now: false }).is_ok());

        let ana = person_now("ana");
        let lead = agent_caller(&eng, "site", "lead");
        let b1 = agent_caller(&eng, "site", "b-1");
        let b2 = agent_caller(&eng, "site", "b-2");
        let c1 = agent_caller(&eng, "site", "c-1");
        let solo = agent_caller(&eng, "site", "solo");
        let detail = |caller: &CallerContext, seq: u64| match ask(&eng, caller, Request::ActivityDetail { tree_id: "site".into(), seq }) {
            Ok(ResponseData::ActivityDetail(d)) => Ok(d),
            Err(e) => Err(e),
            other => panic!("unexpected: {other:?}"),
        };

        let s1 = event(
            &eng,
            "solo",
            EventKind::DaemonNotice,
            "solo: 2 messages kept behind an unknown screen after 100 delivery tries (oldest from kim, a person: Please check the staging rollout log). Inspect with `oa read site solo`",
            serde_json::json!({
                "unknown_screen_hold": true,
                "oldest_sender": {"kind":"person","name":"kim"},
                "tries": 100,
                "no_lead": true,
                "messages_kept": 2,
                "first_words": "Please check the staging rollout log",
                "screen_tail": "Workspace sign-in required\nCode: 8421",
            }),
        );
        let s2 = event(
            &eng,
            "solo",
            EventKind::DaemonNotice,
            "solo: 1 message kept behind an unknown screen after 100 delivery tries",
            serde_json::json!({
                "unknown_screen_hold": true,
                "no_lead": true,
                "messages_kept": 1,
                "first_words": "Wake up",
                "screen_tail": "(screen is blank)",
            }),
        );
        let s3 = event(
            &eng,
            "b-2",
            EventKind::DaemonNotice,
            "b-2: 1 message kept behind an unknown screen after 100 delivery tries",
            serde_json::json!({
                "unknown_screen_hold": true,
                "no_lead": true,
                "messages_kept": 1,
                "first_words": "Run bench",
                "screen_tail": "Unexpected modal",
            }),
        );

        let row = |caller: &CallerContext| list(&eng, caller, &[ActivityKind::Agent], false).items.into_iter().find(|i| i.seq == s1).unwrap();
        let watch = Request::Watch {
            tree_id: "site".into(),
            since: Some(s1 - 1),
            role_cursor: None,
            kinds: vec![EventKind::DaemonNotice],
            timeout_secs: 0,
            limit: 20,
            ack_seq: None,
            auto_ack: false,
            handles: vec!["solo".into()],
            full: false,
        };
        let Ok(ResponseData::Events { events, .. }) = ask(&eng, &solo, watch) else { panic!("watch failed") };
        let restricted = events.iter().find(|e| e.seq == s1).unwrap();
        assert!(!serde_json::to_string(restricted).unwrap().contains("kim"));
        assert_eq!(restricted.summary, "solo: 2 messages kept behind an unknown screen");
        let item = row(&ana);
        assert!(matches!(item.wording.as_deref(), Some(ActivityWording::UnknownScreen { sender: Some(_), excerpt: Some(_), .. })));
        assert!(!serde_json::to_string(&item).unwrap().contains("8421"));
        assert!(item.line.contains("kim, a person: Please check the staging rollout log"));
        assert_eq!(row(&lead).line, row(&ana).line);
        assert!(detail(&solo, s1).unwrap().unknown_screen.unwrap().first_words.is_empty());
        assert_eq!(row(&solo).line, restricted.summary, "Activity revealed the sender and message that Watch and the preview hid");

        // 1. Person gets full typed detail with no host-made English prose.
        let d_ana = detail(&ana, s1).unwrap();
        assert!(d_ana.body.is_empty(), "unknown_screen detail must stay typed, not English prose: {:?}", d_ana.body);
        assert_eq!(
            d_ana.unknown_screen,
            Some(DetailUnknownScreen {
                handle: "solo".into(),
                kept: 2,
                screen_tail: "Workspace sign-in required\nCode: 8421".into(),
                screen_blank: false,
                first_words: "Please check the staging rollout log".into(),
            })
        );
        let wire_s1 = serde_json::to_string(&d_ana).unwrap();
        for forbidden in ["kept behind", "delivery tries", "Inspect with", "screen is blank"] {
            assert!(!wire_s1.contains(forbidden), "host prose {forbidden:?} leaked into unknown_screen detail: {wire_s1}");
        }

        // 2. Tree's lead sees full tail and first_words; stalled agent itself sees kept count
        //    alone (tail and first_words stripped, matching unknown_screen_event_as_seen);
        //    sibling c-1 is refused.
        let d_lead = detail(&lead, s1).unwrap();
        assert_eq!(d_lead.unknown_screen, d_ana.unknown_screen);

        let d_solo = detail(&solo, s1).unwrap();
        assert_eq!(
            d_solo.unknown_screen,
            Some(DetailUnknownScreen { handle: "solo".into(), kept: 2, screen_tail: String::new(), screen_blank: false, first_words: String::new() })
        );
        assert!(detail(&c1, s1).unwrap_err().contains("forbidden"));

        // 3. Blank screen placeholder becomes typed `screen_blank: true` for person/lead and is
        //    cleared on narrowing for the stalled agent itself.
        let d_blank_ana = detail(&ana, s2).unwrap();
        assert_eq!(
            d_blank_ana.unknown_screen,
            Some(DetailUnknownScreen { handle: "solo".into(), kept: 1, screen_tail: String::new(), screen_blank: true, first_words: "Wake up".into() })
        );
        assert!(!serde_json::to_string(&d_blank_ana).unwrap().contains("screen is blank"));
        let d_blank_solo = detail(&solo, s2).unwrap();
        assert_eq!(
            d_blank_solo.unknown_screen,
            Some(DetailUnknownScreen { handle: "solo".into(), kept: 1, screen_tail: String::new(), screen_blank: false, first_words: String::new() })
        );

        // 4. Agent strictly above the stalled agent (`b-1` above `b-2`, not tree owner) sees
        //    full tail and first_words; `b-2` itself has them stripped; sibling `c-1` is refused.
        let d_above = detail(&b1, s3).unwrap();
        assert_eq!(d_above.unknown_screen.as_ref().map(|u| u.screen_tail.as_str()), Some("Unexpected modal"));
        assert_eq!(d_above.unknown_screen.as_ref().map(|u| u.first_words.as_str()), Some("Run bench"));
        let d_self = detail(&b2, s3).unwrap();
        assert_eq!(
            d_self.unknown_screen,
            Some(DetailUnknownScreen { handle: "b-2".into(), kept: 1, screen_tail: String::new(), screen_blank: false, first_words: String::new() })
        );
        assert!(detail(&c1, s3).unwrap_err().contains("forbidden"));

        super::super::tests::ended(eng);
    }
}
