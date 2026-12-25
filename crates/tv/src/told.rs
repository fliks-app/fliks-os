//! What this box tells its server about itself, read from the system.

use fliks_core::boxes::BoxState;
use fliks_system::bluetooth::{self as bt, Kind};
use fliks_system::health;
use fliks_system::hosting::Disk;
use fliks_system::updates::{Outcome, State, Update, Why};

use crate::system::System;

fn update(update: &Update) -> (Option<&'static str>, Option<&'static str>) {
    if let Some(Outcome::Returned(why)) = update.tried.as_ref().map(|t| t.outcome) {
        let why = why.map(|why| match why {
            Why::App => "app",
            Why::Storage => "storage",
            Why::Network => "network",
            Why::Source => "source",
            Why::Server => "server",
        });
        return (Some("returned"), why);
    }
    match update.state {
        State::Available | State::Downloading(_) | State::Ready | State::Installing => (Some("available"), None),
        State::Current => (Some("ok"), None),
        _ => (None, None),
    }
}

/// Under a twentieth free on one of them; `None` without a disk to read.
fn full(disks: &[Disk]) -> Option<bool> {
    let mut mounted = disks.iter().filter(|d| d.mounted && d.size > 0).peekable();
    mounted.peek()?;
    Some(mounted.any(|d| d.free < d.size / 20))
}

fn battery(devices: &[bt::Device]) -> Option<u8> {
    let remotes = devices.iter().filter(|d| matches!(d.kind, Kind::Remote | Kind::Keyboard) && d.connected);
    remotes.filter_map(|d| d.battery).min().map(|b| b.min(100))
}

/// Waits on the bus.
pub fn state(sys: &dyn System) -> BoxState {
    let (update, update_reason) = update(&sys.updates().read());
    BoxState {
        update,
        update_reason,
        power: Some(sys.current().dropped.is_some()),
        card: Some(health::card().name()),
        // Asking for the disks starts the storage service, which a box that hosts nothing does not run.
        disk_full: sys.holds_server().then(|| full(&sys.disks())).flatten(),
        remote_battery: sys.bluetooth().ok().and_then(|s| battery(&s.devices)),
    }
}

#[cfg(test)]
mod tests {
    use fliks_system::updates::Tried;

    use super::*;
    use crate::system::Fake;

    #[test]
    fn a_box_that_hosts_nothing_is_not_asked_for_its_disks() {
        // The fake has a mounted disk, and no server.
        assert_eq!(state(&Fake::new("", std::time::Duration::ZERO)).disk_full, None);
    }

    #[test]
    fn an_update_gone_back_from_wins_over_one_on_offer() {
        let tried = Some(Tried { version: "1.3.0".into(), outcome: Outcome::Returned(Some(Why::Network)) });
        let back = Update { state: State::Available, tried, ..Update::default() };
        assert_eq!(update(&back), (Some("returned"), Some("network")));
        assert_eq!(update(&Update { state: State::Ready, ..Update::default() }), (Some("available"), None));
        assert_eq!(update(&Update::default()), (None, None));
    }

    #[test]
    fn a_disk_nearly_full_is_told() {
        let disk = |free| Disk { mounted: true, size: 1000, free, ..Disk::default() };
        assert_eq!(full(&[]), None);
        assert_eq!(full(&[disk(500), disk(10)]), Some(true));
        assert_eq!(full(&[disk(50)]), Some(false));
    }
}
