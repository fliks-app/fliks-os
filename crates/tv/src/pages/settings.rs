//! Settings in two panes: the sections on the left, the chosen one on the right.

use std::rc::Rc;
use std::time::Duration;

use fliks_core::focus::Key;
use fliks_system::bluetooth as bt;
use fliks_system::input;
use slint::{ComponentHandle, Timer, TimerMode, VecModel};

use super::bluetooth::BluetoothPane;
use super::entry::EntryPage;
use super::network::{self, Item as Net, NetworkPane};
use super::{AddressPage, Cmd, Cx, Page, Section};
use crate::cursor::Cursor;
use crate::draw::sync;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Btn, Head, Note, Row, RowIcon, Screen, SettingsData, SheetButton, Title};

const NETWORK: usize = 0;
const BLUETOOTH: usize = 1;
const SERVER: usize = 2;
const GENERAL: usize = 3;
const NET_BUTTONS: [(Net, Btn); 2] = [(Net::Other, Btn::OtherNetwork), (Net::Advanced, Btn::Advanced)];

#[derive(Clone, PartialEq)]
enum ServerItem {
    Address,
    SignOut,
}

#[derive(Clone, PartialEq)]
enum General {
    Language(&'static str),
    Name,
}

#[derive(Default)]
pub struct SettingsPage {
    section: usize,
    inside: bool,
    network: NetworkPane,
    bluetooth: BluetoothPane,
    server: Cursor<ServerItem>,
    general: Cursor<General>,
    account: String,
    offset: f32,
    timer: Timer,
    ticks: u32,
    busy: bool,
    /// The server is being asked: slow when it is away.
    pinging: bool,
    rows: Rc<VecModel<Row>>,
    buttons: Rc<VecModel<SheetButton>>,
}

impl SettingsPage {
    /// Asks for what the section shows, unless the last answer is still awaited.
    fn refresh(&mut self, cx: &mut Cx) {
        self.ticks += 1;
        if self.busy || cx.id != cx.top {
            return;
        }
        let sys = cx.sys.clone();
        match self.section {
            NETWORK => {
                self.busy = true;
                if !self.pinging && cx.client.server().is_some() {
                    self.pinging = true;
                    cx.spawn(
                        |c| Ok(c.reachable()),
                        |page: &mut Self, _, answer| {
                            page.pinging = false;
                            page.network.server = answer.ok();
                        },
                    );
                }
                let scan = self.ticks % 10 == 1;
                cx.run(
                    move || {
                        if scan {
                            sys.scan();
                        }
                        network::snapshot(sys.as_ref())
                    },
                    |page: &mut Self, _, snapshot| {
                        page.busy = false;
                        page.network.update(snapshot, &[Net::Other, Net::Advanced]);
                    },
                );
            }
            BLUETOOTH => {
                self.busy = true;
                cx.run(
                    move || (sys.bluetooth(), sys.inputs()),
                    |page: &mut Self, _, (state, inputs): (Result<bt::State, bt::Error>, Vec<input::Device>)| {
                        page.busy = false;
                        page.bluetooth.update(state, inputs);
                    },
                );
            }
            SERVER if self.account.is_empty() => {
                self.busy = true;
                cx.spawn(
                    |c| c.get::<serde_json::Value>("/api/auth/me"),
                    |page: &mut Self, _, me| {
                        page.busy = false;
                        page.account = me.ok().and_then(|me| Some(me["username"].as_str()?.to_string())).unwrap_or_default();
                    },
                );
            }
            _ => {}
        }
    }

    fn show(&mut self, section: usize, cx: &mut Cx) {
        self.section = section;
        self.busy = false;
        self.ticks = 0;
        self.offset = 0.0;
        self.refresh(cx);
    }

