//! Says when a disk lacks current: the one place that decides.

use std::time::{Duration, Instant};

use fliks_system::health::Current;

use super::*;
use crate::Message;

/// A voltage drop this close to a disk appearing comes from that disk.
const NEAR: Duration = Duration::from_secs(10);
/// A drop, the controller lost to it and its disks coming back are one event.
const ONE_EVENT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Say {
    Power,
    Dead,
}

#[derive(Default)]
pub struct Watch {
    /// The first look. What it found, or what happened before it, is old.
    started: Option<Instant>,
    disks: Vec<String>,
    at: Option<String>,
    plugged: Option<Instant>,
    dropped: Option<Instant>,
    /// The last drop already looked at.
    seen: Option<Instant>,
    said_power: Option<Instant>,
    /// Kept while the screen is off or covered.
    pending: Option<Say>,
}

impl Watch {
    fn look(&mut self, found: Current, now: Instant) -> Option<Say> {
        let plugged = found.disks.iter().any(|d| !self.disks.contains(d));
        let reset = found.reset.filter(|r| self.at.as_ref() != Some(&r.at));
        self.disks = found.disks;
        let drop = found.dropped.filter(|&d| self.seen != Some(d) && self.started.is_some_and(|start| d >= start));
        self.seen = found.dropped;
        if let Some(reset) = &reset {
            self.at = Some(reset.at.clone());
        }
        if self.started.is_none() {
            self.started = Some(now);
            return None;
        }
        if plugged {
            self.plugged = Some(now);
        }
        if drop.is_some() {
            self.dropped = drop;
        }
        let at_plug = self.plugged.zip(self.dropped).is_some_and(|(p, d)| p.max(d) - p.min(d) <= NEAR);
        if at_plug {
            (self.plugged, self.dropped) = (None, None);
        }
        if at_plug || reset.as_ref().is_some_and(|r| r.power) {
            let told = self.said_power.is_some_and(|at| now.saturating_duration_since(at) < ONE_EVENT);
            self.said_power = Some(now);
            return (!told).then_some(Say::Power);
        }
        reset.is_some_and(|r| r.dead).then_some(Say::Dead)
    }
}

impl App {
    pub(super) fn watch_current(&mut self, now: Instant) {
        let found = self.cx.sys.current();
        if let Some(say) = self.current.look(found, now) {
            self.current.pending = Some(say);
        }
        if !self.covered()
            && let Some(say) = self.current.pending.take()
        {
            self.show_toast(match say {
                Say::Power => Message::WeakPower,
                Say::Dead => Message::DisksGone,
            });
            self.update();
        }
    }
}

#[cfg(test)]
mod tests {
    use fliks_system::health::Reset;

    use super::*;

    fn found(weak: bool, disks: &[&str], reset: Option<(bool, bool, &str)>) -> Current {
        Current {
            dropped: weak.then(Instant::now),
            disks: disks.iter().map(|d| d.to_string()).collect(),
            reset: reset.map(|(dead, power, at)| Reset { dead, power, at: at.into() }),
        }
    }

    /// Each look, a second apart.
    fn said(looks: impl IntoIterator<Item = Current>) -> Vec<(usize, Say)> {
        let (mut watch, start) = (Watch::default(), Instant::now());
        let mut last = None;
        let looks = looks.into_iter().enumerate();
        looks
            .filter_map(|(i, mut c)| {
                let now = start + Duration::from_secs(i as u64);
                // As the real one: the last drop stays there.
                last = c.dropped.map(|_| now).or(last);
                c.dropped = last;
                Some((i, watch.look(c, now)?))
            })
            .collect()
    }

    #[test]
    fn what_was_there_at_start_is_old() {
        let old = || found(true, &["sda"], Some((true, true, "5")));
        assert_eq!(said([old(), old()]), []);
    }

    #[test]
    fn a_drop_read_late_in_the_log_is_old() {
        let (mut watch, start) = (Watch::default(), Instant::now() + Duration::from_secs(60));
        assert_eq!(watch.look(found(false, &[], None), start), None);
        let current = Current { dropped: start.checked_sub(Duration::from_secs(2)), ..found(false, &["sda"], None) };
        assert_eq!(watch.look(current, start + Duration::from_secs(1)), None);
    }

    #[test]
    fn a_drop_at_a_plug_is_said_once() {
        let quiet = || found(false, &[], None);
        let drop = || found(true, &[], None);
        let disk = || found(false, &["sda"], None);
        assert_eq!(said([quiet(), drop(), quiet(), disk(), disk()]), [(3, Say::Power)]);
        assert_eq!(said([quiet(), disk(), drop(), drop(), disk()]), [(2, Say::Power)]);
        // A drop with no disk plugged, or long after, is someone else's.
        assert_eq!(said([quiet(), drop(), quiet()]), []);
        let late = [quiet(), disk()].into_iter().chain((0..11).map(|_| disk())).chain([found(true, &["sda"], None)]);
        assert_eq!(said(late), []);
    }

    #[test]
    fn a_new_time_is_a_new_event() {
        let reset = |dead, power, at| found(false, &[], Some((dead, power, at)));
        let none = found(false, &[], None);
        assert_eq!(said([none, reset(true, false, "5"), reset(true, false, "5")]), [(1, Say::Dead)]);
        assert_eq!(said([reset(true, false, "5"), reset(false, false, "9"), reset(true, false, "12")]), [(2, Say::Dead)]);
        assert_eq!(said([found(false, &[], None), reset(false, true, "5")]), [(1, Say::Power)]);
    }

    #[test]
    fn a_lost_controller_after_its_drop_is_one_event() {
        let quiet = found(false, &[], None);
        let plug = found(true, &["sda"], None);
        let lost = found(false, &[], Some((false, true, "9")));
        let back = found(true, &["sda"], Some((false, true, "9")));
        assert_eq!(said([quiet, plug, lost, back]), [(1, Say::Power)]);
    }
}
