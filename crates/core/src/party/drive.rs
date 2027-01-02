//! Keeps a player on the party's timeline, as the other apps' `PartyController` does. No player here:
//! it is told what one shows and says what to do to it.

use super::State;
use super::room::Live;

/// Drift under this is inaudible; above [`SEEK`] a change of speed takes too long.
const IGNORE: f64 = 0.5;
const SEEK: f64 = 3.0;
const CHECK_MS: f64 = 2000.0;
const COOLDOWN_MS: f64 = 10_000.0;
const SLOW: f64 = 0.95;
const FAST: f64 = 1.05;
/// Closer than this to the anchor, a seek would only restart a transcode.
const SLACK: f64 = 0.25;

/// What the player shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Seen {
    /// A file is open and shows.
    pub ready: bool,
    pub position: f64,
    pub paused: bool,
    /// Waiting for data.
    pub stalled: bool,
    /// The position is one asked for, not reached yet.
    pub seeking: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Order {
    Play,
    Pause,
    Seek(f64),
    Speed(f64),
    /// Tells the group: `ready` or `buffering`, at this place.
    Report(&'static str, f64),
}

#[derive(Debug)]
pub struct Driver {
    /// The state applied, and whether the group was told of it.
    serial: u64,
    placed: bool,
    told: bool,
    buffering: bool,
    checked: f64,
    sought: f64,
    speed: f64,
}

impl Default for Driver {
    fn default() -> Self {
        Self { serial: 0, placed: false, told: false, buffering: false, checked: 0.0, sought: 0.0, speed: 1.0 }
    }
}

/// Where the group is: a playing party is still at its anchor before the anchor's time.
pub fn position(live: &Live, now: f64) -> f64 {
    let run = if live.state == State::Playing { (now - live.anchor.server_time_ms).max(0.0) / 1000.0 } else { 0.0 };
    live.anchor.position + run
}

impl Driver {
    /// Another player: nothing of the last one holds.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// When the scheduled start is, while it is still ahead.
    pub fn starts_in(live: &Live, now: f64) -> Option<f64> {
        let start = live.when_ms.unwrap_or(live.anchor.server_time_ms);
        (live.state == State::Playing && now < start).then_some(start - now)
    }

    /// `now` is the server's time.
    pub fn tick(&mut self, live: &Live, now: f64, seen: Seen) -> Vec<Order> {
        let mut orders = Vec::new();
        if live.serial != self.serial {
            (self.serial, self.placed, self.told) = (live.serial, false, false);
        }
        if !seen.ready {
            return orders;
        }
        if live.state != State::Playing || Self::starts_in(live, now).is_some() {
            self.hold(live, seen, &mut orders);
        } else {
            self.run(live, now, seen, &mut orders);
        }
        orders
    }

    fn speed(&mut self, speed: f64, orders: &mut Vec<Order>) {
        if self.speed != speed {
            self.speed = speed;
            orders.push(Order::Speed(speed));
        }
    }

    /// Idle, waiting, paused and a start ahead all hold the player at the anchor.
    fn hold(&mut self, live: &Live, seen: Seen, orders: &mut Vec<Order>) {
        self.speed(1.0, orders);
        if !seen.paused {
            orders.push(Order::Pause);
        }
        if !self.placed {
            self.placed = true;
            if (seen.position - live.anchor.position).abs() > SLACK {
                orders.push(Order::Seek(live.anchor.position));
                return;
            }
        }
        // `waiting`, and the start ahead of a member who came late to the room.
        if matches!(live.state, State::Waiting | State::Playing) && !seen.seeking && !self.told {
            self.told = true;
            orders.push(Order::Report("ready", live.anchor.position));
        }
    }

    fn run(&mut self, live: &Live, now: f64, seen: Seen, orders: &mut Vec<Order>) {
        let target = position(live, now);
        if !self.placed {
            self.placed = true;
            // Late, or joining mid-play: on the extrapolated place, then play. A start reached on the spot plays as it is.
            if (seen.position - target).abs() > SLACK && (seen.paused || (seen.position - target).abs() > SEEK) {
                (self.sought, self.checked) = (now, now);
                orders.push(Order::Seek(target));
                orders.push(Order::Play);
                return;
            }
        }
        if seen.paused {
            orders.push(Order::Play);
        }
        if seen.stalled != self.buffering {
            self.buffering = seen.stalled;
            orders.push(Order::Report(if seen.stalled { "buffering" } else { "ready" }, seen.position));
        }
        if seen.seeking || seen.stalled || seen.paused {
            return;
        }
        if !self.told {
            self.told = true;
            orders.push(Order::Report("ready", seen.position));
        }
        if now - self.checked < CHECK_MS {
            return;
        }
        self.checked = now;
        let drift = seen.position - target;
        if drift.abs() < IGNORE {
            self.speed(1.0, orders);
        } else if drift.abs() < SEEK {
            self.speed(if drift > 0.0 { SLOW } else { FAST }, orders);
        } else if now - self.sought >= COOLDOWN_MS {
            self.sought = now;
            orders.push(Order::Seek(target));
        }
    }
}

/// What the viewer asked of the transport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wish {
    Play,
    Pause,
    Toggle,
    Seek(f64),
}

