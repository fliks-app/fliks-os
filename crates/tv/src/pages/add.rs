//! Searching for a device, then pairing it step by step.

use std::sync::mpsc::channel;
use std::time::Duration;

use fliks_core::focus::Key;
use fliks_system::bluetooth::{self as bt, Device, Kind, Step};
use slint::{Timer, TimerMode};

use super::bluetooth::icon;
use super::list::{Head, ListView};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Btn, Note, Row, Screen, Title, notes};

/// Runs `setup`, telling the page each step then the end, both marked with `attempt`.
pub fn pair<P: Page>(
    cx: &Cx,
    address: String,
    attempt: u32,
    step: fn(&mut P, &mut Cx, u32, Step),
    done: fn(&mut P, &mut Cx, u32, Result<(), bt::Error>),
) {
    let (tx, rx) = channel();
    cx.forward(rx, move |page: &mut P, cx, s| step(page, cx, attempt, s));
    let sys = cx.sys.clone();
    cx.run(move || sys.setup(&address, &tx), move |page: &mut P, cx, result| done(page, cx, attempt, result));
}

/// Ends the search without blocking.
pub fn stop_search(sys: std::sync::Arc<dyn crate::system::System>) {
    std::thread::spawn(move || sys.search(false));
}

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Device(String),
    Button(Btn),
}

#[derive(Default)]
pub struct AddPage {
    found: Vec<Device>,
    cursor: Cursor<Item>,
    /// The device being paired, kept once it is over.
    target: Option<Device>,
    pairing: bool,
    /// Opened on a known device: nothing to search.
    connect_only: bool,
    /// Opened from the sound settings: says how a headset is made findable.
    headset: bool,
    attempt: u32,
    note: Note,
    /// Why the search could not start: it stays until the next one.
    failed: Note,
    polling: bool,
    code: String,
    offset: f32,
    timer: Timer,
    sys: Option<std::sync::Arc<dyn crate::system::System>>,
    view: ListView,
}

impl AddPage {
    pub fn new() -> Self {
        let mut page = Self::default();
        page.note = Note::Searching;
        page
    }

    pub fn headset() -> Self {
        let mut page = Self::new();
        page.headset = true;
        page
    }

    pub fn connect(device: &Device) -> Self {
        let mut page = Self::default();
        (page.target, page.connect_only) = (Some(device.clone()), true);
        page
    }

    fn search(&mut self, cx: &mut Cx) {
        (self.target, self.note, self.failed) = (None, Note::Searching, Note::None);
        self.buttons();
        let sys = cx.sys.clone();
        cx.run(
            move || sys.search(true).err().map(|e| notes::bluetooth(&e)),
            |page: &mut Self, _, failed: Option<Note>| {
                if let Some(failed) = failed {
                    (page.note, page.failed) = (failed, failed);
                }
                page.buttons();
            },
        );
    }

    fn poll(&mut self, cx: &mut Cx) {
        if self.target.is_some() || self.polling || cx.id != cx.top {
            return;
        }
        self.polling = true;
        let sys = cx.sys.clone();
        cx.run(
            move || sys.bluetooth(),
            |page: &mut Self, _, state: Result<bt::State, bt::Error>| {
                page.polling = false;
                match state {
                    Ok(state) if page.target.is_none() => {
                        // Found ones keep their place in their group.
                        page.found.retain(|f| state.devices.iter().any(|d| d.address == f.address && !d.paired));
                        for d in state.devices.iter().filter(|d| !d.paired).cloned() {
                            match page.found.iter_mut().find(|f| f.address == d.address) {
                                Some(f) => *f = d,
                                None => page.found.push(d),
                            }
                        }
                        wanted_first(&mut page.found, page.headset);
                        page.note = note(&state, page.failed, page.found.is_empty());
                        page.buttons();
                    }
                    Ok(_) => {}
                    Err(e) => {
                        page.note = notes::bluetooth(&e);
                        page.buttons();
                    }
                }
            },
        );
    }

    /// None while the search has nothing to offer: the focus must never sit on an unseen button.
    fn button(&self) -> Option<Btn> {
        match &self.target {
            Some(_) if self.pairing => Some(Btn::Cancel),
            Some(_) if self.note == Note::Ready || self.connect_only => Some(Btn::Done),
            Some(_) => Some(Btn::SearchAgain),
            None => (self.note != Note::Searching).then_some(Btn::SearchAgain),
        }
    }

    fn buttons(&mut self) {
        let items = match self.target {
            None => self.found.iter().map(|d| Item::Device(d.address.clone())).collect(),
            Some(_) => Vec::new(),
        };
        let on_first = self.cursor.current() == self.cursor.list().first();
        self.cursor.set(items, self.button().map(Item::Button).into_iter().collect());
        // Else those that arrive above push the focus down, and themselves off the screen.
        if let Some(first) = self.cursor.list().first().filter(|_| on_first).cloned() {
            self.cursor.focus(&first);
        }
    }

    fn start(&mut self, device: Device, cx: &mut Cx) {
        self.attempt += 1;
        (self.pairing, self.note) = (true, Note::Pairing);
        let address = device.address.clone();
        self.target = Some(device);
        self.buttons();
        pair(cx, address, self.attempt, Self::step, Self::done);
    }

    fn step(&mut self, _cx: &mut Cx, attempt: u32, step: Step) {
        if attempt == self.attempt {
            (self.note, self.code) = notes::step(step);
        }
    }

    fn done(&mut self, _cx: &mut Cx, attempt: u32, result: Result<(), bt::Error>) {
        if attempt != self.attempt {
            return;
        }
        self.pairing = false;
        self.note = match result {
            Ok(()) => Note::Ready,
            Err(e) => notes::bluetooth(&e),
        };
        self.buttons();
    }

