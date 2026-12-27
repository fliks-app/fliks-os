use fliks_core::focus::Key;
use fliks_system::updates::{Reason, State, Update, Why};
use fliks_system::{clock, fan, health};

use super::Pane;
use crate::cursor::Cursor;
use crate::pages::entry::EntryPage;
use crate::pages::{AboutPage, ChoicePage, Cmd, Cx, TextPage, choice};
use crate::prefs::LANGUAGES;
use crate::sheet::{Sheet, row};
use crate::{Board, Head, Note, Row, RowIcon, RowKind, Title};

#[derive(Clone, PartialEq)]
enum Item {
    Language,
    Zone,
    Name,
    Fan,
    CheckNow,
    UpdateNow,
    TryAgain,
    Automatic,
    Channel,
    About,
    Licences,
    Report,
    Reset,
    Standby,
    Restart,
}

/// What the open choice page is choosing.
#[derive(Default)]
enum Choosing {
    #[default]
    Nothing,
    Language,
    Region(Vec<String>),
    City(Vec<String>),
    Fan(Vec<u8>),
}

#[derive(Default)]
pub struct System {
    cursor: Cursor<Item>,
    choosing: Choosing,
    update: Update,
    weak_power: bool,
    /// Those that can take a fan.
    pins: Vec<u8>,
    fan: Option<u8>,
    /// Only a released image carries them.
    licences: bool,
    offset: f32,
}

fn items(update: &Update, fan: bool, licences: bool) -> Vec<Item> {
    use Item::*;
    let mut all = vec![Language, Zone, Name];
    if fan {
        all.push(Fan);
    }
    all.push(CheckNow);
    if matches!(update.state, State::Available | State::Ready) {
        all.push(UpdateNow);
    }
    if update.state == State::Failed(Reason::Install) {
        all.push(TryAgain);
    }
    all.extend([Automatic, Channel, About]);
    if licences {
        all.push(Licences);
    }
    all.extend([Report, Reset, Standby, Restart]);
    all
}

/// The words for a version that was gone back from.
fn undone(why: Option<Why>) -> Title {
    match why {
        Some(Why::App) => Title::UpdateBackApp,
        Some(Why::Storage) => Title::UpdateBackStorage,
        Some(Why::Network) => Title::UpdateBackNetwork,
        Some(Why::Source) => Title::UpdateBackSource,
        Some(Why::Server) => Title::UpdateBackServer,
        None => Title::UpdateInstallFailed,
    }
}

/// The state of the updates, as the words on the right of "Check now".
fn said(update: &Update, plays: bool) -> (Title, String) {
    let title = match update.state {
        State::Unknown | State::Current | State::Failed(Reason::Install) if update.went_back().is_some() => {
            undone(update.went_back().flatten())
        }
        State::Unknown => Title::None,
        State::Current => Title::UpToDate,
        State::Available => Title::UpdateAvailable,
        State::Checking => Title::UpdateChecking,
        State::Downloading(percent) => return (Title::None, format!("{percent} %")),
        State::Ready => Title::UpdateReady,
        // `fliks-update` does not restart the box over what plays.
        State::Installing if plays => Title::UpdateAfterPlayback,
        State::Installing => Title::UpdateInstalling,
        State::Failed(reason) => match reason {
            Reason::Refused => Title::UpdateRefused,
            Reason::NoSource | Reason::Unpublished => Title::UpdateNoSource,
            Reason::Install => Title::UpdateInstallFailed,
            Reason::ServerOld => Title::UpdateServerOld,
            Reason::ServerAway => Title::UpdateServerAway,
            Reason::SystemOld => Title::HostBoxOld,
            Reason::Space => Title::UpdateNoSpace,
            Reason::Download => Title::UpdateDownloadFailed,
            Reason::Damaged => Title::UpdateDamaged,
        },
    };
    (title, String::new())
}

fn languages(french: bool) -> Vec<Row> {
    LANGUAGES.map(|(code, name)| Row { text: name.into(), check: (code == "fr") == french, ..row() }).into()
}

/// No fan first, then every pin.
fn fans(pins: &[u8], current: Option<u8>) -> Vec<Row> {
    let none = Row { title: Title::NoFan, check: current.is_none(), ..row() };
    let pin = |&p: &u8| Row { text: format!("GPIO {p}").into(), check: current == Some(p), ..row() };
    std::iter::once(none).chain(pins.iter().map(pin)).collect()
}

