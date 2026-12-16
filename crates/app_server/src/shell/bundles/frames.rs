//! Match groups by surviving windows. An app group number can refer to
//! different frames on different workspaces, or to a new group after
//! every window in the old one has closed.

mod display;
mod drag;
mod menu;
pub(crate) mod preview;
pub(crate) use menu::Offer;
mod seat;
pub(crate) use seat::Slot;
pub(crate) mod reload;

use super::*;
use groups::GroupKey;

#[derive(Clone, PartialEq, Eq)]
struct Place {
    key: GroupKey,
    display: String,
    workspace: u32,
    // Hide Group keeps the stack separate from new windows opened in
    // its absence, even if the new windows would normally group with it.
    hidden: Option<u64>,
}

struct Stack {
    place: Place,
    frame: Frame,
}

struct Record {
    place: Place,
    bundle: Bundle,
    view: seat::View,
}

#[derive(Default)]
pub struct Bundles {
    pub session: Session,
    records: Vec<Record>,
    returns: reload::Returns,
    dirty: bool,
    painter: Option<display::Painter>,
    menu: Option<menu::Pending>,
    bundle_drag: Option<drag::BundleDrag>,
    pending: Vec<std::rc::Weak<display::Face>>,
    look: display::Look,
    pub(crate) keys: BTreeSet<u32>,
}

impl std::fmt::Debug for Bundles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bundles").field("groups", &self.records.len()).finish_non_exhaustive()
    }
}

impl Bundles {
    /// Whether a tab is pressed or dragged (a hot corner waits).
    pub(crate) fn tab_held(&self) -> bool {
        self.bundle_drag.is_some()
    }

    fn record(&self, window: u64) -> Option<&Record> {
        self.records.iter().find(|r| r.bundle.places.contains_key(&window))
    }

    pub(crate) fn active(&self) -> bool {
        !self.records.is_empty()
    }

    pub fn of(&self, window: u64) -> Option<&Bundle> {
        Some(&self.record(window)?.bundle)
    }

    fn record_mut(&mut self, window: u64) -> Option<&mut Record> {
        self.records.iter_mut().find(|r| r.bundle.places.contains_key(&window))
    }

    pub fn changed(&mut self) {
        self.discard_previous_panels();
        self.dirty = !self.records.is_empty() || !self.returns.waiting.is_empty();
    }

    /// A command names the exact exposed tabs the menu offered.
    fn add(&mut self, stack: Stack, expected: &[u64]) -> Result<(), Block> {
        let Stack { place, frame } = stack;
        if let Some(record) = self.record_mut(frame.front) {
            if record.place != place || !frame.same_group(&record.bundle) {
                return Err(Block::Changed);
            }
            return record.bundle.bundle_more(&frame, expected);
        }
        if frame.tabs.iter().any(|t| self.of(t.id).is_some()) {
            return Err(Block::Changed);
        }
        let bundle = frame.bundle(&mut self.session, expected)?;
        for t in frame.tabs {
            self.returns.waiting.remove(&t.id);
        }
        self.records.push(Record { bundle, place, view: Default::default() });
        Ok(())
    }

    /// An explicit request for one window, including a dialog that
    /// needs its parent. A preview never makes this request.
    pub fn reveal(&mut self, window: u64) {
        self.returns.waiting.remove(&window);
        if let Some(record) = self.record_mut(window) {
            record.bundle.activate(window);
            record.view.clear();
        }
    }

    fn hide(&mut self, stack: &Stack) -> Result<(), Block> {
        stack.frame.can_open()?;
        let record = self.record_mut(stack.frame.front).ok_or(Block::Changed)?;
        if record.place != stack.place || !stack.frame.same_group(&record.bundle) || record.bundle.count() == 0 {
            return Err(Block::Changed);
        }
        // Even the exposed tabs would go away.
        if let Some(why) = stack.frame.tabs.iter().find_map(|t| t.keep_out) {
            return Err(why);
        }
        record.place.hidden = Some(record.bundle.id);
        Ok(())
    }

    /// Clear the mark before unparking the other windows. Restoring an
    /// individual window can bring its stack back only once.
    pub(crate) fn unhide(&mut self, window: u64) -> Option<Vec<u64>> {
        let record = self.record_mut(window)?;
        record.place.hidden.take()?;
        Some(record.bundle.places.keys().copied().collect())
    }