    fn cancel(&mut self, cx: &mut Cx) {
        self.attempt += 1;
        self.pairing = false;
        if let Some(device) = &self.target {
            let (sys, address) = (cx.sys.clone(), device.address.clone());
            std::thread::spawn(move || sys.cancel_setup(&address));
        }
        if self.connect_only {
            cx.cmds.push(Cmd::Back);
        } else {
            self.search(cx);
        }
    }
}

/// Neighbours' lamps and TVs often fill the list. Within a group, the order of discovery stays.
fn wanted_first(found: &mut [Device], headset: bool) {
    found.sort_by_key(|d| match d.kind {
        Kind::Headphones => !headset as u8,
        Kind::Other => 2,
        _ => headset as u8,
    });
}

/// The line under a running or ended search.
fn note(state: &bt::State, failed: Note, none_found: bool) -> Note {
    match state.discovering {
        _ if state.powered.is_none() => Note::BluetoothMissing,
        _ if failed != Note::None => failed,
        true => Note::Searching,
        false if none_found => Note::NoDevice,
        false => Note::None,
    }
}

impl Drop for AddPage {
    fn drop(&mut self) {
        if let Some(sys) = self.sys.take() {
            if let Some(device) = self.target.take().filter(|_| self.pairing) {
                let sys = sys.clone();
                std::thread::spawn(move || sys.cancel_setup(&device.address));
            }
            stop_search(sys);
        }
    }
}

impl Page for AddPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, cx: &mut Cx) {
        self.sys = Some(cx.sys.clone());
        match self.target.clone() {
            Some(device) => self.start(device, cx),
            None => {
                self.search(cx);
                cx.after(&self.timer, TimerMode::Repeated, Duration::from_millis(700), Self::poll);
            }
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back if self.pairing => self.cancel(cx),
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Ok => match self.cursor.current().cloned() {
                Some(Item::Device(address)) => {
                    if let Some(device) = self.found.iter().find(|d| d.address == address).cloned() {
                        self.start(device, cx);
                    }
                }
                Some(Item::Button(Btn::Cancel)) => self.cancel(cx),
                Some(Item::Button(Btn::Done)) => cx.cmds.push(Cmd::Back),
                Some(Item::Button(_)) => self.search(cx),
                None => {}
            },
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let mut sheet = Sheet::new(ListView::WIDTH);
        let current = self.cursor.current().filter(|_| cx.focused);
        let entry = |d: &Device| Row { icon: icon(d.kind), text: d.name.as_str().into(), ..row() };
        match &self.target {
            Some(device) => sheet.card(entry(device), None),
            None => {
                let focus = self.found.iter().position(|d| current == Some(&Item::Device(d.address.clone())));
                sheet.list(self.found.iter().map(entry).collect(), focus, 5, &mut self.offset);
            }
        }
        sheet.gap();
        let button = self.button();
        let buttons: Vec<Btn> = button.into_iter().collect();
        let focus = button.filter(|&b| current == Some(&Item::Button(b)));
        sheet.buttons(&buttons, focus);
        let waiting = self.target.is_none() && self.found.is_empty() && self.note == Note::Searching;
        let (title, name) = match &self.target {
            Some(d) if self.connect_only => (Title::None, d.name.as_str()),
            _ => (Title::AddDevice, ""),
        };
        let note = if self.headset && self.note == Note::Searching { Note::PairHeadset } else { self.note };
        self.view.draw(window, Head { title, name, note, code: &self.code, waiting, ..Head::default() }, sheet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_adapter_and_a_failed_search_are_told() {
        let state = |powered| bt::State { powered, discovering: false, devices: Vec::new() };
        assert_eq!(note(&state(None), Note::None, true), Note::BluetoothMissing);
        assert_eq!(note(&state(Some(true)), Note::Failed, true), Note::Failed);
        assert_eq!(note(&state(Some(true)), Note::None, true), Note::NoDevice);
    }

    fn device(name: &str, kind: Kind) -> Device {
        Device {
            address: name.into(),
            name: name.into(),
            kind,
            paired: false,
            connected: false,
            battery: None,
            ready: false,
            seen: true,
            near: false,
        }
    }

    #[test]
    fn what_the_page_is_for_comes_before_the_neighbours() {
        let sorted = |headset| {
            let mut found = [
                device("lamp", Kind::Other),
                device("tv", Kind::Headphones),
                device("bulb", Kind::Other),
                device("pad", Kind::Gamepad),
                device("remote", Kind::Remote),
            ];
            wanted_first(&mut found, headset);
            found.map(|d| d.name)
        };
        assert_eq!(sorted(false), ["pad", "remote", "tv", "lamp", "bulb"]);
        assert_eq!(sorted(true), ["tv", "pad", "remote", "lamp", "bulb"]);
    }

    #[test]
    fn the_focus_stays_on_top_until_it_is_moved() {
        let mut page = AddPage::new();
        let find = |page: &mut AddPage, name, kind| {
            page.found.insert(0, device(name, kind));
            page.buttons();
            page.cursor.current().cloned()
        };
        assert_eq!(find(&mut page, "lamp", Kind::Other), Some(Item::Device("lamp".into())));
        assert_eq!(find(&mut page, "tv", Kind::Headphones), Some(Item::Device("tv".into())));
        assert!(page.cursor.press(Key::Down));
        assert_eq!(find(&mut page, "remote", Kind::Remote), Some(Item::Device("lamp".into())));
    }

    #[test]
    fn the_first_device_found_takes_the_focus() {
        let mut page = AddPage::new();
        page.buttons();
        page.cursor.set(vec![Item::Device("a".into())], Vec::new());
        assert_eq!(page.cursor.current(), Some(&Item::Device("a".into())));
        assert_eq!(page.button(), None);
    }
}
