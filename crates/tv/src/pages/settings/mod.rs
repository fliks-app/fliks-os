//! Settings in two panes: the sections on the left, the chosen one on the right. One file per section.

mod bluetooth;
mod hosting;
mod network;
mod picture;
mod playback;
mod power;
mod server;
mod sound;
mod style;
mod system;
mod tv;

pub(super) use style::{BACKGROUNDS, COLORS, EDGES, SIZES, raised};

use std::any::Any;
use std::rc::Rc;
use std::time::Duration;

use fliks_core::focus::Key;
use slint::{ComponentHandle, Timer, TimerMode, VecModel};

use super::{Cmd, Cx, Page, Section};
use crate::draw::sync;
use crate::sheet::Sheet;
use crate::{AppWindow, Note, Row, Screen, SettingsData, SheetButton};

/// Where the rows of a section start.
pub const TOP: f32 = 178.0;

/// What one section does; `settings.slint` names them by their place in `SettingsPage::default`.
pub trait Pane: Any {
    /// Hidden from the list while it has no row.
    fn shown(&self) -> bool {
        true
    }

    /// On entering the section, then each second; `tick` counts from 1.
    fn refresh(&mut self, _tick: u32, _cx: &mut Cx) {}

    /// False when the key leads nowhere, so that Left and Back leave the pane.
    fn key(&mut self, key: Key, cx: &mut Cx) -> bool;

    /// Returns the status line under the pane.
    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note;

    fn waiting(&self) -> bool {
        false
    }

    /// What an entry page opened from here typed.
    fn entered(&mut self, _text: String, _cx: &mut Cx) {}

    /// The option picked on a `ChoicePage` opened from here.
    fn chosen(&mut self, _index: usize, _cx: &mut Cx) {}

    /// What a `ProofPage` opened from here allows.
    fn proven(&mut self, _cx: &mut Cx) {}
}

/// `Cx::run` for a section: the answer comes back to the pane that asked.
pub fn run<P: Pane, T: Send + 'static>(
    cx: &Cx,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut P, &mut Cx, T) + Send + 'static,
) {
    cx.run(work, move |page: &mut SettingsPage, cx, answer| done(page.pane(), cx, answer));
}

const BLUETOOTH: usize = 1;

pub struct SettingsPage {
    panes: [Box<dyn Pane>; 9],
    section: usize,
    inside: bool,
    timer: Timer,
    ticks: u32,
    sections: Rc<VecModel<i32>>,
    rows: Rc<VecModel<Row>>,
    buttons: Rc<VecModel<SheetButton>>,
}

impl Default for SettingsPage {
    fn default() -> Self {
        Self {
            panes: [
                Box::new(network::Network::default()),
                Box::new(bluetooth::Bluetooth::default()),
                Box::new(picture::Picture::default()),
                Box::new(sound::Sound::default()),
                Box::new(playback::Playback::default()),
                Box::new(power::Power::default()),
                Box::new(tv::Tv::default()),
                Box::new(server::Server::default()),
                Box::new(system::System::default()),
            ],
            section: 0,
            inside: false,
            timer: Timer::default(),
            ticks: 0,
            sections: Rc::default(),
            rows: Rc::default(),
            buttons: Rc::default(),
        }
    }
}

impl SettingsPage {
    fn pane<P: Pane>(&mut self) -> &mut P {
        let mut panes = self.panes.iter_mut().filter_map(|p| (p.as_mut() as &mut dyn Any).downcast_mut());
        panes.next().expect("every pane is in the list")
    }

    fn refresh(&mut self, cx: &mut Cx) {
        self.ticks += 1;
        if cx.id == cx.top {
            self.panes[self.section].refresh(self.ticks, cx);
        }
    }

    fn show(&mut self, section: usize, cx: &mut Cx) {
        self.section = section;
        self.ticks = 0;
        self.refresh(cx);
    }
}

impl Page for SettingsPage {
    fn screen(&self) -> Screen {
        Screen::Settings
    }

    fn section(&self) -> Option<Section> {
        Some(Section::Settings)
    }

    fn load(&mut self, cx: &mut Cx) {
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_secs(1), Self::refresh);
        self.refresh(cx);
        // Its name in the list depends on what it finds.
        self.panes[BLUETOOTH].refresh(1, cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if !self.inside {
            let shown = |i: &usize| self.panes[*i].shown();
            match key {
                Key::Up => match (0..self.section).rev().find(shown) {
                    Some(to) => self.show(to, cx),
                    None => cx.cmds.push(Cmd::OpenBar),
                },
                Key::Down => {
                    if let Some(to) = (self.section + 1..self.panes.len()).find(shown) {
                        self.show(to, cx);
                    }
                }
                Key::Right | Key::Ok => self.inside = true,
                Key::Back => cx.cmds.push(Cmd::Back),
                _ => {}
            }
            return;
        }
        let used = key != Key::Back && self.panes[self.section].key(key, cx);
        if !used && matches!(key, Key::Left | Key::Back) {
            self.inside = false;
        }
    }

    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        self.refresh(cx);
    }

    fn entered(&mut self, text: String, cx: &mut Cx) {
        self.panes[self.section].entered(text, cx);
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        self.panes[self.section].chosen(index, cx);
    }

    fn proven(&mut self, cx: &mut Cx) {
        self.panes[self.section].proven(cx);
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let focused = self.inside && cx.focused;
        let mut sheet = Sheet::new(cx.size().0 - if self.section == BLUETOOTH { 1192.0 } else { 736.0 });
        let pane = &mut self.panes[self.section];
        let note = pane.draw(&mut sheet, focused, cx);
        let waiting = pane.waiting();
        let data = window.global::<SettingsData>();
        data.set_bluetooth(!self.pane::<bluetooth::Bluetooth>().missing());
        sync(&self.sections, (0..self.panes.len()).filter(|&i| self.panes[i].shown()).map(|i| i as i32).collect());
        data.set_sections(self.sections.clone().into());
        data.set_section(self.section as i32);
        data.set_inside(self.inside);
        data.set_focused(cx.focused);
        sync(&self.rows, sheet.rows);
        sync(&self.buttons, sheet.buttons);
        data.set_rows(self.rows.clone().into());
        data.set_buttons(self.buttons.clone().into());
        data.set_buttons_y(sheet.buttons_y);
        data.set_note(note);
        data.set_waiting(waiting);
        data.set_last_key(cx.last);
    }
}
