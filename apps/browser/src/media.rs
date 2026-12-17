//! Decoder admission belongs to the application. Each renderer gets its
//! own MediaServer, and a private window has a separate Hub. Neither knows
//! about the pictures that the others still hold.

use crate::{Profile, memory::MIB, next_id, watchdog::Watch};
use olo_browser_engine::Action;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::Weak,
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Stream {
    engine: u64,
    server: u64,
    sink: u64,
}

#[derive(Debug)]
pub enum Event {
    Demand { server: u64, sink: u64, priority: u8, large: bool },
    Retired { server: u64, sink: u64, token: u64 },
    Closed { server: u64 },
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Grant {
    stream: Stream,
    token: u64,
    allow: bool,
}

struct Reservation {
    token: u64,
    retiring: bool,
    preview: bool,
    large: bool,
}

const ORDINARY: u64 = 64 * MIB;
const HIGH_RESOLUTION: u64 = 256 * MIB;

fn credit(large: bool) -> u64 {
    if large { HIGH_RESOLUTION } else { ORDINARY }
}

type Order = (Reverse<u8>, u64, Stream, bool);

#[derive(Default)]
pub struct Scheduler {
    owners: BTreeMap<u64, Weak<Profile>>,
    order: BTreeSet<Order>,
    requests: BTreeMap<Stream, Order>,
    reserved: BTreeMap<Stream, Reservation>,
}

impl Scheduler {
    pub fn update(&mut self, watch: &Watch, owner: Weak<Profile>, engine: u64, event: Event) {
        #[cfg(any(debug_assertions, feature = "development"))]
        let trace = std::env::var_os("OLO_BROWSER_MEDIA_TRACE").is_some() && owner.upgrade().is_some_and(|p| !p.private);
        #[cfg(any(debug_assertions, feature = "development"))]
        if trace {
            eprintln!("Video {event:?}");
        }
        let disconnected = matches!(event, Event::Disconnected);
        if !disconnected {
            self.owners.entry(engine).or_insert(owner);
        }
        let previous = self.large_owner();
        let commands = watch.admit_video(|available| {
            let commands = self.schedule(engine, event, available);
            (commands, self.reserved.values().map(|r| credit(r.large)).sum())
        });
        let current = self.large_owner();
        if previous != current {
            let profile = |key: u64| self.owners.get(&key).and_then(Weak::upgrade);
            if let Some(profile) = previous.and_then(profile) {
                profile.high_resolution(false);
            }
            if let Some(profile) = current.and_then(profile) {
                profile.high_resolution(true);
            }
        }
        if disconnected {
            self.owners.remove(&engine);
        }
        for grant in commands {
            #[cfg(any(debug_assertions, feature = "development"))]
            if trace {
                eprintln!("Video {grant:?}");
            }
            let Stream { engine, server, sink } = grant.stream;
            if let Some(owner) = self.owners.get(&engine).and_then(Weak::upgrade) {
                owner.reply(engine, Action::VideoGrant { server, sink, token: grant.token, allow: grant.allow });
            }
        }
    }

    fn large_owner(&self) -> Option<u64> {
        self.reserved.iter().find(|(_, r)| r.large).map(|(stream, _)| stream.engine)
    }

    fn remove(&mut self, engine: u64, server: Option<u64>) {
        let keep = |stream: &Stream| stream.engine != engine || server.is_some_and(|id| stream.server != id);
        self.order.retain(|(_, _, stream, _)| keep(stream));
        self.requests.retain(|k, _| keep(k));
        self.reserved.retain(|k, _| keep(k));
    }