/// The one drawn, from the name its device tree gives.
fn board(model: &str) -> Board {
    match model {
        m if m.starts_with("Raspberry Pi 3 Model B") => Board::Pi3,
        m if m.starts_with("Raspberry Pi 4 Model B") => Board::Pi4,
        _ => Board::Other,
    }
}

fn region(zone: &str) -> &str {
    zone.split_once('/').map_or(zone, |z| z.0)
}

fn named(names: &[String], current: &str) -> Vec<Row> {
    names.iter().map(|n| Row { text: n.replace('_', " ").into(), check: n == current, ..row() }).collect()
}

impl System {
    fn row(&self, item: &Item, cx: &Cx) -> Row {
        let plain = |title| Row { title, ..row() };
        match item {
            Item::Language => choice(Title::Language, &languages(cx.prefs.french())),
            Item::Zone => Row { title: Title::TimeZone, value_text: cx.prefs.time_zone().replace('_', " ").into(), chevron: true, ..row() },
            Item::Name => Row { icon: RowIcon::Name, title: Title::DeviceName, detail: cx.prefs.name().into(), chevron: true, ..row() },
            Item::Fan => choice(Title::Fan, &fans(&self.pins, self.fan)),
            Item::CheckNow => {
                let (value, text) = said(&self.update, cx.plays);
                Row { value, value_text: text.into(), ..plain(Title::CheckNow) }
            }
            Item::UpdateNow => Row { value: Title::BoxRestarts, ..plain(Title::UpdateNow) },
            Item::TryAgain => plain(Title::TryAgain),
            Item::Automatic => Row { switch: true, on: self.update.automatic, ..plain(Title::AutomaticUpdates) },
            Item::Channel => Row { switch: true, on: self.update.beta, ..plain(Title::Channel) },
            Item::About => Row { value_text: self.update.installed.as_str().into(), chevron: true, ..plain(Title::About) },
            Item::Licences => Row { chevron: true, ..plain(Title::Licences) },
            Item::Report => Row { chevron: true, ..plain(Title::Report) },
            Item::Reset => Row { chevron: true, ..plain(Title::Reset) },
            Item::Standby => plain(Title::SleepNow),
            Item::Restart => plain(Title::Restart),
        }
    }

    fn open(&mut self, choosing: Choosing, title: Title, rows: Vec<Row>, cx: &mut Cx) {
        self.choosing = choosing;
        cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(title, rows))));
    }
}

impl Pane for System {
    fn refresh(&mut self, _tick: u32, cx: &mut Cx) {
        self.update = cx.sys.updates().read();
        self.weak_power = health::weak_power();
        self.pins = cx.sys.fan().pins();
        self.fan = cx.sys.fan().pin();
        self.licences = TextPage::has_licences();
        self.cursor.set_back(items(&self.update, !self.pins.is_empty(), self.licences));
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        let Some(item) = self.cursor.current().cloned() else { return true };
        let updates = cx.sys.updates();
        let done = match item {
            Item::Language => {
                self.open(Choosing::Language, Title::Language, languages(cx.prefs.french()), cx);
                Ok(())
            }
            Item::Zone => {
                let current = cx.prefs.time_zone().to_string();
                let zones = clock::zones();
                let mut regions: Vec<String> = zones.iter().map(|z| region(z).to_string()).collect();
                regions.dedup();
                let rows = named(&regions, region(&current));
                self.open(Choosing::Region(regions), Title::TimeZone, rows, cx);
                Ok(())
            }
            Item::Name => {
                cx.cmds.push(Cmd::Open(Box::new(EntryPage::new(Title::DeviceName, cx.prefs.name()))));
                Ok(())
            }
            Item::Fan => {
                let page = ChoicePage::new(Title::Fan, fans(&self.pins, self.fan));
                let places = std::iter::once(0).chain(self.pins.iter().map(|&p| fan::place(p))).collect();
                self.choosing = Choosing::Fan(self.pins.clone());
                cx.cmds.push(Cmd::Open(Box::new(page.with_board(board(&cx.sys.fan().model()), places))));
                Ok(())
            }
            Item::CheckNow => updates.check(),
            Item::UpdateNow => updates.install_now(),
            Item::TryAgain => updates.retry(),
            Item::Automatic => updates.set_automatic(!self.update.automatic),
            Item::Channel => updates.set_beta(!self.update.beta),
            Item::About => {
                cx.cmds.push(Cmd::Open(Box::new(AboutPage::default())));
                Ok(())
            }
            Item::Licences => {
                cx.cmds.push(Cmd::Open(Box::new(TextPage::licences())));
                Ok(())
            }
            Item::Report => {
                cx.cmds.push(Cmd::Open(Box::new(TextPage::report())));
                Ok(())
            }
            Item::Reset => {
                cx.cmds.push(Cmd::AskReset);
                Ok(())
            }
            Item::Standby => {
                cx.cmds.push(Cmd::Standby);
                Ok(())
            }
            Item::Restart => {
                cx.cmds.push(Cmd::AskRestart);
                Ok(())
            }
        };
        if done.is_err() {
            cx.cmds.push(Cmd::ActionFailed);
        }
        self.refresh(0, cx);
        true
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let current = self.cursor.current().filter(|_| focused);
        if self.weak_power {
            sheet.card(Row { title: Title::WeakPower, ..row() }, None);
        }
        let mut rows = Vec::new();
        let mut focus = None;
        for item in items(&self.update, !self.pins.is_empty(), self.licences) {
            let head = match item {
                Item::Name => Some(Head::Device),
                Item::CheckNow => Some(Head::Updates),
                Item::About => Some(Head::Help),
                Item::Standby => Some(Head::Power),
                _ => None,
            };
            rows.extend(head.map(|head| Row { kind: RowKind::Header, head, ..row() }));
            if current == Some(&item) {
                focus = Some(rows.len());
            }
            rows.push(self.row(&item, cx));
        }
        sheet.fill(rows, focus, super::TOP, &mut self.offset);
        Note::None
    }

