use super::*;
use crate::backend::renderer::utils::{DamageBag, DamageSet, OpaqueRegions};
use std::cell::{Cell, RefCell};

struct Surface {
    id: Id,
    bounds: Rectangle<i32, Physical>,
    updates: RefCell<DamageBag<i32, Physical>>,
    incoming: Cell<Option<Rectangle<i32, Physical>>>,
    opaque: bool,
    effect: bool,
}

impl Element for Surface {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.updates.borrow().current_commit()
    }

    fn geometry(&self, _: Scale<f64>) -> Rectangle<i32, Physical> {
        self.bounds
    }

    fn src(&self) -> Rectangle<f64, BufferCoords> {
        Rectangle::from_size((self.bounds.size.w as f64, self.bounds.size.h as f64).into())
    }

    fn damage_since(&self, _: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        let mut updates = self.updates.borrow_mut();
        let damage = updates
            .damage_since(commit)
            .unwrap_or_else(|| DamageSet::from_slice(&[Rectangle::from_size(self.bounds.size)]));
        if let Some(next) = self.incoming.take() {
            updates.add([next]);
        }
        damage
    }

    fn is_framebuffer_effect(&self) -> bool {
        self.effect
    }

    fn opaque_regions(&self, _: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        if self.opaque {
            OpaqueRegions::from_slice(&[Rectangle::from_size(self.bounds.size)])
        } else {
            OpaqueRegions::default()
        }
    }
}

fn surface(x: i32, y: i32, w: i32, h: i32) -> Surface {
    Surface {
        id: Id::new(),
        bounds: Rectangle::new((x, y).into(), (w, h).into()),
        updates: RefCell::new(DamageBag::new(2)),
        incoming: Cell::new(None),
        opaque: true,
        effect: false,
    }
}

#[test]
fn covered_updates_need_no_frame_until_the_cover_moves() {
    let mut scene = [surface(20, 20, 40, 30), surface(10, 10, 80, 80)];
    let mut tracker = OutputDamageTracker::new((100, 100), 1.0, Transform::Normal);
    tracker.damage_output(0, &scene).unwrap();
    let blink = Rectangle::new((10, 10).into(), (2, 12).into());
    // Keep blinking longer than the surface retains its damage history.
    for _ in 0..8 {
        scene[1].updates.get_mut().add([blink]);
        assert!(tracker.damage_output(1, &scene).unwrap().0.is_none());
    }
    scene[0].bounds.loc.x += 30;
    let revealed = Rectangle::new((20, 20).into(), blink.size);
    for age in [1, 2, 3] {
        let damage = tracker.damage_output(age, &scene).unwrap().0.unwrap();
        assert!(damage.iter().any(|r| r.contains_rect(revealed)));
    }
    assert!(tracker.damage_output(1, &scene).unwrap().0.is_none());
}

#[test]
fn visible_damage_survives_beside_a_covered_update() {
    let mut scene = [surface(20, 20, 40, 30), surface(10, 10, 80, 80)];
    let mut tracker = OutputDamageTracker::new((100, 100), 1.0, Transform::Normal);
    tracker.damage_output(0, &scene).unwrap();
    let hidden = Rectangle::new((10, 10).into(), (8, 8).into());
    let edge = Rectangle::new((49, 10).into(), (4, 8).into());
    scene[1].updates.get_mut().add([hidden, edge]);
    let damage = tracker.damage_output(1, &scene).unwrap().0.unwrap();
    assert!(damage.iter().any(|r| r.contains((62, 20))));
    assert!(!damage.iter().any(|r| r.contains((20, 20))));

    // An older buffer still needs the visible change on a hidden-only update.
    scene[1].updates.get_mut().add([hidden]);
    let repair = tracker.damage_output(2, &scene).unwrap().0.unwrap();
    assert!(repair.iter().any(|r| r.contains((62, 20))));

    // A translucent cover and a backdrop capture both need the changed pixels.
    for (opaque, effect) in [(false, false), (true, true)] {
        scene[0].opaque = opaque;
        scene[0].effect = effect;
        tracker.damage_output(0, &scene).unwrap();
        scene[1].updates.get_mut().add([hidden]);
        let damage = tracker.damage_output(1, &scene).unwrap().0.unwrap();
        assert!(damage.iter().any(|r| r.contains((20, 20))));
    }
}

#[test]
fn a_visible_commit_arriving_during_a_covered_update_is_not_lost() {
    let mut scene = [surface(20, 20, 40, 30), surface(10, 10, 80, 80)];
    let mut tracker = OutputDamageTracker::new((100, 100), 1.0, Transform::Normal);
    tracker.damage_output(0, &scene).unwrap();
    scene[1]
        .updates
        .get_mut()
        .add([Rectangle::new((10, 10).into(), (8, 8).into())]);
    scene[1]
        .incoming
        .set(Some(Rectangle::new((60, 10).into(), (8, 8).into())));
    assert!(tracker.damage_output(1, &scene).unwrap().0.is_none());
    let next = tracker.damage_output(1, &scene).unwrap().0.unwrap();
    assert!(next.iter().any(|r| r.contains((70, 20))));
}
