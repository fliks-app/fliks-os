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
    /// Unattended: paired remotes first, and forgotten only once they keep refusing.
    pub keep: bool,
    /// Times a remote on the air refused its pairing.
    refused: u32,
    attempt: u32,
    pause: u32,
    failures: usize,
    polling: bool,
    sys: Option<Arc<dyn System>>,
}

/// New remotes first, or paired ones with `keep`, which then waits for one to be on the air.
/// Each failure passes to the next.
fn pick(devices: &[Device], failures: usize, keep: bool) -> Option<Device> {
    let wanted = |d: &&Device| d.kind == Kind::Remote && !d.ready && (!keep || !d.paired || d.seen);
    let mut remotes: Vec<_> = devices.iter().filter(wanted).collect();
    remotes.sort_by_key(|d| d.paired != keep);
    remotes.get(failures.checked_rem(remotes.len())?).map(|&d| d.clone())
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
                search.note = if wanted { Note::Searching } else { Note::None };
                if let Some(remote) = pick(&state.devices, search.failures, search.keep).filter(|_| wanted) {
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
    if !search.keep || search.refused >= 3 {
        search.refused = 0;
        let sys = cx.sys.clone();
        std::thread::spawn(move || sys.forget_device(&remote.address, &[]));
    }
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
        };
        let devices = [remote("old", true, false), remote("works", true, true), remote("new", false, false)];
        let picked = |n| pick(&devices, n, false).map(|d| d.address);
        assert_eq!([picked(0), picked(1), picked(2)].map(Option::unwrap), ["new", "old", "new"]);
        assert_eq!(pick(&[], 3, false), None);
        // A paired remote that is silent is left alone.
        assert_eq!(pick(&devices, 0, true).map(|d| d.address).unwrap(), "new");
    }
}