    fn server_key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.server.press(key);
        }
        match self.server.current() {
            Some(ServerItem::Address) => {
                let address = cx.client.server().unwrap_or_default();
                cx.cmds.push(Cmd::Open(Box::new(AddressPage::new(address.trim_start_matches("http://")))));
            }
            Some(ServerItem::SignOut) => cx.cmds.push(Cmd::AskSignOut),
            None => {}
        }
        true
    }

    fn general_key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.general.press(key);
        }
        match self.general.current() {
            Some(&General::Language(language)) => {
                cx.prefs.settings.language = Some(language.into());
                cx.prefs.apply_language();
                cx.save_prefs();
            }
            Some(General::Name) => {
                cx.cmds.push(Cmd::Open(Box::new(EntryPage::new(Title::DeviceName, cx.prefs.name()))));
            }
            None => {}
        }
        true
    }

    fn draw_server(&mut self, sheet: &mut Sheet, focused: bool, cx: &Cx) {
        let current = self.server.current().filter(|_| focused);
        sheet.header(Head::Server);
        let address = cx.client.server().unwrap_or_default();
        let server = Row { icon: RowIcon::Server, title: Title::Server, detail: address.into(), chevron: true, ..row() };
        let focus = (current == Some(&ServerItem::Address)).then_some(0);
        sheet.list(vec![server], focus, 1, &mut self.offset);
        let title = if self.account.is_empty() { Title::Account } else { Title::None };
        sheet.card(Row { icon: RowIcon::Account, title, text: self.account.as_str().into(), ..row() }, None);
        sheet.gap();
        sheet.buttons(&[Btn::SignOut], (current == Some(&ServerItem::SignOut)).then_some(Btn::SignOut));
    }

    fn draw_general(&mut self, sheet: &mut Sheet, focused: bool, cx: &Cx) {
        let current = self.general.current().filter(|_| focused);
        let french = cx.prefs.french();
        sheet.header(Head::Language);
        let languages = [("fr", "Français", french), ("en", "English", !french)];
        let rows = languages.iter().map(|&(_, name, check)| Row { icon: RowIcon::Language, text: name.into(), check, ..row() });
        let focus = languages.iter().position(|l| current == Some(&General::Language(l.0)));
        sheet.list(rows.collect(), focus, 2, &mut 0.0);
        sheet.gap();
        sheet.header(Head::Device);
        let name = Row { icon: RowIcon::Name, title: Title::DeviceName, detail: cx.prefs.name().into(), chevron: true, ..row() };
        sheet.list(vec![name], (current == Some(&General::Name)).then_some(0), 1, &mut 0.0);
        let version = env!("CARGO_PKG_VERSION");
        sheet.card(Row { icon: RowIcon::Version, title: Title::Version, detail: version.into(), ..row() }, None);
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
        self.server.set(vec![ServerItem::Address], vec![ServerItem::SignOut]);
        self.general.set(vec![General::Language("fr"), General::Language("en"), General::Name], Vec::new());
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_secs(1), Self::refresh);
        self.refresh(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if !self.inside {
            match key {
                Key::Up if self.section > NETWORK => self.show(self.section - 1, cx),
                Key::Up => cx.cmds.push(Cmd::OpenBar),
                Key::Down if self.section < GENERAL => self.show(self.section + 1, cx),
                Key::Right | Key::Ok => self.inside = true,
                Key::Back => cx.cmds.push(Cmd::Back),
                _ => {}
            }
            return;
        }
        let used = key != Key::Back
            && match self.section {
                NETWORK => self.network.key(key, cx),
                BLUETOOTH => self.bluetooth.key(key, cx),
                SERVER => self.server_key(key, cx),
                _ => self.general_key(key, cx),
            };
        if !used && matches!(key, Key::Left | Key::Back) {
            self.inside = false;
        }
    }

    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        self.busy = false;
        self.refresh(cx);
    }

    fn entered(&mut self, text: String, cx: &mut Cx) {
        cx.prefs.settings.name = Some(text);
        cx.save_prefs();
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let focused = self.inside && cx.focused;
        let mut sheet = Sheet::new(cx.size().0 - if self.section == BLUETOOTH { 1192.0 } else { 736.0 });
        let note = match self.section {
            NETWORK => {
                let note = self.network.draw(&mut sheet, true, focused, 4);
                self.network.buttons(&mut sheet, &NET_BUTTONS, focused);
                note
            }
            BLUETOOTH => self.bluetooth.draw(&mut sheet, focused),
            SERVER => {
                self.draw_server(&mut sheet, focused, cx);
                Note::None
            }
            _ => {
                self.draw_general(&mut sheet, focused, cx);
                Note::None
            }
        };
        let data = window.global::<SettingsData>();
        data.set_section(self.section as i32);
        data.set_inside(self.inside);
        sync(&self.rows, sheet.rows);
        sync(&self.buttons, sheet.buttons);
        data.set_rows(self.rows.clone().into());
        data.set_buttons(self.buttons.clone().into());
        data.set_buttons_y(sheet.buttons_y);
        data.set_note(note);
        data.set_waiting(match self.section {
            NETWORK => self.network.waiting(),
            BLUETOOTH => self.bluetooth.waiting(),
            _ => false,
        });
        data.set_last_key(cx.last);
    }
}