    fn schedule(&mut self, engine: u64, event: Event, available: u64) -> Vec<Grant> {
        match event {
            Event::Closed { server } => self.remove(engine, Some(server)),
            Event::Disconnected => self.remove(engine, None),
            Event::Demand { server, sink, priority, large } => {
                let stream = Stream { engine, server, sink };
                if let Some(old) = self.requests.remove(&stream) {
                    self.order.remove(&old);
                }
                if (1..=4).contains(&priority) && (!large || priority >= 3) && self.requests.len() < 4096 {
                    // A call comes first, then explicit playback, audible
                    // media and finally one muted preview in the viewport.
                    let sequence = next_id();
                    let key = (Reverse(priority), if priority == 1 { sequence } else { !sequence }, stream, large);
                    self.order.insert(key);
                    self.requests.insert(stream, key);
                }
            }
            Event::Retired { server, sink, token } => {
                let stream = Stream { engine, server, sink };
                if self.reserved.get(&stream).is_some_and(|r| token == r.token) {
                    self.reserved.remove(&stream);
                } else {
                    return Vec::new();
                }
            }
        }
        let mut wanted = Vec::with_capacity(2);
        let mut remaining = available;
        for &(Reverse(priority), _, stream, large) in &self.order {
            let preview = priority == 1;
            if preview && wanted.iter().any(|&(_, other, _)| other) {
                break;
            }
            if large && !wanted.is_empty() {
                continue;
            }
            // Existing decoders already contribute to the usage sample.
            // Recheck headroom only for new allocations and mode changes.
            if !self.reserved.get(&stream).is_some_and(|r| r.large == large && !r.retiring) {
                if remaining < credit(large) {
                    continue;
                }
                remaining -= credit(large);
            }
            wanted.push((stream, preview, large));
            if large || wanted.len() == 2 {
                break;
            }
        }
        let mut commands = Vec::new();
        for (&stream, reservation) in &mut self.reserved {
            if reservation.retiring {
                continue;
            }
            if let Some((_, preview, _)) = wanted.iter().find(|(key, _, large)| *key == stream && *large == reservation.large) {
                reservation.preview = *preview;
            } else {
                commands.push(Grant { stream, token: reservation.token, allow: false });
                reservation.retiring = true;
            }
        }
        // A revoke orders a stop. Only the matching retirement or the exit
        // of the owning process returns the credit.
        for (stream, preview, large) in wanted {
            if self.reserved.len() >= 2 || (large && !self.reserved.is_empty()) || self.large_owner().is_some() {
                break;
            }
            if self.reserved.contains_key(&stream) || (preview && self.reserved.values().any(|r| r.preview)) {
                continue;
            }
            let token = next_id();
            self.reserved.insert(stream, Reservation { token, retiring: false, preview, large });
            commands.push(Grant { stream, token, allow: true });
        }
        commands
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Scheduler {
        fn decide(&mut self, engine: u64, event: Event) -> Vec<Grant> {
            self.schedule(engine, event, u64::MAX)
        }
    }

    #[test]
    fn high_resolution_needs_a_choice_headroom_and_every_retiring_surface() {
        let mut schedule = Scheduler::default();
        let hd = |priority| Event::Demand { server: 2, sink: 1, priority, large: true };
        let normal = |sink, priority| Event::Demand { server: 1, sink, priority, large: false };
        assert!(schedule.decide(2, hd(1)).is_empty());
        assert!(schedule.schedule(2, hd(3), HIGH_RESOLUTION - 1).is_empty());
        let [one] = schedule.schedule(1, normal(7, 1), 2 * ORDINARY)[..] else { panic!() };
        let [two] = schedule.schedule(1, normal(8, 3), 2 * ORDINARY)[..] else { panic!() };
        let revoke = schedule.decide(2, hd(3));
        assert_eq!(revoke, [Grant { allow: false, ..one }, Grant { allow: false, ..two }]);
        let retire = |grant: Grant| Event::Retired { server: grant.stream.server, sink: grant.stream.sink, token: grant.token };
        assert!(schedule.decide(1, retire(two)).is_empty());
        let [chosen] = schedule.decide(1, retire(one))[..] else { panic!() };
        assert_eq!(chosen.stream.server, 2);
        assert!(chosen.allow);
        assert_eq!(schedule.decide(1, normal(9, 4)), [Grant { allow: false, ..chosen }]);
        let resumed = schedule.decide(2, retire(chosen));
        assert_eq!(resumed.len(), 2);
        assert_eq!(resumed[0].stream.sink, 9);
        assert!(resumed.iter().all(|g| g.allow && g.stream.engine == 1));
    }

    #[test]
    fn calls_preempt_previews_across_hubs_only_after_the_picture_returns() {
        let mut schedule = Scheduler::default();
        let demand = |server, priority| Event::Demand { server, sink: 7, priority, large: false };
        let [first] = schedule.decide(1, demand(9, 1))[..] else { panic!() };
        assert!(schedule.decide(2, demand(9, 1)).is_empty());
        let [choice] = schedule.decide(2, demand(10, 3))[..] else { panic!() };
        assert!(choice.allow);
        assert_eq!(schedule.decide(1, demand(11, 4)), [Grant { allow: false, ..first }]);
        assert!(schedule.decide(2, Event::Retired { server: 9, sink: 7, token: first.token }).is_empty());
        assert!(schedule.decide(1, Event::Retired { server: 9, sink: 7, token: choice.token }).is_empty());
        let [call] = schedule.decide(1, Event::Retired { server: 9, sink: 7, token: first.token })[..] else { panic!() };
        assert_eq!(call.stream.server, 11);
        assert!(call.allow);
        let [restarted] = schedule.decide(1, Event::Closed { server: 11 })[..] else { panic!() };
        assert_eq!(restarted.stream, first.stream);
        assert_ne!(restarted.token, first.token);
        assert!(schedule.decide(1, Event::Retired { server: 9, sink: 7, token: first.token }).is_empty());
        let [private] = schedule.decide(1, Event::Disconnected)[..] else { panic!() };
        assert_eq!(private.stream.engine, 2);
        assert_eq!(private.stream.server, 9);
    }
}
