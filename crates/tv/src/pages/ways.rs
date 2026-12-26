//! A setup step with two ways on: a phone or the remote, a server elsewhere or this box.

use fliks_core::focus::Key;

use super::host::HostPage;
use super::list::{Head, ListView};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::first_start::Step;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Row, RowIcon, Screen, Sub, Title};

pub struct WaysPage {
    step: Step,
    cursor: Cursor<Title>,
    view: ListView,
}

impl WaysPage {
    /// `step`: `Choose` or `Place`.
    pub fn new(step: Step) -> Self {
        let mut cursor = Cursor::default();
        cursor.set(Self::ways(step).map(|w| w.0).into(), Vec::new());
        Self { step, cursor, view: ListView::default() }
    }

    fn ways(step: Step) -> [(Title, RowIcon, Sub); 2] {
        match step {
            Step::Choose => [(Title::WithPhone, RowIcon::Bluetooth, Sub::Fastest), (Title::WithRemote, RowIcon::Remote, Sub::None)],
            _ => [(Title::PlaceExisting, RowIcon::Server, Sub::OtherMachine), (Title::PlaceHere, RowIcon::Screen, Sub::FromDisks)],
        }
    }
}

impl Page for WaysPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Ok => cx.cmds.push(match self.cursor.current() {
                Some(Title::WithPhone) => Cmd::PhoneSetup,
                Some(Title::PlaceHere) => Cmd::Open(Box::new(HostPage::default())),
                _ => Cmd::Next(self.step),
            }),
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn render(&mut self, window: &AppWindow, _cx: &mut Cx) {
        let ways = Self::ways(self.step);
        let focus = ways.iter().position(|w| self.cursor.current() == Some(&w.0));
        let mut sheet = Sheet::new(ListView::SETUP);
        sheet.list(ways.map(|(title, icon, sub)| Row { title, icon, sub, ..row() }).into(), focus, 2, &mut 0.0);
        let title = if self.step == Step::Choose { Title::Choose } else { Title::Place };
        self.view.draw(window, Head { title, setup: true, ..Head::default() }, sheet);
    }
}