/// The intent that wish warrants; `None` when the party is already there.
pub fn intent(state: State, wish: Wish) -> Option<(&'static str, Option<f64>)> {
    let held = matches!(state, State::Paused | State::Idle);
    match wish {
        Wish::Play => held.then_some(("play", None)),
        Wish::Pause => (!held).then_some(("pause", None)),
        Wish::Toggle => Some((if held { "play" } else { "pause" }, None)),
        Wish::Seek(to) => Some(("seek", Some(to.max(0.0)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::party::Anchor;

    fn live(serial: u64, state: State, position: f64, at: f64) -> Live {
        Live { state, anchor: Anchor { position, server_time_ms: at }, serial, ..Live::default() }
    }

    fn seen(position: f64, paused: bool) -> Seen {
        Seen { ready: true, position, paused, ..Seen::default() }
    }

    #[test]
    fn waiting_seeks_to_the_anchor_then_says_ready_once() {
        let (mut driver, live) = (Driver::default(), live(1, State::Waiting, 60.0, 0.0));
        assert!(driver.tick(&live, 0.0, Seen::default()).is_empty(), "nothing open yet");
        assert_eq!(driver.tick(&live, 0.0, seen(0.0, false)), [Order::Pause, Order::Seek(60.0)]);
        assert!(driver.tick(&live, 0.0, Seen { seeking: true, ..seen(60.0, true) }).is_empty());
        assert_eq!(driver.tick(&live, 0.0, seen(60.0, true)), [Order::Report("ready", 60.0)]);
        assert!(driver.tick(&live, 0.0, seen(60.0, true)).is_empty());
    }

    #[test]
    fn a_start_ahead_holds_then_plays_at_its_time() {
        let (mut driver, mut party) = (Driver::default(), live(2, State::Playing, 10.0, 5000.0));
        party.when_ms = Some(5000.0);
        assert_eq!(Driver::starts_in(&party, 4000.0), Some(1000.0));
        assert_eq!(driver.tick(&party, 4000.0, seen(10.0, true)), [Order::Report("ready", 10.0)]);
        assert_eq!(driver.tick(&party, 5000.0, seen(10.0, true)), [Order::Play]);
        assert_eq!(Driver::starts_in(&party, 5000.0), None);
    }

    #[test]
    fn a_late_joiner_lands_on_the_group_and_plays() {
        let (mut driver, live) = (Driver::default(), live(1, State::Playing, 100.0, 0.0));
        assert_eq!(driver.tick(&live, 30_000.0, seen(0.0, true)), [Order::Seek(130.0), Order::Play]);
    }

    #[test]
    fn drift_is_left_alone_nudged_or_sought() {
        let (mut driver, live) = (Driver::default(), live(1, State::Playing, 0.0, 0.0));
        let at = |driver: &mut Driver, now: f64, drift: f64| driver.tick(&live, now, seen(now / 1000.0 + drift, false));
        assert_eq!(at(&mut driver, 20_000.0, 0.1), [Order::Report("ready", 20.1)]);
        assert!(at(&mut driver, 22_000.0, 0.4).is_empty());
        assert_eq!(at(&mut driver, 24_000.0, 1.0), [Order::Speed(SLOW)]);
        assert!(at(&mut driver, 25_000.0, -9.0).is_empty(), "between two checks");
        assert_eq!(at(&mut driver, 26_000.0, -1.0), [Order::Speed(FAST)]);
        assert_eq!(at(&mut driver, 28_000.0, 0.0), [Order::Speed(1.0)]);
        assert_eq!(at(&mut driver, 30_000.0, 5.0), [Order::Seek(30.0)]);
        assert!(at(&mut driver, 32_000.0, 5.0).is_empty(), "not again at once");
    }

    #[test]
    fn a_stall_is_said_once_and_so_is_its_end() {
        let (mut driver, live) = (Driver::default(), live(1, State::Playing, 0.0, 0.0));
        driver.tick(&live, 1000.0, seen(1.0, false));
        let stalled = Seen { stalled: true, ..seen(2.0, false) };
        assert_eq!(driver.tick(&live, 2000.0, stalled), [Order::Report("buffering", 2.0)]);
        assert!(driver.tick(&live, 2100.0, stalled).is_empty());
        assert_eq!(driver.tick(&live, 2200.0, seen(2.2, false)), [Order::Report("ready", 2.2)]);
    }

    #[test]
    fn a_wish_the_party_already_has_is_not_sent() {
        assert_eq!(intent(State::Paused, Wish::Toggle), Some(("play", None)));
        assert_eq!(intent(State::Waiting, Wish::Toggle), Some(("pause", None)));
        assert_eq!(intent(State::Playing, Wish::Play), None);
        assert_eq!(intent(State::Idle, Wish::Pause), None);
        assert_eq!(intent(State::Playing, Wish::Seek(-3.0)), Some(("seek", Some(0.0))));
    }
}