    fn reconcile(&mut self, stacks: Vec<Stack>) {
        self.dirty = false;
        self.restore_groups(&stacks);
        let mut owners: Vec<Vec<Record>> = (0..stacks.len()).map(|_| Vec::new()).collect();
        for old in self.records.drain(..) {
            if let Some(index) = old.destination(&stacks) {
                owners[index].push(old);
            }
        }
        for (Stack { place, frame }, mut sources) in stacks.into_iter().zip(owners) {
            if sources.is_empty() {
                continue;
            }
            // A merge retains the destination's name and undo. If both
            // moved, use the stack containing the front window.
            let dest = sources.iter().position(|r| r.place == place).or_else(|| sources.iter().position(|r| r.bundle.places.contains_key(&frame.front))).unwrap_or(0);
            let Record { mut bundle, view, .. } = sources.swap_remove(dest);
            for source in sources {
                bundle.inside.extend(source.bundle.inside);
                bundle.app_only |= source.bundle.app_only;
            }
            bundle.sync(&frame, &mut self.session);
            // The arriving front can itself be a member of a bundle
            // that joined this frame. It stays put away.
            if matches!(bundle.target, Target::Window(id) if bundle.contains(id)) {
                bundle.target = Target::Bundle;
            }
            self.records.push(Record { place, bundle, view });
        }
    }
}

impl Record {
    fn destination(&self, stacks: &[Stack]) -> Option<usize> {
        let mut moved = None;
        let mut split = false;
        for (i, stack) in stacks.iter().enumerate() {
            // One window moving to another stack always arrives exposed.
            // A frame needs at least two survivors to carry its name.
            if stack.frame.tabs.iter().filter(|t| self.bundle.places.contains_key(&t.id)).nth(1).is_none() {
                continue;
            }
            if self.place == stack.place {
                return Some(i);
            }
            split |= moved.replace(i).is_some();
        }
        // Two pieces moved and neither kept the original place. Leave
        // both exposed rather than guessing which inherited the frame.
        if split { None } else { moved }
    }
}

impl Frame {
    fn same_group(&self, bundle: &Bundle) -> bool {
        self.tabs.len() == bundle.places.len() && self.tabs.iter().all(|t| bundle.places.contains_key(&t.id))
    }
}

