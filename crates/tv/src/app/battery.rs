//! Says when the remote's battery runs low, once a day at most.

use std::time::{Duration, Instant};

use fliks_system::bluetooth as bt;

use super::{App, with};
use crate::Message;

const EVERY: Duration = Duration::from_secs(600);
pub(super) const QUIET: Duration = Duration::from_secs(86_400);
const LOW: u8 = 15;

#[derive(Default)]
pub struct Battery {
    looked: Option<Instant>,
    told: Option<Instant>,
}

fn low(devices: &[bt::Device]) -> bool {
    devices.iter().any(|d| matches!(d.kind, bt::Kind::Remote | bt::Kind::Keyboard) && d.connected && d.battery.is_some_and(|b| b <= LOW))
}

impl App {
    pub(super) fn watch_battery(&mut self, now: Instant) {
        let battery = &mut self.battery;
        if battery.looked.is_some_and(|at| now.saturating_duration_since(at) < EVERY)
            || battery.told.is_some_and(|at| now.saturating_duration_since(at) < QUIET)
        {
            return;
        }
        battery.looked = Some(now);
        let sys = self.cx.sys.clone();
        std::thread::spawn(move || {
            if sys.bluetooth().is_ok_and(|state| low(&state.devices)) {
                let _ = slint::invoke_from_event_loop(move || {
                    with(|a| {
                        a.battery.told = Some(now);
                        a.show_toast(Message::BatteryLow);
                    })
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_connected_remote_counts() {
        let device = |kind, connected, battery| bt::Device {
            address: String::new(),
            name: String::new(),
            kind,
            paired: true,
            connected,
            battery,
            ready: connected,
            seen: false,
            near: false,
        };
        assert!(low(&[device(bt::Kind::Remote, true, Some(8))]));
        assert!(low(&[device(bt::Kind::Keyboard, true, Some(8))]), "a remote that says it is a keyboard");
        assert!(!low(&[device(bt::Kind::Remote, false, Some(8))]));
        assert!(!low(&[device(bt::Kind::Remote, true, Some(60)), device(bt::Kind::Headphones, true, Some(5))]));
        assert!(!low(&[device(bt::Kind::Remote, true, None)]));
    }
}
