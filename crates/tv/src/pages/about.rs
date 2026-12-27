//! What this box is: its name, hardware, versions and health.

use std::net::Ipv4Addr;

use fliks_core::focus::Key;
use fliks_system::{hardware, health};

use super::list::{Head as PageHead, ListView};
use super::text::since;
use super::{Cmd, Cx, Page, TextPage};
use crate::sheet::{Sheet, row};
use crate::system::System;
use crate::{AppWindow, Head, Row, RowKind, Screen, Title};

/// Rows on screen.
const SHOWN: usize = 6;

#[derive(Default)]
pub struct AboutPage {
    addresses: String,
    /// What does not change while the page is open.
    hardware: Vec<(Title, String)>,
    at: usize,
    offset: f32,
    view: ListView,
}

fn addresses(sys: &dyn System) -> String {
    let Ok(state) = sys.network() else { return String::new() };
    let wired = state.ethernet.into_iter().flat_map(|e| e.ip.addresses);
    let wireless = state.wifi.into_iter().flat_map(|w| w.ip.addresses);
    wired.chain(wireless).map(|(a, _): (Ipv4Addr, u8)| a.to_string()).collect::<Vec<_>>().join(", ")
}

fn hardware(french: bool) -> Vec<(Title, String)> {
    let unit = if french { "Go" } else { "GB" };
    let free = |(free, all)| if french { format!("{free} {unit} libres sur {all}") } else { format!("{free} {unit} free of {all}") };
    let all = [
        (Title::Model, hardware::model()),
        (Title::Processor, hardware::processor()),
        (Title::Memory, hardware::memory().map(|gigabytes| format!("{gigabytes} {unit}"))),
        (Title::Storage, hardware::storage().map(free)),
    ];
    all.into_iter().filter_map(|(title, text)| Some((title, text?))).collect()
}

impl AboutPage {
    fn rows(&self, cx: &Cx) -> Vec<Row> {
        let line = |title, text: String| Row { title, value_text: text.into(), ..row() };
        let header = |head| Row { kind: RowKind::Header, head, ..row() };
        let warning = |title| Row { title, ..row() };
        let mut rows = vec![header(Head::Device), line(Title::DeviceName, cx.prefs.name().into())];
        if !self.addresses.is_empty() {
            rows.push(line(Title::IpAddress, self.addresses.clone()));
        }
        rows.extend(health::uptime().map(|up| line(Title::Uptime, since(cx.prefs.french(), up))));
        rows.push(header(Head::Hardware));
        rows.extend(self.hardware.iter().map(|(title, text)| line(*title, text.clone())));
        rows.extend(health::temperature().map(|degrees| line(Title::Temperature, format!("{degrees} °C"))));
        rows.extend(health::weak_power().then(|| warning(Title::WeakPower)));
        rows.extend(match health::card() {
            health::Card::Worn => Some(warning(Title::CardWorn)),
            health::Card::ReadOnly => Some(warning(Title::CardReadOnly)),
            health::Card::Ok => None,
        });
        rows.push(header(Head::Software));
        rows.push(line(Title::SystemVersion, cx.sys.updates().read().installed));
        rows.push(line(Title::AppVersion, env!("CARGO_PKG_VERSION").into()));
        rows.extend(hardware::kernel().map(|kernel| line(Title::Kernel, kernel)));
        rows.push(Row { title: Title::Leaves, chevron: true, ..row() });
        rows
    }
}

/// The places of the rows that take the focus.
fn stops(rows: &[Row]) -> Vec<usize> {
    (0..rows.len()).filter(|&i| rows[i].kind != RowKind::Header).collect()
}

impl Page for AboutPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, cx: &mut Cx) {
        let (sys, french) = (cx.sys.clone(), cx.prefs.french());
        cx.run(
            move || (addresses(sys.as_ref()), hardware(french)),
            |page: &mut Self, _, (addresses, hardware)| (page.addresses, page.hardware) = (addresses, hardware),
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let last = stops(&self.rows(cx)).len() - 1;
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Up => self.at = self.at.saturating_sub(1),
            Key::Down => self.at = (self.at + 1).min(last),
            // Only the last row leads somewhere.
            Key::Ok if self.at >= last => cx.cmds.push(Cmd::Open(Box::new(TextPage::leaves()))),
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let rows = self.rows(cx);
        let stops = stops(&rows);
        self.at = self.at.min(stops.len() - 1);
        let mut sheet = Sheet::new(ListView::WIDTH);
        sheet.list(rows, cx.focused.then(|| stops[self.at]), SHOWN, &mut self.offset);
        self.view.draw(window, PageHead { title: Title::About, ..PageHead::default() }, sheet);
    }
}