    fn entered(&mut self, text: String, cx: &mut Cx) {
        cx.prefs.settings.name = Some(text);
        cx.save_prefs();
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        match std::mem::take(&mut self.choosing) {
            Choosing::Language => {
                let Some((code, _)) = LANGUAGES.get(index) else { return };
                cx.prefs.settings.language = Some((*code).into());
                cx.prefs.apply_language();
                cx.save_prefs();
            }
            Choosing::Region(regions) => {
                let Some(chosen) = regions.get(index) else { return };
                let cities: Vec<String> = clock::zones().into_iter().filter(|z| region(z) == chosen).collect();
                let names: Vec<String> = cities.iter().map(|z| z.split_once('/').map_or(z.as_str(), |z| z.1).to_string()).collect();
                let current = cx.prefs.time_zone();
                let current = current.split_once('/').map_or(current, |z| z.1).to_string();
                let rows = named(&names, &current);
                self.open(Choosing::City(cities), Title::TimeZone, rows, cx);
            }
            Choosing::City(zones) => {
                let Some(zone) = zones.get(index) else { return };
                cx.prefs.settings.time_zone = Some(zone.clone());
                cx.save_prefs();
            }
            Choosing::Fan(pins) => {
                let pin = index.checked_sub(1).and_then(|i| pins.get(i)).copied();
                if cx.sys.fan().set(pin).is_err() {
                    cx.cmds.push(Cmd::ActionFailed);
                }
                self.refresh(0, cx);
            }
            Choosing::Nothing => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_that_went_back_says_why() {
        use fliks_system::updates::{Outcome, Tried};
        let tried = Some(Tried { version: "1.2.0".into(), outcome: Outcome::Returned(Some(Why::Network)) });
        for state in [State::Unknown, State::Current, State::Failed(Reason::Install)] {
            let update = Update { state, tried: tried.clone(), ..Update::default() };
            assert!(said(&update, false).0 == Title::UpdateBackNetwork);
        }
        // What is being done now comes first.
        let ready = Update { state: State::Ready, tried, ..Update::default() };
        assert!(said(&ready, false).0 == Title::UpdateReady);
    }

    #[test]
    fn the_licences_show_only_when_the_image_has_them() {
        assert!(items(&Update::default(), false, true).contains(&Item::Licences));
        assert!(!items(&Update::default(), false, false).contains(&Item::Licences));
    }

    #[test]
    fn the_first_choice_is_no_fan() {
        assert!(fans(&[4, 18], None)[0].check);
        let rows = fans(&[4, 18], Some(18));
        assert!(rows[2].check && !rows[0].check && rows[2].text == "GPIO 18");
    }

    #[test]
    fn an_update_held_by_what_plays_says_so() {
        let installing = Update { state: State::Installing, ..Update::default() };
        assert!(said(&installing, true).0 == Title::UpdateAfterPlayback);
        assert!(said(&installing, false).0 == Title::UpdateInstalling);
    }
}
