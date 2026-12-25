//! What this box is: versions, name, addresses, health.

use std::net::Ipv4Addr;

use fliks_core::focus::Key;
use fliks_system::health;

use super::list::{Head, ListView};
use super::{Cmd, Cx, Page, TextPage};
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Btn, Row, Screen, Title};

#[derive(Default)]
pub struct AboutPage {
    addresses: String,
    view: ListView,
}

impl Page for AboutPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, cx: &mut Cx) {
        let sys = cx.sys.clone();
        cx.run(
            move || {
                let Ok(state) = sys.network() else { return String::new() };
                let wired = state.ethernet.into_iter().flat_map(|e| e.ip.addresses);
                let wireless = state.wifi.into_iter().flat_map(|w| w.ip.addresses);
                wired.chain(wireless).map(|(a, _): (Ipv4Addr, u8)| a.to_string()).collect::<Vec<_>>().join(", ")
            },
            |page: &mut Self, _, addresses| page.addresses = addresses,
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Ok => cx.cmds.push(Cmd::Open(Box::new(TextPage::leaves()))),
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let mut sheet = Sheet::new(ListView::WIDTH);
        let card = |title, text: String| Row { title, value_text: text.into(), ..row() };
        // Two to a line, for the button under them to stay on screen.
        let temperature = health::temperature();
        sheet.card(card(Title::DeviceName, cx.prefs.name().into()), temperature.map(|_| 0));
        if let Some(degrees) = temperature {
            sheet.card(card(Title::Temperature, format!("{degrees} °C")), Some(1));
        }
        sheet.card(card(Title::SystemVersion, cx.sys.updates().read().installed), Some(0));
        sheet.card(card(Title::AppVersion, env!("CARGO_PKG_VERSION").into()), Some(1));
        sheet.card(card(Title::Address, self.addresses.clone()), None);
        if health::weak_power() {
            sheet.card(Row { title: Title::WeakPower, ..row() }, None);
        }
        match health::card() {
            health::Card::Worn => sheet.card(Row { title: Title::CardWorn, ..row() }, None),
            health::Card::ReadOnly => sheet.card(Row { title: Title::CardReadOnly, ..row() }, None),
            health::Card::Ok => {}
        }
        sheet.card(Row { title: Title::ServerSees, ..row() }, None);
        sheet.buttons(&[Btn::Leaves], cx.focused.then_some(Btn::Leaves));
        self.view.draw(window, Head { title: Title::About, ..Head::default() }, sheet);
    }
}
