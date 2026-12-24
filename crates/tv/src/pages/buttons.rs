//! "Set up buttons": the actions of a remote, one is chosen and taught.

use fliks_core::focus::Key;
use fliks_system::remotes::{DeviceId, UserMaps};

use super::learn::{LearnPage, TIMED_OUT};
use super::list::{Head, ListView};
use super::{Cmd, Cx, Page, remote_key};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::system::System;
use crate::{AppWindow, Btn, Head as Heading, Note, Row, Screen, Sub, Title};

pub const KEYS: [Key; 15] = [
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Ok,
    Key::Back,
    Key::Home,
    Key::Menu,
    Key::PlayPause,
    Key::Rewind,
    Key::Forward,
    Key::VolumeUp,
    Key::VolumeDown,
    Key::Mute,
    Key::Power,
];
const VISIBLE: usize = 5;

/// The connected remotes and their names. Blocking: to be called off the UI thread.
pub fn remotes(sys: &dyn System, french: bool) -> Vec<(DeviceId, String)> {
    let paired = sys.bluetooth().map(|s| s.devices).unwrap_or_default();
    let name = |d: fliks_system::input::Device| {
        let own = paired.iter().find(|p| !d.address.is_empty() && p.address == d.address).map(|p| p.name.clone());
        let tv = d.cec.then(|| String::from(if french { "Télécommande de la TV" } else { "TV remote" }));
        (d.id, tv.or(own).unwrap_or(d.name))
    };
    let mut all: Vec<_> = sys.inputs().into_iter().map(name).collect();
    all.dedup_by_key(|r| r.0);
    all
}

/// Whose buttons were taught `key`.
fn taught_on(maps: &UserMaps, remotes: &[(DeviceId, String)], key: Key) -> String {
    let taught = remotes.iter().filter(|r| maps.taught(r.0, key).next().is_some());
    taught.map(|r| r.1.as_str()).collect::<Vec<_>>().join(", ")
}

#[derive(Clone, PartialEq)]
enum Item {
    Key(usize),
    Reset,
}

#[derive(Default)]
pub struct ButtonsPage {
    cursor: Cursor<Item>,
    remotes: Vec<(DeviceId, String)>,
    note: Note,
    offset: f32,
    view: ListView,
}

impl ButtonsPage {
    fn follow(&mut self, cx: &Cx) {
        let taught = *cx.maps.read().unwrap_or_else(|e| e.into_inner()) != UserMaps::default();
        let rows = (0..KEYS.len()).map(Item::Key).collect();
        self.cursor.set(rows, if taught { vec![Item::Reset] } else { Vec::new() });
    }

    fn reset(&mut self, cx: &mut Cx) {
        // Asked first: it can take away the only OK or Back.
        if self.note != Note::ResetAgain {
            self.note = Note::ResetAgain;
            return;
        }
        let mut maps = cx.maps.write().unwrap_or_else(|e| e.into_inner());
        self.remotes.iter().for_each(|r| maps.reset(r.0));
        self.note = Note::Saved;
        if cx.prefs.save_maps(&maps).is_err() {
            cx.cmds.push(Cmd::ActionFailed);
        }
    }
}

impl Page for ButtonsPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, cx: &mut Cx) {
        self.follow(cx);
        let (sys, french) = (cx.sys.clone(), cx.prefs.french());
        cx.run(move || remotes(sys.as_ref(), french), |page: &mut Self, _, remotes| page.remotes = remotes);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        self.follow(cx);
        match (key, self.cursor.current().cloned()) {
            (Key::Back, _) => cx.cmds.push(Cmd::Back),
            (Key::Ok, Some(Item::Key(i))) => {
                self.note = Note::None;
                cx.cmds.push(Cmd::Open(Box::new(LearnPage::single(KEYS[i]))));
            }
            (Key::Ok, Some(Item::Reset)) => self.reset(cx),
            _ => {
                if self.cursor.press(key) {
                    self.note = Note::None;
                }
            }
        }
    }

    /// How a press to teach ended, when nothing was kept.
    fn chosen(&mut self, outcome: usize, _cx: &mut Cx) {
        self.note = if outcome == TIMED_OUT { Note::NoPress } else { Note::Cancelled };
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        self.follow(cx);
        let current = self.cursor.current().cloned().filter(|_| cx.focused);
        let maps = cx.maps.read().unwrap_or_else(|e| e.into_inner()).clone();
        let rows = KEYS.iter().map(|&key| {
            let on = taught_on(&maps, &self.remotes, key);
            let sub = if on.is_empty() { Sub::None } else { Sub::SetOn };
            Row { key: remote_key(key), sub, text: on.into(), chevron: true, ..row() }
        });
        let focus = match current {
            Some(Item::Key(i)) => Some(i),
            _ => None,
        };
        let mut sheet = Sheet::new(ListView::WIDTH);
        sheet.header(Heading::Actions);
        sheet.list(rows.collect(), focus, VISIBLE, &mut self.offset);
        if maps != UserMaps::default() {
            sheet.gap();
            sheet.buttons(&[Btn::ResetButtons], (current == Some(Item::Reset)).then_some(Btn::ResetButtons));
        }
        self.view.draw(window, Head { title: Title::Buttons, note: self.note, ..Head::default() }, sheet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_names_the_remotes_taught_for_it() {
        let (a, b) = (DeviceId { vendor: 1, product: 1 }, DeviceId { vendor: 2, product: 2 });
        let remotes = [(a, "A".to_string()), (b, "B".to_string())];
        let mut maps = UserMaps::default();
        assert_eq!(taught_on(&maps, &remotes, Key::Menu), "");
        maps.learn(a, 400, Key::Menu);
        maps.learn(b, 401, Key::Menu);
        assert_eq!(taught_on(&maps, &remotes, Key::Menu), "A, B");
    }
}
