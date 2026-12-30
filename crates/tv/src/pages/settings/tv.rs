use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use fliks_system::cec::Tuner;
use fliks_system::tvs::{Brand, Offer};

use super::Pane;
use crate::cursor::Cursor;
use crate::pages::{Cmd, Cx, TvAppsPage};
use crate::prefs::{Channels, Settings};
use crate::sheet::{Sheet, row};
use crate::{Btn, Note, Row, Sub, Title};

/// How long the TV is left on its channels to see whether they show.
const TRIAL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, PartialEq)]
enum Item {
    /// What the two below need, on a Fire TV.
    Debugging,
    TvChannels,
    TvHome,
    /// Those of a TV known only over HDMI.
    Channels,
    Apps,
    PauseWithTv,
    WakeTv,
    HomeTakesTv,
}

/// Without CEC the box hears nothing of the TV; its apps go by the network.
fn items(cec: bool, connected: bool) -> Vec<Item> {
    use Item::*;
    let all = [Debugging, TvChannels, TvHome, Apps, Channels, PauseWithTv, WakeTv, HomeTakesTv];
    all.into_iter().filter(|i| matches!(i, Debugging | TvChannels | Apps) || cec && !(connected && *i == Channels)).collect()
}

/// Shown, but of no use before a Fire TV is connected. `systems` are those of the TVs on the network.
fn waits(item: Item, settings: &Settings, systems: &[Brand]) -> bool {
    match item {
        Item::TvChannels | Item::TvHome => settings.fire_tv.tv.is_none(),
        // webOS and Tizen open their apps without debugging.
        Item::Apps => settings.tv(Offer::Apps).is_none() && !systems.is_empty() && systems.iter().all(|s| *s == Brand::Fire),
        _ => false,
    }
}

/// A way to the TV's channels being tried; nothing is stored until the viewer has seen them.
struct Trial {
    way: Tuner,
    tv: Option<u64>,
    /// When the TV comes back; `None` once the question is asked.
    until: Option<Instant>,
    yes: bool,
}

/// The way to try after this one.
fn after(way: Tuner) -> Option<Tuner> {
    Tuner::ALL.into_iter().skip_while(|w| *w != way).nth(1)
}

pub struct Tv {
    cursor: Cursor<Item>,
    trial: Option<Trial>,
    note: Note,
    offset: f32,
    /// Of the TVs found on the network; empty until the search ends.
    systems: Vec<Brand>,
    searched: bool,
}

impl Default for Tv {
    fn default() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(vec![Item::Debugging], Vec::new());
        Self { cursor, trial: None, note: Note::None, offset: 0.0, systems: Vec::new(), searched: false }
    }
}

impl Tv {
    /// Leaves the TV on its channels for a while, then takes it back even if this page is gone.
    fn attempt(&mut self, way: Option<Tuner>, cx: &mut Cx) {
        let Some(way) = way else {
            (self.trial, self.note) = (None, Note::NoChannels);
            return;
        };
        let tv = cx.screen.as_ref().and_then(fliks_screen::Screen::tv);
        (self.trial, self.note) = (Some(Trial { way, tv, until: Some(Instant::now() + TRIAL), yes: false }), Note::None);
        let cec = cx.cec.clone();
        let work = move || {
            let sent = cec.tuner(way);
            if sent {
                std::thread::sleep(TRIAL);
                cec.claim();
            }
            sent
        };
        super::run(cx, work, move |pane: &mut Self, cx, sent| match &mut pane.trial {
            Some(trial) if sent => trial.until = None,
            _ => pane.attempt(after(way), cx),
        });
    }

    fn trial_key(&mut self, key: Key, cx: &mut Cx) {
        let Some(trial) = self.trial.as_mut().filter(|t| t.until.is_none()) else { return };
        match key {
            Key::Left => trial.yes = false,
            Key::Right => trial.yes = true,
            Key::Ok if trial.yes => {
                cx.prefs.settings.channels = Some(Channels { tv: trial.tv, way: trial.way });
                cx.save_prefs();
                self.trial = None;
            }
            Key::Ok => {
                let next = after(trial.way);
                self.attempt(next, cx);
            }
            _ => {}
        }
    }
}

