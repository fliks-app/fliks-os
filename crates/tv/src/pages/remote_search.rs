//! Searching for a remote and pairing it, for the pages that wait for one.

use std::sync::Arc;

use fliks_system::bluetooth::{self as bt, Device, Kind, Step};

use super::add::{pair, stop_search};
use super::{Cx, Page};
use crate::system::System;
use crate::{Note, notes};

/// Polls left before another try after a failure.
const PAUSE: u32 = 5;

pub trait Searches: Page {
    fn remote(&mut self) -> &mut RemoteSearch;
    /// A remote has just become ready.
    fn paired(&mut self, cx: &mut Cx);
}

#[derive(Default)]
pub struct RemoteSearch {
    pub target: Option<Device>,
    pub note: Note,
    pub code: String,
    /// No control works over Bluetooth: one is being looked for.
    pub wanted: bool,
    /// Nobody asked for this search: see `pick` and `forgets`.
    pub unattended: bool,
    /// The page names what it pairs and is about remotes: a new keyboard may be one.
    pub keyboards: bool,
    /// A keyboard held close asks to be paired: it may be the remote.
    pub keyboard_near: bool,
    /// Times a remote on the air refused its pairing.
    refused: u32,
    attempt: u32,
    pause: u32,
    failures: usize,
    polling: bool,
    sys: Option<Arc<dyn System>>,
}

/// New remotes first, then the paired ones; each failure passes to the next. Unattended, a box that
/// knows a remote only takes that one back, and another box only takes a new one close to it.
/// Some remotes say they are keyboards: one held close is taken after them, on the remote page only.
fn pick(devices: &[Device], failures: usize, unattended: bool, keyboards: bool) -> Option<Device> {
    let known = known(devices);
    let allowed = |d: &Device| !unattended || if known { d.paired && d.seen } else { d.near };
    let new = keyboards && !unattended;
    let remote = |d: &Device| d.kind == Kind::Remote || d.kind == Kind::Keyboard && d.paired || new && new_keyboard(d);
    let mut remotes: Vec<_> = devices.iter().filter(|d| remote(d) && !d.ready && allowed(d)).collect();
    remotes.sort_by_key(|d| (d.kind != Kind::Remote, d.paired));
    remotes.get(failures.checked_rem(remotes.len())?).map(|&d| d.clone())
}

fn new_keyboard(d: &Device) -> bool {
    d.kind == Kind::Keyboard && !d.paired && !d.ready && d.near
}

/// Whether the box has a remote, also one that says it is a keyboard.
pub fn known(devices: &[Device]) -> bool {
    devices.iter().any(|d| d.paired && matches!(d.kind, Kind::Remote | Kind::Keyboard))
}

impl RemoteSearch {
    /// Ends the search; a pairing under way goes on by itself.
    pub fn stop(&mut self) {
        if let Some(sys) = self.sys.take() {
            stop_search(sys);
            self.attempt += 1;
            (self.target, self.wanted) = (None, false);
        }
    }

    /// To be called every second or so while the page waits.
    pub fn poll<P: Searches>(&mut self, cx: &mut Cx) {
        if self.pause > 0 || self.target.is_some() || self.polling {
            self.pause = self.pause.saturating_sub(1);
            return;
        }
        self.polling = true;
        self.sys = Some(cx.sys.clone());
        let sys = cx.sys.clone();
        cx.run(
            move || {
                let state = sys.bluetooth()?;
                let wanted = !state.devices.iter().any(|d| d.ready && d.kind.is_control());
                // The search ends by itself: it goes on as long as the page waits.
                if wanted && !state.discovering {
                    sys.search(true)?;
                }
                Ok((state, wanted))
            },
            |page: &mut P, cx, answer: Result<(bt::State, bool), bt::Error>| {
                let search = page.remote();
                search.polling = false;
                // Stopped while this poll was running.
                if search.sys.is_none() {
                    return stop_search(cx.sys.clone());
                }
                let (state, wanted) = match answer {
                    Ok(answer) => answer,
                    Err(e) => return search.note = notes::bluetooth(&e),
                };
                search.wanted = wanted;
                search.keyboard_near = wanted && !search.unattended && state.devices.iter().any(new_keyboard);
                search.note = if wanted { Note::Searching } else { Note::None };
                let found = pick(&state.devices, search.failures, search.unattended, search.keyboards);
                if let Some(remote) = found.filter(|_| wanted) {
                    search.attempt += 1;
                    search.note = Note::Pairing;
                    let address = remote.address.clone();
                    search.target = Some(remote);
                    pair(cx, address, search.attempt, step::<P>, done::<P>);
                }
            },
        );
    }
}

