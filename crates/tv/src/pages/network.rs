//! State of the links and the networks in range; shared by the settings and the first start.

use fliks_core::focus::Key;
use fliks_system::network::{self as net, Link, Nearby, Security};

use super::actions::{ActionsPage, Target};
use super::addressing::AddressingPage;
use super::join::JoinPage;
use super::{Cmd, Cx};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::system::System;
use crate::{Btn, Head, Note, Row, RowIcon, Sub, Title, notes};

#[derive(Clone, PartialEq)]
pub enum Item {
    Network(Vec<u8>),
    Other,
    /// Another home's Wi-Fi, saved untried.
    Save,
    Advanced,
    Continue,
}

impl Item {
    fn needs_wifi(&self) -> bool {
        matches!(self, Self::Network(_) | Self::Other | Self::Save)
    }
}

pub type Joined = (Link, Option<Vec<u8>>);

pub struct Snapshot {
    pub(super) state: Result<net::State, net::Error>,
    pub(super) nearby: Vec<Nearby>,
}

impl Snapshot {
    /// False on a machine without a Wi-Fi card; an unread state does not say so.
    fn wifi(&self) -> bool {
        self.state.as_ref().map_or(true, |s| s.wifi.is_some())
    }

    pub fn online(&self) -> bool {
        self.state.as_ref().is_ok_and(|s| s.active.is_some())
    }

    /// The network joined: its link, and its name over Wi-Fi.
    pub fn network(&self) -> Option<Joined> {
        let state = self.state.as_ref().ok()?;
        let wifi = state.wifi.as_ref().and_then(|w| w.connected.as_ref());
        state.active.map(|link| (link, wifi.filter(|_| link == Link::Wifi).map(|c| c.ssid.clone())))
    }
}

/// Blocking: to be called off the UI thread.
pub fn snapshot(sys: &dyn System) -> Snapshot {
    Snapshot { state: sys.network(), nearby: sys.nearby().unwrap_or_default() }
}

#[derive(Default)]
pub struct NetworkPane {
    snapshot: Option<Snapshot>,
    nearby: Vec<Nearby>,
    pub cursor: Cursor<Item>,
    offset: f32,
    note: Note,
    /// A sign-in page was found on the network joined. A note only: it may be a false alarm.
    pub sign_in_page: bool,
    /// The person pressed a key: the focus is where they put it.
    moved: bool,
}

/// The networks already listed keep their place; new ones come last, the gone ones leave.
fn merge(old: &[Nearby], mut new: Vec<Nearby>) -> Vec<Nearby> {
    if old.is_empty() {
        new.sort_by_key(|n| (!n.connected, !n.known));
    }
    // Those out of range stay after those in range.
    new.sort_by_key(|n| (n.away, old.iter().position(|o| o.ssid == n.ssid).unwrap_or(old.len())));
    new
}

fn signal(strength: u8) -> (RowIcon, Sub) {
    match strength {
        66.. => (RowIcon::Wifi, Sub::Excellent),
        40.. => (RowIcon::WifiFair, Sub::Good),
        _ => (RowIcon::WifiLow, Sub::Weak),
    }
}

impl NetworkPane {
    pub fn update(&mut self, snapshot: Snapshot, buttons: &[Item]) {
        let buttons = buttons.iter().filter(|b| snapshot.wifi() || !b.needs_wifi()).cloned().collect();
        // The first networks take the focus from the button that was alone on the page.
        let arrived = self.nearby.is_empty() && !self.moved;
        self.nearby = merge(&self.nearby, snapshot.nearby.clone());
        self.cursor.set(self.nearby.iter().map(|n| Item::Network(n.ssid.clone())).collect(), buttons);
        if arrived && let Some(first) = self.nearby.first() {
            self.cursor.focus(&Item::Network(first.ssid.clone()));
        }
        self.snapshot = Some(snapshot);
    }

    /// Nothing to show yet.
    pub fn waiting(&self) -> bool {
        self.snapshot.is_none()
    }

    /// Whether to speak of Wi-Fi: not before the first look, nor without a card.
    pub fn wifi(&self) -> bool {
        self.snapshot.as_ref().is_some_and(Snapshot::wifi)
    }

    pub fn online(&self) -> Option<bool> {
        self.snapshot.as_ref().map(Snapshot::online)
    }