impl Pane for Tv {
    fn refresh(&mut self, _tick: u32, cx: &mut Cx) {
        if !std::mem::replace(&mut self.searched, true) && cx.prefs.settings.tv(Offer::Apps).is_none() {
            let sys = cx.sys.clone();
            super::run(
                cx,
                move || sys.find_tvs(Offer::Apps),
                |pane: &mut Self, _, found| {
                    pane.systems = found.into_iter().map(|tv| tv.brand).collect();
                },
            );
        }
        let settings = &cx.prefs.settings;
        let items = items(cx.sys.has_cec(), settings.fire_tv.tv.is_some());
        self.cursor.set(items.into_iter().filter(|i| !waits(*i, settings, &self.systems)).collect(), Vec::new());
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if self.trial.is_some() {
            self.trial_key(key, cx);
            return true;
        }
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        let Some(&item) = self.cursor.current() else { return true };
        let kept = cx.channels().is_some();
        let power = &mut cx.prefs.settings.power;
        let on = match item {
            Item::Apps => {
                cx.cmds.push(Cmd::Open(Box::<TvAppsPage>::default()));
                return true;
            }
            Item::Debugging => {
                cx.cmds.push(Cmd::Open(Box::new(TvAppsPage::debugging())));
                return true;
            }
            Item::TvChannels => {
                // Accepted before, for the channels already chosen.
                let known = !cx.prefs.settings.fire_tv.channels.is_empty();
                cx.cmds.push(if known { Cmd::Open(Box::new(TvAppsPage::channels())) } else { Cmd::AskImportChannels });
                return true;
            }
            // Off at once; on through a trial.
            Item::Channels if kept => {
                (cx.prefs.settings.channels, self.note) = (None, Note::None);
                cx.save_prefs();
                return true;
            }
            Item::Channels => {
                self.attempt(Some(Tuner::ALL[0]), cx);
                return true;
            }
            Item::PauseWithTv => &mut power.pause_with_tv,
            Item::WakeTv => &mut power.wake_tv,
            Item::HomeTakesTv => &mut power.home_takes_tv,
            Item::TvHome => &mut power.tv_home,
        };
        *on = !*on;
        cx.save_prefs();
        true
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let current = self.cursor.current().filter(|_| focused && self.trial.is_none());
        let power = cx.prefs.settings.power;
        let on = |title, on| Row { title, switch: true, on, ..row() };
        let fire = cx.prefs.settings.fire_tv.tv.as_ref();
        let items = items(cx.sys.has_cec(), fire.is_some());
        let name = fire.map_or("", |tv| tv.name.as_str());
        let rows = items.iter().map(|item| match item {
            Item::Debugging => Row { title: Title::TvDebugging, value_text: name.into(), chevron: true, ..row() },
            Item::Apps => Row { title: Title::TvApps, chevron: true, ..row() },
            Item::TvChannels => Row { title: Title::TvChannels, chevron: true, ..row() },
            Item::Channels => on(Title::Channels, cx.channels().is_some()),
            Item::PauseWithTv => on(Title::PauseWithTv, power.pause_with_tv),
            Item::WakeTv => on(Title::WakeTv, power.wake_tv),
            Item::HomeTakesTv => on(Title::HomeTakesTv, power.home_takes_tv),
            Item::TvHome => on(Title::TvHome, power.tv_home && fire.is_some()),
        });
        let rows = rows.zip(&items).map(|(row, item)| Row { dim: waits(*item, &cx.prefs.settings, &self.systems), ..row });
        let focus = items.iter().position(|i| current == Some(i));
        if self.trial.is_some() {
            sheet.fill_above_question(rows.collect(), focus, super::TOP, &mut self.offset);
        } else {
            sheet.fill(rows.collect(), focus, super::TOP, &mut self.offset);
        }
        if let Some(trial) = &self.trial {
            sheet.gap();
            if let Some(until) = trial.until {
                let left = until.saturating_duration_since(Instant::now()).as_secs().to_string();
                sheet.card(Row { title: Title::ChannelsTrial, sub: Sub::GoingBack, text: left.into(), ..row() }, None);
            } else {
                sheet.card(Row { title: Title::ChannelsSeen, ..row() }, None);
                let button = if trial.yes { Btn::Yes } else { Btn::No };
                sheet.buttons(&[Btn::No, Btn::Yes], focused.then_some(button));
            }
        }
        self.note
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_tv_offers_depends_on_how_it_is_known() {
        assert!(items(false, false) == [Item::Debugging, Item::TvChannels, Item::Apps]);
        assert!(items(true, false).len() == 8);
        assert!(!items(true, true).contains(&Item::Channels), "its guide is among its channels");
    }

    #[test]
    fn what_needs_debugging_is_passed_over_until_a_fire_tv_is_connected() {
        let mut cx = Cx::test();
        let mut pane = Tv::default();
        pane.refresh(0, &mut cx);
        assert!(!pane.cursor.list().iter().any(|i| matches!(i, Item::TvChannels | Item::TvHome)));
        let apps = |systems: &[Brand], settings: &Settings| waits(Item::Apps, settings, systems);
        let found: [&[Brand]; 3] = [&[], &[Brand::Lg, Brand::Fire], &[Brand::Fire]];
        assert_eq!(found.map(|systems| apps(systems, &cx.prefs.settings)), [false, false, true]);
        cx.prefs.settings.keep_tv(fliks_system::tvs::Tv { brand: Brand::Fire, ..Default::default() });
        assert!(!apps(&[Brand::Fire], &cx.prefs.settings));
        pane.refresh(0, &mut cx);
        assert!(pane.cursor.list().contains(&Item::TvChannels));
        // Reading them puts an app on the TV: asked once, before the first are chosen.
        pane.cursor.focus(&Item::TvChannels);
        pane.key(Key::Ok, &mut cx);
        cx.prefs.settings.fire_tv.channels = vec![Default::default()];
        pane.key(Key::Ok, &mut cx);
        assert!(matches!(cx.cmds.as_slice(), [Cmd::AskImportChannels, Cmd::Open(_)]));
    }

    #[test]
    fn the_channels_are_on_once_seen_and_off_at_once() {
        let mut cx = Cx::test();
        let mut pane = Tv::default();
        pane.refresh(0, &mut cx);
        pane.cursor.focus(&Item::Channels);
        let trial = |until| Some(Trial { way: Tuner::Named, tv: Some(7), until, yes: false });
        pane.trial = trial(Some(Instant::now() + TRIAL));
        pane.key(Key::Right, &mut cx);
        pane.key(Key::Ok, &mut cx);
        assert!(cx.channels().is_none(), "the TV is still away");
        pane.trial = trial(None);
        pane.key(Key::Right, &mut cx);
        pane.key(Key::Ok, &mut cx);
        assert!(pane.trial.is_none() && cx.channels() == Some(Tuner::Named));
        assert_eq!(cx.tv_tiles(Offer::Channels).first().map(|t| t.title.as_str()), Some("TV"));
        pane.key(Key::Ok, &mut cx);
        assert!(cx.channels().is_none() && cx.tv_tiles(Offer::Channels).is_empty());
    }

    #[test]
    fn the_question_of_the_trial_is_on_screen() {
        let mut cx = Cx::test();
        let mut pane = Tv { trial: Some(Trial { way: Tuner::Named, tv: None, until: None, yes: false }), ..Tv::default() };
        let mut sheet = Sheet::new(100.0);
        pane.draw(&mut sheet, true, &mut cx);
        // A button is 76 high.
        assert!(super::super::TOP + sheet.buttons_y() + 76.0 <= 1080.0);
    }

    #[test]
    fn every_way_to_the_channels_is_tried_once() {
        let tried: Vec<_> = std::iter::successors(Some(Tuner::ALL[0]), |&w| after(w)).collect();
        assert_eq!(tried, Tuner::ALL);
    }
}
