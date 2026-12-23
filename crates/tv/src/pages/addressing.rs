//! Automatic or fixed address of one link.

use std::net::Ipv4Addr;

use fliks_core::focus::Key;
use fliks_system::network::{self as net, Address, Link};

use super::entry::EntryPage;
use super::list::{Head, ListView};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::images::Spec;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Btn, Note, Row, RowIcon, Screen, Sub, Title, notes};

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Mode,
    Address,
    Gateway,
    Dns,
    Apply,
}

pub struct AddressingPage {
    link: Link,
    fixed: bool,
    /// As typed: `192.168.1.50/24`, a gateway, DNS servers.
    address: String,
    gateway: String,
    dns: String,
    editing: Item,
    cursor: Cursor<Item>,
    busy: bool,
    attempt: u32,
    note: Note,
    offset: f32,
    view: ListView,
}

fn parse(address: &str, gateway: &str, dns: &str) -> Option<Address> {
    let (address, prefix) = address.split_once('/').unwrap_or((address, "24"));
    let prefix = prefix.trim().parse().ok().filter(|p| (1..=32).contains(p))?;
    let dns = dns.split([' ', ',']).filter(|d| !d.is_empty()).map(|d| d.parse().ok()).collect::<Option<Vec<Ipv4Addr>>>()?;
    Some(Address::Manual { address: address.trim().parse().ok()?, prefix, gateway: gateway.trim().parse().ok()?, dns })
}

impl AddressingPage {
    pub fn new(link: Link) -> Self {
        let mut page = Self {
            link,
            fixed: false,
            address: String::new(),
            gateway: String::new(),
            dns: String::new(),
            editing: Item::Mode,
            cursor: Cursor::default(),
            busy: false,
            attempt: 0,
            note: Note::None,
            offset: 0.0,
            view: ListView::default(),
        };
        page.items();
        page
    }

    fn items(&mut self) {
        let list = if self.fixed { vec![Item::Mode, Item::Address, Item::Gateway, Item::Dns] } else { vec![Item::Mode] };
        self.cursor.set(list, vec![Item::Apply]);
    }

    fn apply(&mut self, cx: &mut Cx) {
        let address = if self.fixed { parse(&self.address, &self.gateway, &self.dns) } else { Some(Address::Auto) };
        let Some(address) = address else { return self.note = Note::InvalidAddress };
        (self.busy, self.note) = (true, Note::Connecting);
        self.attempt += 1;
        let (sys, link, attempt) = (cx.sys.clone(), self.link, self.attempt);
        cx.run(
            move || sys.set_address(link, &address),
            move |page: &mut Self, _, result: Result<(), net::Error>| {
                if attempt == page.attempt {
                    page.busy = false;
                    page.note = result.map_or_else(|e| notes::network(&e), |()| Note::Saved);
                }
            },
        );
    }
}

impl Page for AddressingPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, cx: &mut Cx) {
        let (sys, link) = (cx.sys.clone(), self.link);
        cx.run(
            move || (sys.network(), sys.is_fixed(link)),
            |page: &mut Self, _, (state, fixed): (Result<net::State, net::Error>, bool)| {
                let Ok(state) = state else { return };
                let ip = match page.link {
                    Link::Ethernet => state.ethernet.map(|e| e.ip),
                    Link::Wifi => state.wifi.map(|w| w.ip),
                };
                let ip = ip.unwrap_or_default();
                page.address = ip.addresses.first().map(|(a, p)| format!("{a}/{p}")).unwrap_or_default();
                page.gateway = ip.gateway.map(|g| g.to_string()).unwrap_or_default();
                page.dns = ip.dns.iter().map(Ipv4Addr::to_string).collect::<Vec<_>>().join(" ");
                page.fixed = fixed;
                page.items();
            },
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back if self.busy => {
                let sys = cx.sys.clone();
                std::thread::spawn(move || sys.cancel_join());
                self.attempt += 1;
                (self.busy, self.note) = (false, Note::Cancelled);
            }
            Key::Back => cx.cmds.push(Cmd::Back),
            _ if self.busy => {}
            Key::Ok => {
                let Some(&item) = self.cursor.current() else { return };
                self.note = Note::None;
                let (title, text) = match item {
                    Item::Mode => {
                        self.fixed = !self.fixed;
                        return self.items();
                    }
                    Item::Apply => return self.apply(cx),
                    Item::Address => (Title::Address, &self.address),
                    Item::Gateway => (Title::Gateway, &self.gateway),
                    Item::Dns => (Title::Dns, &self.dns),
                };
                self.editing = item;
                cx.cmds.push(Cmd::Open(Box::new(EntryPage::new(title, text))));
            }
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn entered(&mut self, text: String, _cx: &mut Cx) {
        match self.editing {
            Item::Address => self.address = text,
            Item::Gateway => self.gateway = text,
            Item::Dns => self.dns = text,
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) -> Option<Spec> {
        let current = self.cursor.current().copied().filter(|_| cx.focused);
        let value = |icon, title, text: &str| Row { icon, title, detail: text.into(), chevron: true, ..row() };
        let sub = if self.fixed { Sub::Fixed } else { Sub::Auto };
        let mut rows = vec![Row { icon: RowIcon::Mode, title: Title::Mode, sub, ..row() }];
        if self.fixed {
            rows.push(value(RowIcon::Address, Title::Address, &self.address));
            rows.push(value(RowIcon::Gateway, Title::Gateway, &self.gateway));
            rows.push(value(RowIcon::Dns, Title::Dns, &self.dns));
        }
        let focus = [Item::Mode, Item::Address, Item::Gateway, Item::Dns].iter().position(|&i| current == Some(i));
        let mut sheet = Sheet::new(ListView::WIDTH);
        sheet.list(rows, focus, 4, &mut self.offset);
        sheet.gap();
        sheet.buttons(&[Btn::Apply], (current == Some(Item::Apply)).then_some(Btn::Apply));
        let name = if self.link == Link::Wifi { "Wi-Fi" } else { "Ethernet" };
        self.view.draw(window, Head { title: Title::Addressing, subtitle: name, note: self.note, ..Head::default() }, sheet);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_address_is_checked() {
        let parsed = parse("10.0.0.5", "10.0.0.1", "1.1.1.1, 9.9.9.9");
        assert!(matches!(parsed, Some(Address::Manual { prefix: 24, ref dns, .. }) if dns.len() == 2));
        assert_eq!(parse("10.0.0.5/40", "10.0.0.1", ""), None);
        assert_eq!(parse("10.0.0.5", "", ""), None);
        assert_eq!(parse("10.0.0.5", "10.0.0.1", "x"), None);
    }
}
