use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use fliks_system::cec::Tuner;

use super::Pane;
use crate::cursor::Cursor;
use crate::pages::{Cmd, Cx, TvAppsPage};
use crate::prefs::Channels;
use crate::sheet::{Sheet, row};
use crate::{Btn, Note, Row, Sub, Title};

/// How long the TV is left on its channels to see whether they show.
const TRIAL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Apps,
    Channels,
    PauseWithTv,
    WakeTv,
    HomeTakesTv,
}

/// Without CEC the box hears nothing of the TV; its apps go by the network.
fn items(cec: bool) -> Vec<Item> {
    use Item::*;
    if cec { vec![Apps, Channels, PauseWithTv, WakeTv, HomeTakesTv] } else { vec![Apps] }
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
}

impl Default for Tv {
    fn default() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(items(true), Vec::new());
        Self { cursor, trial: None, note: Note::None, offset: 0.0 }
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
        self.cursor.set(items(cx.sys.has_cec()), Vec::new());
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
        };
        *on = !*on;
        cx.save_prefs();
        true
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let current = self.cursor.current().filter(|_| focused && self.trial.is_none());
        let power = cx.prefs.settings.power;
        let on = |title, on| Row { title, switch: true, on, ..row() };
        let items = self.cursor.list();
        let rows = items.iter().map(|item| match item {
            Item::Apps => Row { title: Title::TvApps, chevron: true, ..row() },
            Item::Channels => on(Title::Channels, cx.channels().is_some()),
            Item::PauseWithTv => on(Title::PauseWithTv, power.pause_with_tv),
            Item::WakeTv => on(Title::WakeTv, power.wake_tv),
            Item::HomeTakesTv => on(Title::HomeTakesTv, power.home_takes_tv),
        });
        let focus = items.iter().position(|i| current == Some(i));
        sheet.fill(rows.collect(), focus, super::TOP, &mut self.offset);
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
    fn without_cec_only_the_apps_of_the_tv_are_left() {
        assert!(items(false) == [Item::Apps]);
        assert!(items(true).len() == 5);
    }

    #[test]
    fn the_channels_are_on_once_seen_and_off_at_once() {
        let mut cx = Cx::test();
        let mut pane = Tv::default();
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
        assert_eq!(cx.tv_tiles().first().map(|t| t.title.as_str()), Some("TV"));
        pane.key(Key::Ok, &mut cx);
        assert!(cx.channels().is_none() && cx.tv_tiles().is_empty());
    }

    #[test]
    fn every_way_to_the_channels_is_tried_once() {
        let tried: Vec<_> = std::iter::successors(Some(Tuner::ALL[0]), |&w| after(w)).collect();
        assert_eq!(tried, Tuner::ALL);
    }
}