fn step<P: Searches>(page: &mut P, _cx: &mut Cx, attempt: u32, step: Step) {
    let search = page.remote();
    if attempt == search.attempt {
        (search.note, search.code) = notes::step(step);
    }
}

fn done<P: Searches>(page: &mut P, cx: &mut Cx, attempt: u32, result: Result<(), bt::Error>) {
    let search = page.remote();
    if attempt != search.attempt {
        return;
    }
    let Err(e) = result else {
        if cx.id == cx.top {
            page.paired(cx);
        }
        return;
    };
    (search.note, search.pause) = (notes::bluetooth(&e), PAUSE);
    search.failures += 1;
    // A remote that was reset is on the air but refuses its old pairing: start over.
    let Some(remote) = search.target.take().filter(|d| d.paired && d.seen) else { return };
    search.refused += 1;
    if forgets(search.unattended, search.refused) {
        search.refused = 0;
        let sys = cx.sys.clone();
        std::thread::spawn(move || sys.forget_device(&remote.address, &[]));
    }
}

/// An imitation nearby can refuse in a remote's name: only a person who is there loses a pairing.
fn forgets(unattended: bool, refused: u32) -> bool {
    !unattended && refused >= 3
}

impl Drop for RemoteSearch {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_remote_that_is_not_ready_gets_its_turn() {
        let remote = |address: &str, paired, ready| Device {
            address: address.into(),
            name: String::new(),
            kind: Kind::Remote,
            paired,
            connected: ready,
            battery: None,
            ready,
            seen: false,
            near: false,
        };
        let devices = [remote("old", true, false), remote("works", true, true), remote("new", false, false)];
        let picked = |n| pick(&devices, n, false, false).map(|d| d.address);
        assert_eq!([picked(0), picked(1), picked(2)].map(Option::unwrap), ["new", "old", "new"]);
        assert_eq!(pick(&[], 3, false, false), None);
        // Unattended with a known remote: never a new one, however close, and the known one once heard.
        let mut devices = devices;
        devices[2].near = true;
        assert!(pick(&devices, 0, true, false).is_none());
        devices[0].seen = true;
        assert_eq!(pick(&devices, 1, true, false).map(|d| d.address).unwrap(), "old");
        // Unattended with none known: only a close one.
        assert_eq!(pick(&devices[2..], 0, true, false).map(|d| d.address).unwrap(), "new");
        devices[2].near = false;
        assert!(pick(&devices[2..], 0, true, false).is_none());
        // A keyboard: after the remotes, only close, and never unattended.
        let keyboard = |near| Device { kind: Kind::Keyboard, near, ..remote("keys", false, false) };
        let all = [keyboard(true), remote("new", false, false)];
        assert_eq!([0, 1].map(|n| pick(&all, n, false, true).unwrap().address), ["new", "keys"]);
        assert!(pick(&[keyboard(false)], 0, false, true).is_none() && pick(&[keyboard(true)], 0, true, true).is_none());
        assert!(pick(&[keyboard(true)], 0, false, false).is_none(), "not from the phone page");
        assert!(new_keyboard(&keyboard(true)) && !new_keyboard(&keyboard(false)), "which sends it to the remote page");
        // Once paired it is the box's remote: taken back when heard, and no new one in its place.
        let mine = Device { paired: true, seen: true, ..keyboard(false) };
        assert!(known(std::slice::from_ref(&mine)));
        assert_eq!(pick(&[remote("new", false, false), mine], 0, true, false).unwrap().address, "keys");
        assert!(!forgets(true, 100) && !forgets(false, 2) && forgets(false, 3));
    }
}