impl<B: Backend + 'static> AnvilState<B> {
    fn bundle_place(&self, w: &WindowElement) -> Option<Place> {
        let display = self.group_display(w);
        let output = self.space.outputs().find(|o| o.name() == display)?;
        Some(Place { key: self.group_key(w)?, display, workspace: self.showing(output), hidden: None })
    }

    fn live_stack(&self, w: &WindowElement) -> Result<Stack, Block> {
        let place = self.bundle_place(w).ok_or(Block::Changed)?;
        let frame = self.bundle_frame(w).ok_or(Block::Changed)?;
        Ok(Stack { place, frame })
    }

    pub fn bundle_tabs(&mut self, w: &WindowElement, expected: &[u64]) -> Result<(), Block> {
        let stack = self.live_stack(w)?;
        let front = self.window_by_id(stack.frame.front).ok_or(Block::Changed)?;
        self.bundles.add(stack, expected)?;
        self.select_bundle(&front);
        Ok(())
    }

    pub fn hide_bundle_group(&mut self, w: &WindowElement) -> Result<(), Block> {
        let stack = self.live_stack(w)?;
        self.bundles.hide(&stack)?;
        let mates = self.groups.mates(w);
        self.minimize_stack(&mates);
        Ok(())
    }

    /// A preview can pass through a workspace or temporarily separate a
    /// tab from its group. Reconcile when the choice or drop is final.
    pub(crate) fn sync_bundles(&mut self, infos: &[olo_protocol::WindowInfo], changed: bool) {
        if self.bundles.records.is_empty() && self.bundles.returns.claimed.is_empty() {
            return;
        }
        if changed && !self.bundles.dirty {
            // WindowInfo is already sorted by ID. A new title, a glow
            // or a resize on its own does not change membership.
            let before = &self.last_window_infos;
            self.bundles.dirty = before.len() != infos.len()
                || before.iter().zip(infos).any(|(a, b)| {
                    a.id != b.id
                        || a.app_id != b.app_id
                        || a.workspace != b.workspace
                        || a.output != b.output
                        || a.group != b.group
                        || a.groupable != b.groupable
                        || a.scratch != b.scratch
                        || a.all_workspaces != b.all_workspaces
                        || a.fullscreen != b.fullscreen
                        || a.minimized != b.minimized
                });
        }
        if self.twitch.is_some() || self.tab_drag.is_some() {
            return;
        }
        if !self.bundles.dirty {
            self.refresh_panels(changed);
            return;
        }
        if !self.bundles.returns.claimed.is_empty() {
            self.bundles.check_returned(&self.all_windows());
        }
        let mut stacks = Vec::new();
        for mates in self.groups.stacks() {
            if !mates.iter().any(|w| self.bundles.knows(w.id())) {
                continue;
            }
            let front = mates.last().unwrap();
            let Some(place) = self.bundle_place(front) else { continue };
            stacks.push(self.known_stack(place, mates));
        }

        // sync_groups sees only the workspaces on screen. The parked
        // windows still have a display, a workspace and a grouping rule.
        let mut away: Vec<(Place, Vec<WindowElement>)> = Vec::new();
        for w in self.parked.0.borrow().iter().filter(|w| w.alive() && self.groupable(w)) {
            let hidden = self.bundles.hidden_group(w.id());
            if w.meta().minimized.get() && hidden.is_none() {
                continue;
            }
            let Some(output) = self.display_of(w) else { continue };
            let workspace = self.workspace_of(w);
            let Some(key) = self.group_key_in(w, || self.mode_of(&output, workspace) == olo_protocol::WindowingMode::Focus) else { continue };
            let place = Place { key, display: output.name(), workspace, hidden };
            if let Some((_, group)) = away.iter_mut().find(|(p, _)| *p == place) {
                group.push(w.clone());
            } else {
                away.push((place, vec![w.clone()]));
            }
        }
        for (place, mates) in away {
            if mates.len() > 1 && mates.iter().any(|w| self.bundles.knows(w.id())) {
                stacks.push(self.known_stack(place, &mates));
            }
        }
        self.bundles.reconcile(stacks);
        self.reveal_dialog_owners();
        self.refresh_bundle_focus();
    }

    fn known_stack(&self, place: Place, mates: &[WindowElement]) -> Stack {
        let front = mates.last().unwrap().id();
        let tabs = groups::in_tab_order(mates).iter().map(|w| self.bundle_tab(w, place.hidden.is_some())).collect();
        Stack { place, frame: Frame { tabs, front, hold: None } }
    }

    fn reveal_dialog_owners(&mut self) {
        for w in self.space.elements() {
            if self.bundles.of(w.id()).is_some_and(|b| b.contains(w.id())) && self.space.elements().any(|child| blocks(child, w)) {
                self.bundles.reveal(w.id());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(display: &str, workspace: u32, ids: &[u64]) -> Stack {
        let app = "olo.terminal".to_owned();
        let tabs = ids.iter().map(|&id| Tab::new(id, app.clone(), true, false)).collect();
        let place = Place { key: GroupKey::App(app), display: display.to_owned(), workspace, hidden: None };
        Stack { place, frame: Frame { tabs, front: *ids.last().unwrap(), hold: None } }
    }

    fn members(bundles: &Bundles, stack: &Stack) -> Vec<u64> {
        bundles.of(stack.frame.front).map_or_else(Vec::new, |b| b.members(&stack.frame).collect())
    }

    #[test]
    fn moving_one_window_between_workspaces_never_moves_its_bundle() {
        let mut bundles = Bundles::default();
        bundles.add(stack("A", 0, &[1, 2, 3]), &[1, 2, 3]).unwrap();
        bundles.add(stack("A", 1, &[4, 5]), &[4, 5]).unwrap();
        let amber = bundles.of(1).unwrap().id();
        let blue = bundles.of(4).unwrap().id();
        assert_ne!(amber, blue);

        // Move 3 into the other Terminal stack, then open 6 in the first.
        bundles.reconcile(vec![stack("A", 1, &[4, 5, 3]), stack("A", 0, &[1, 2, 6])]);
        assert_eq!(bundles.of(3).unwrap().id(), blue);
        assert_eq!(bundles.of(6).unwrap().id(), amber);
        assert_eq!(bundles.of(3).unwrap().target(), Target::Window(3));
        assert_eq!(members(&bundles, &stack("A", 0, &[1, 2, 6])), [1, 2]);
        assert_eq!(members(&bundles, &stack("A", 1, &[4, 5, 3])), [4, 5]);

        // Close the last exposed tab and take 1 out of its group.
        bundles.reconcile(vec![stack("A", 1, &[4, 5]), stack("A", 0, &[2, 6])]);
        assert!(bundles.of(1).is_none());
        assert!(bundles.of(3).is_none());
        assert_eq!(bundles.of(5).unwrap().target(), Target::Bundle);
        assert_eq!(members(&bundles, &stack("A", 0, &[2, 6])), [2]);
        // Once only one survives it cannot take the old bundle to a
        // pair of new windows, even at the old address.
        bundles.reconcile(vec![stack("A", 1, &[4, 7, 8])]);
        for id in [2, 4, 5, 6, 7, 8] {
            assert!(bundles.of(id).is_none());
        }
    }

    #[test]
    fn unplugging_a_display_carries_the_stack_and_a_merge_keeps_the_destination_name() {
        let mut bundles = Bundles::default();
        bundles.add(stack("A", 0, &[1, 2, 3]), &[1, 2, 3]).unwrap();
        bundles.add(stack("B", 0, &[4, 5, 6]), &[4, 5, 6]).unwrap();
        let destination = bundles.of(1).unwrap().id();
        let source = bundles.of(4).unwrap().id();
        bundles.record_mut(1).unwrap().bundle.rename("Amber");
        let other = &mut bundles.record_mut(4).unwrap().bundle;
        other.rename("Blue");
        other.use_app_names_only(true);
        bundles.reveal(2);
        bundles.reveal(5);
        // The second screen goes away with its stack on another workspace.
        bundles.reconcile(vec![stack("A", 1, &[4, 5, 6]), stack("A", 0, &[1, 2, 3])]);
        assert_eq!(bundles.of(6).unwrap().id(), source);
        assert_eq!(members(&bundles, &stack("A", 1, &[4, 5, 6])), [4, 6]);
        // Move that workspace onto the first one and interleave the tabs.
        let merged = || stack("A", 0, &[4, 1, 5, 2, 3, 6]);
        bundles.reconcile(vec![merged()]);
        let b = bundles.of(6).unwrap();
        assert_eq!(b.id(), destination);
        assert_eq!(b.name(|_| "Terminal".into(), &[]), "Amber");
        assert_eq!(members(&bundles, &merged()), [4, 1, 3, 6]);
        assert_eq!(b.target(), Target::Bundle);
        assert_eq!(b.rows(&merged().frame, &bundles.session, str::to_owned, |_| panic!("a masked title was read")).len(), 4);
        // Undo still refers to the destination's last command.
        bundles.record_mut(1).unwrap().bundle.undo();
        assert_eq!(members(&bundles, &merged()), [4, 6]);
    }

    #[test]
    fn a_split_keeps_the_original_frame_or_exposes_both_if_neither_is_identifiable() {
        let mut bundles = Bundles::default();
        bundles.add(stack("A", 0, &[1, 2, 3, 4]), &[1, 2, 3, 4]).unwrap();
        let original = bundles.of(1).unwrap().id();
        bundles.reconcile(vec![stack("B", 0, &[3, 4]), stack("A", 0, &[1, 2])]);
        assert!(bundles.of(3).is_none());
        assert_eq!(bundles.of(1).unwrap().id(), original);
        bundles.add(stack("B", 0, &[3, 4]), &[3, 4]).unwrap();
        assert_ne!(bundles.of(4).unwrap().id(), original);
        bundles.reconcile(vec![stack("A", 0, &[1, 2, 3, 4])]);
        bundles.reconcile(vec![stack("B", 1, &[1, 2]), stack("C", 1, &[3, 4])]);
        assert!(bundles.of(1).is_none());
        assert!(bundles.of(3).is_none());
    }

    #[test]
    fn a_hidden_group_returns_together_and_a_direct_request_exposes_only_its_window() {
        let mut bundles = Bundles::default();
        let group = || stack("A", 0, &[1, 2, 3, 4]);
        bundles.add(group(), &[1, 2, 3, 4]).unwrap();
        bundles.reveal(1);
        let mut blocked = group();
        blocked.frame.hold = Some(Block::Prompt);
        assert_eq!(bundles.hide(&blocked), Err(Block::Prompt));
        blocked.frame.hold = None;
        blocked.frame.tabs[0].keep_out = Some(Block::Shared);
        assert_eq!(bundles.hide(&blocked), Err(Block::Shared));
        assert!(bundles.unhide(1).is_none());
        bundles.hide(&group()).unwrap();
        let mut hidden = group();
        hidden.place.hidden = Some(bundles.of(1).unwrap().id());
        bundles.reconcile(vec![stack("A", 0, &[5, 6]), hidden]);
        assert!(bundles.of(5).is_none());
        assert_eq!(bundles.unhide(3).unwrap(), [1, 2, 3, 4]);
        assert!(bundles.unhide(2).is_none());
        bundles.reveal(3);
        bundles.reconcile(vec![group()]);
        assert_eq!(bundles.of(1).unwrap().target(), Target::Window(3));
        assert_eq!(members(&bundles, &group()), [2, 4]);
        let mut shared = group();
        shared.frame.tabs[1].keep_out = Some(Block::Shared);
        bundles.reconcile(vec![shared]);
        bundles.reconcile(vec![group()]);
        assert_eq!(members(&bundles, &group()), [4]);
    }
}