    /// False when the key leads nowhere.
    pub fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        self.moved = true;
        if key != Key::Ok {
            let moved = self.cursor.press(key);
            self.note = if moved { Note::None } else { self.note };
            return moved;
        }
        match self.cursor.current() {
            Some(Item::Network(ssid)) => {
                let Some(network) = self.nearby.iter().find(|n| &n.ssid == ssid).cloned() else { return true };
                if network.security == Security::Unsupported {
                    self.note = Note::Unsupported;
                } else if network.known || network.connected {
                    cx.cmds.push(Cmd::Open(Box::new(ActionsPage::new(Target::Network(network)))));
                } else {
                    cx.cmds.push(Cmd::Open(Box::new(JoinPage::new(&network))));
                }
            }
            Some(Item::Other) => cx.cmds.push(Cmd::Open(Box::new(JoinPage::hidden()))),
            Some(Item::Save) => cx.cmds.push(Cmd::Open(Box::new(JoinPage::add()))),
            Some(Item::Advanced) => {
                let state = self.snapshot.as_ref().and_then(|s| s.state.as_ref().ok());
                let link = state.and_then(|s| s.active).unwrap_or(Link::Ethernet);
                cx.cmds.push(Cmd::Open(Box::new(AddressingPage::new(link))));
            }
            _ => {}
        }
        true
    }

    fn cards(&self, sheet: &mut Sheet) {
        let Some(Ok(state)) = self.snapshot.as_ref().map(|s| s.state.as_ref()) else { return };
        sheet.header(Head::Connection);
        if let Some(wifi) = &state.wifi {
            let connected = wifi.connected.as_ref();
            let (icon, sub) = connected.map_or((RowIcon::Wifi, Sub::NotConnected), |c| signal(c.signal));
            let name = connected.map(|c| String::from_utf8_lossy(&c.ssid).into_owned()).unwrap_or_default();
            let detail = wifi.ip.addresses.first().map(|a| a.0.to_string()).unwrap_or_default();
            let title = if connected.is_some() { Title::None } else { Title::Wifi };
            sheet.card(Row { icon, title, sub, text: name.into(), detail: detail.into(), check: connected.is_some(), ..row() }, None);
        }
        let cable = state.ethernet.as_ref();
        let sub = match cable {
            Some(e) if e.connected => Sub::Connected,
            Some(e) if e.plugged => Sub::NoLink,
            _ => Sub::Unplugged,
        };
        let detail = cable.and_then(|e| e.ip.addresses.first()).map(|a| a.0.to_string()).unwrap_or_default();
        let card = Row { icon: RowIcon::Ethernet, title: Title::Wired, sub, detail: detail.into(), ..row() };
        sheet.card(Row { check: sub == Sub::Connected, ..card }, None);
        sheet.gap();
    }

    /// `cards`: with the state of the links above the list, `rows` high.
    pub fn draw(&mut self, sheet: &mut Sheet, cards: bool, focused: bool, rows: usize) -> Note {
        if cards {
            self.cards(sheet);
        }
        if self.wifi() {
            self.networks(sheet, focused, rows);
        }
        match self.snapshot.as_ref().map(|s| s.state.as_ref()) {
            None => Note::Searching,
            Some(Err(e)) => notes::network(e),
            Some(Ok(s)) if s.wifi.as_ref().is_some_and(|w| !w.enabled) => Note::WifiOff,
            Some(Ok(_)) if self.sign_in_page => Note::SignInPage,
            Some(Ok(_)) => self.note,
        }
    }

    fn networks(&mut self, sheet: &mut Sheet, focused: bool, rows: usize) {
        sheet.header(Head::Nearby);
        let current = self.cursor.current().filter(|_| focused);
        let list = self.nearby.iter().map(|n| Row {
            icon: if n.away { RowIcon::Wifi } else { signal(n.signal).0 },
            text: String::from_utf8_lossy(&n.ssid).into_owned().into(),
            sub: match n.security {
                Security::Unsupported => Sub::Unsupported,
                _ if n.connected => Sub::Connected,
                _ if n.away => Sub::OutOfRange,
                _ if n.known => Sub::Saved,
                Security::Open => Sub::NoPassword,
                _ => Sub::None,
            },
            lock: !n.away && !matches!(n.security, Security::Open | Security::Unsupported),
            chevron: true,
            ..row()
        });
        let focus = self.nearby.iter().position(|n| current == Some(&Item::Network(n.ssid.clone())));
        sheet.list(list.collect(), focus, rows, &mut self.offset);
    }

    /// The buttons under the list.
    pub fn buttons(&self, sheet: &mut Sheet, buttons: &[(Item, Btn)], focused: bool) {
        let buttons: Vec<_> = buttons.iter().filter(|b| self.wifi() || !b.0.needs_wifi()).collect();
        let labels: Vec<Btn> = buttons.iter().map(|b| b.1).collect();
        let focus = buttons.iter().find(|b| focused && self.cursor.current() == Some(&b.0)).map(|b| b.1);
        sheet.buttons(&labels, focus);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(name: &str, signal: u8) -> Nearby {
        Nearby { ssid: name.into(), signal, security: Security::Open, known: false, connected: false, away: false }
    }

    #[test]
    fn a_saved_network_out_of_range_stays_last() {
        let away = |name| Nearby { known: true, away: true, ..network(name, 0) };
        let shown = merge(&[away("old")], vec![network("a", 90), away("old")]);
        assert_eq!(shown.iter().map(|n| n.ssid.as_slice()).collect::<Vec<_>>(), [b"a".as_slice(), b"old"]);
    }

    #[test]
    fn the_first_networks_take_the_focus_until_the_person_moved() {
        let found = |moved: bool| {
            let mut pane = NetworkPane::default();
            let update = |pane: &mut NetworkPane, nearby| {
                pane.update(Snapshot { state: Err(net::Error::Unavailable), nearby }, &[Item::Other]);
            };
            update(&mut pane, vec![]);
            pane.moved = moved;
            update(&mut pane, vec![network("a", 90), network("b", 80)]);
            pane.cursor.current().cloned()
        };
        assert!(found(false) == Some(Item::Network(b"a".to_vec())));
        assert!(found(true) == Some(Item::Other));
    }

    #[test]
    fn without_a_card_nothing_speaks_of_wifi() {
        let mut pane = NetworkPane::default();
        let cable = net::Ethernet { plugged: true, connected: true, ip: net::Ip::default() };
        let state = net::State { ethernet: Some(cable), wifi: None, active: Some(Link::Ethernet) };
        pane.update(Snapshot { state: Ok(state), nearby: vec![] }, &[Item::Other, Item::Save, Item::Advanced]);
        assert!(pane.cursor.current() == Some(&Item::Advanced) && !pane.cursor.press(Key::Right));
        let mut sheet = Sheet::new(1184.0);
        assert!(pane.draw(&mut sheet, true, true, 3) == Note::None);
        assert_eq!(sheet.rows.iter().map(|r| r.title).collect::<Vec<_>>(), [Title::None, Title::Wired], "the header, the cable");
        pane.buttons(&mut sheet, &[(Item::Other, Btn::OtherNetwork), (Item::Advanced, Btn::Advanced)], true);
        assert_eq!(sheet.buttons.iter().map(|b| b.label).collect::<Vec<_>>(), [Btn::Advanced]);
    }

    #[test]
    fn a_live_list_keeps_its_order_and_focus() {
        let mut pane = NetworkPane::default();
        let update = |pane: &mut NetworkPane, nearby| {
            pane.update(Snapshot { state: Err(net::Error::Unavailable), nearby }, &[Item::Other]);
        };
        update(&mut pane, vec![network("a", 90), network("b", 80), network("c", 70)]);
        pane.cursor.press(Key::Down);
        // Signals swap, one comes first in the scan, one is new.
        update(&mut pane, vec![network("d", 99), network("c", 95), network("b", 50), network("a", 10)]);
        let names: Vec<_> = pane.nearby.iter().map(|n| n.ssid.clone()).collect();
        assert_eq!(names, [b"a".to_vec(), b"b".to_vec(), b"c".to_vec(), b"d".to_vec()]);
        assert!(pane.cursor.current() == Some(&Item::Network(b"b".to_vec())));
        // The focused one leaves: the one that takes its place.
        update(&mut pane, vec![network("a", 90), network("c", 70)]);
        assert!(pane.cursor.current() == Some(&Item::Network(b"c".to_vec())));
    }
}
