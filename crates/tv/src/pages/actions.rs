//! A saved network or a paired device: what can be done with it.

use fliks_core::focus::Key;
use fliks_system::bluetooth::Device;
use fliks_system::network::Nearby;

use super::add::AddPage;
use super::bluetooth::icon;
use super::entry::EntryPage;
use super::join::JoinPage;
use super::list::{Head, ListView};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::system::controls;
use crate::{AppWindow, Btn, Note, Row, RowIcon, Screen, Sub, Title, notes};

pub enum Target {
    Network(Nearby),
    Device(Device),
}

pub struct ActionsPage {
    target: Target,
    cursor: Cursor<Btn>,
    /// Forgetting is asked twice.
    asking: bool,
    busy: bool,
    note: Note,
    view: ListView,
}

impl ActionsPage {
    pub fn new(target: Target) -> Self {
        let mut page = Self { target, cursor: Cursor::default(), asking: false, busy: false, note: Note::None, view: ListView::default() };
        page.buttons();
        page
    }

    fn list(&self) -> &'static [Btn] {
        match &self.target {
            _ if self.asking => &[Btn::Cancel, Btn::Forget],
            Target::Network(n) if n.connected || n.away => &[Btn::Forget],
            Target::Network(_) => &[Btn::Connect, Btn::Forget],
            Target::Device(d) if d.connected => &[Btn::Rename, Btn::Forget],
            Target::Device(_) => &[Btn::Connect, Btn::Rename, Btn::Forget],
        }
    }

    fn buttons(&mut self) {
        self.cursor.set(Vec::new(), self.list().to_vec());
    }

    fn name(&self) -> String {
        match &self.target {
            Target::Network(n) => String::from_utf8_lossy(&n.ssid).into_owned(),
            Target::Device(d) => d.name.clone(),
        }
    }

    fn forget(&mut self, cx: &mut Cx) {
        self.busy = true;
        let sys = cx.sys.clone();
        let done = |page: &mut Self, cx: &mut Cx, failed: Option<Note>| {
            page.busy = false;
            match failed {
                None => cx.cmds.push(Cmd::Back),
                Some(note) => {
                    (page.note, page.asking) = (note, false);
                    page.buttons();
                }
            }
        };
        match &self.target {
            Target::Network(n) => {
                let ssid = n.ssid.clone();
                cx.run(move || sys.forget_network(&ssid).err().map(|e| notes::network(&e)), done);
            }
            Target::Device(d) => {
                let (address, heard) = (d.address.clone(), cx.heard.clone());
                cx.run(
                    move || {
                        let devices = sys.bluetooth().map(|s| s.devices).unwrap_or_default();
                        let working = controls(&devices, &sys.inputs(), &heard);
                        let working: Vec<&str> = working.iter().map(String::as_str).collect();
                        sys.forget_device(&address, &working).err().map(|e| notes::bluetooth(&e))
                    },
                    done,
                );
            }
        }
    }

    fn choose(&mut self, button: Btn, cx: &mut Cx) {
        match (button, &self.target) {
            (Btn::Connect, Target::Network(n)) => {
                cx.cmds.extend([Cmd::Back, Cmd::Open(Box::new(JoinPage::new(n)))]);
            }
            (Btn::Connect, Target::Device(d)) => {
                cx.cmds.extend([Cmd::Back, Cmd::Open(Box::new(AddPage::connect(d)))]);
            }
            (Btn::Rename, Target::Device(d)) => cx.cmds.push(Cmd::Open(Box::new(EntryPage::new(Title::Rename, &d.name)))),
            (Btn::Forget, _) if self.asking => self.forget(cx),
            (Btn::Forget, _) => {
                (self.asking, self.note) = (true, Note::None);
                self.buttons();
                self.cursor.focus(&Btn::Cancel);
            }
            (Btn::Cancel, _) => {
                self.asking = false;
                self.buttons();
            }
            _ => {}
        }
    }
}

impl Page for ActionsPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back if self.asking => {
                self.asking = false;
                self.buttons();
            }
            Key::Back => cx.cmds.push(Cmd::Back),
            _ if self.busy => {}
            Key::Ok => {
                if let Some(&button) = self.cursor.current() {
                    self.choose(button, cx);
                }
            }
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn entered(&mut self, text: String, cx: &mut Cx) {
        let Target::Device(d) = &mut self.target else { return };
        d.name = text.clone();
        let (sys, address) = (cx.sys.clone(), d.address.clone());
        cx.run(
            move || sys.rename(&address, &text).err().map(|e| notes::bluetooth(&e)),
            |page: &mut Self, _, failed| page.note = failed.unwrap_or(Note::Saved),
        );
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let mut sheet = Sheet::new(ListView::WIDTH);
        let card = match &self.target {
            Target::Network(n) => {
                let sub = match () {
                    _ if n.connected => Sub::Connected,
                    _ if n.away => Sub::OutOfRange,
                    _ => Sub::Saved,
                };
                Row { icon: RowIcon::Wifi, title: Title::Network, sub, ..row() }
            }
            Target::Device(d) => Row {
                icon: icon(d.kind),
                text: d.name.as_str().into(),
                sub: if d.connected { Sub::Connected } else { Sub::NotConnected },
                battery: d.battery.filter(|_| d.connected).map_or(-1, i32::from),
                ..row()
            },
        };
        sheet.card(card, None);
        sheet.gap();
        sheet.buttons(self.list(), self.cursor.current().copied().filter(|_| cx.focused));
        let name = self.name();
        let title = if self.asking { Title::Forget } else { Title::None };
        self.view.draw(window, Head { title, name: &name, note: self.note, ..Head::default() }, sheet);
    }
}
