//! "TV apps" and "TV channels": connects a TV, then says which of them the home page shows. The apps are also the last step of the setup.
//! "Allow debugging" only connects a Fire TV, or lets go of it.

use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use fliks_core::focus::Key;
use fliks_system::tvs::{Brand, Offer, Problem, Tv, TvApp};
use slint::{Timer, TimerMode};

use super::list::{Head, ListView};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::first_start::Step;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Btn, Note, Row, RowIcon, Screen, Title, tiles};

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Tv(String),
    /// Every channel or app at once.
    All,
    App(String),
    Forget,
    /// Leaves the page; the setup step, with or without apps.
    Done,
}

#[derive(Default)]
pub struct TvAppsPage {
    offer: Offer,
    /// Only connects a Fire TV.
    debugging: bool,
    /// Those found, until one is connected.
    tvs: Vec<Tv>,
    searched: bool,
    searching: bool,
    /// The question is on the TV, as long as this page is there to hear the answer.
    asking: Option<Arc<()>>,
    /// What the connected TV has; `None` until it answers.
    apps: Option<Vec<TvApp>>,
    note: Note,
    cursor: Cursor<Item>,
    offset: f32,
    timer: Timer,
    view: ListView,
    /// The step of the first setup.
    setup: bool,
}

impl TvAppsPage {
    pub fn setup(tvs: Vec<Tv>) -> Self {
        Self { tvs, setup: true, ..Self::default() }
    }

    pub fn channels() -> Self {
        Self { offer: Offer::Channels, ..Self::default() }
    }

    pub fn debugging() -> Self {
        Self { debugging: true, ..Self::channels() }
    }

    fn search(&mut self, cx: &mut Cx) {
        if self.searching || self.asking.is_some() || cx.id != cx.top || cx.prefs.settings.tv(self.offer).is_some() {
            return;
        }
        self.searching = true;
        let (sys, offer) = (cx.sys.clone(), self.offer);
        cx.run(
            move || sys.find_tvs(offer),
            |page: &mut Self, cx, found: Vec<Tv>| {
                (page.searching, page.searched) = (false, true);
                page.found(found);
                page.place(cx);
            },
        );
    }

    /// Found ones keep their place: the focus never moves by itself.
    fn found(&mut self, found: Vec<Tv>) {
        for tv in found {
            match self.tvs.iter_mut().find(|t| t.id == tv.id) {
                Some(known) => *known = tv,
                None => self.tvs.push(tv),
            }
        }
    }

    /// What the TV is asked for: its apps are enough to know it lets the box in.
    fn asked_for(&self) -> Offer {
        if self.debugging { Offer::Apps } else { self.offer }
    }

    /// Asks the connected TV what it has.
    fn ask(&mut self, cx: &mut Cx) {
        let Some(tv) = cx.prefs.settings.tv(self.offer).cloned() else { return };
        let sys = cx.sys.clone();
        let offer = self.asked_for();
        let id = tv.id.clone();
        cx.run(move || sys.tv_apps(&tv, offer), move |page: &mut Self, cx, answer| page.answered(&id, cx, answer));
    }

    /// What `ask` hears of a TV disconnected or replaced since is dropped.
    fn answered(&mut self, id: &str, cx: &mut Cx, answer: Result<(Tv, Vec<TvApp>), Problem>) {
        if cx.prefs.settings.tv(self.offer).is_some_and(|tv| tv.id == id) {
            self.told(cx, answer);
        }
    }

    fn pair(&mut self, tv: Tv, cx: &mut Cx) {
        let offer = self.asked_for();
        let here = Arc::new(());
        let wanted = Arc::downgrade(&here);
        (self.asking, self.note) = (Some(here), if tv.brand == Brand::Fire { Note::AllowOnTv } else { Note::AcceptOnTv });
        let sys = cx.sys.clone();
        cx.run(move || sys.pair_tv(&tv, offer, &|| wanted.strong_count() > 0), Self::told);
    }

    fn told(&mut self, cx: &mut Cx, answer: Result<(Tv, Vec<TvApp>), Problem>) {
        let asked = self.asking.take().is_some();
        let settings = &mut cx.prefs.settings;
        self.note = match answer {
            Ok((tv, _)) if self.debugging => {
                if settings.tv(self.offer) != Some(&tv) {
                    settings.keep_tv(tv);
                    cx.save_prefs();
                }
                if asked {
                    cx.cmds.push(Cmd::Back);
                }
                self.apps = Some(Vec::new());
                Note::None
            }
            Ok((tv, apps)) => {
                let before = (settings.tv(self.offer).cloned(), settings.shown(self.offer).clone());
                settings.keep_tv(tv);
                let shown = settings.shown_mut(self.offer);
                // Those the TV no longer has would stay on the home page with no switch to take them off.
                shown.retain_mut(|s| {
                    // Its name there may have changed.
                    let now = apps.iter().find(|a| a.id == s.id);
                    now.iter().for_each(|a| (s.title, s.number) = (a.title.clone(), a.number.clone()));
                    let stays = now.is_some() || apps.is_empty();
                    if !stays {
                        tiles::forget(s);
                    }
                    stays
                });
                if before != (settings.tv(self.offer).cloned(), settings.shown(self.offer).clone()) {
                    cx.save_prefs();
                }
                self.apps = Some(apps);
                Note::None
            }
            Err(Problem::Refused) if asked => Note::RefusedOnTv,
            // Its key is worth nothing now: connected again, it finds the same choices.
            Err(Problem::Refused) => {
                settings.drop_tv(self.offer);
                cx.save_prefs();
                Note::None
            }
            Err(Problem::Unsupported) if self.offer == Offer::Channels && !self.debugging => Note::NoChannels,
            Err(Problem::Unsupported) => Note::TvUnsupported,
            Err(Problem::Closed) => Note::TvClosed,
            Err(_) => Note::TvAway,
        };
        self.place(cx);
    }

    fn toggle(&mut self, id: &str, cx: &mut Cx) {
        let shown = cx.prefs.settings.shown_mut(self.offer);
        if let Some(at) = shown.iter().position(|a| a.id == id) {
            tiles::forget(&shown.remove(at));
            cx.save_prefs();
        } else {
            self.add(|a| a.id == id, cx);
        }
        // Without the TV's list, the rows are those shown.
        self.place(cx);
    }

    fn all_shown(&self, cx: &Cx) -> bool {
        self.apps.as_ref().is_some_and(|apps| apps.len() == cx.prefs.settings.shown(self.offer).len())
    }

    fn toggle_all(&mut self, cx: &mut Cx) {
        if self.all_shown(cx) {
            std::mem::take(cx.prefs.settings.shown_mut(self.offer)).iter().for_each(tiles::forget);
            cx.save_prefs();
        } else {
            self.add(|_| true, cx);
        }
    }

    /// Shows those `wanted` that are not there yet, then their icons as they come.
    fn add(&mut self, wanted: impl Fn(&TvApp) -> bool, cx: &mut Cx) {
        let (Some(tv), Some(apps)) = (cx.prefs.settings.tv(self.offer).cloned(), &self.apps) else { return };
        let shown = cx.prefs.settings.shown_mut(self.offer);
        let new: Vec<_> = apps.iter().filter(|a| wanted(a) && shown.iter().all(|s| s.id != a.id)).cloned().collect();
        shown.extend(new.iter().cloned());
        if self.offer == Offer::Channels {
            shown.sort_by_key(|c| apps.iter().position(|a| a.id == c.id));
        } else {
            let (sys, (kept, pictures)) = (cx.sys.clone(), channel());
            // One at a time: each is a program the TV starts.
            thread::spawn(move || {
                for app in new {
                    if sys.tv_icon(&tv, &app).is_some_and(|icon| tiles::keep(&app, &icon).is_ok()) {
                        let _ = kept.send(tiles::url(&app));
                    }
                }
            });
            cx.forward(pictures, |_: &mut Self, cx, picture: String| cx.images.changed(&picture));
        }
        cx.save_prefs();
    }

    /// While the TV does not answer, those already chosen.
    fn listed<'a>(&'a self, cx: &'a Cx) -> &'a [TvApp] {
        self.apps.as_ref().unwrap_or(cx.prefs.settings.shown(self.offer))
    }

    fn place(&mut self, cx: &Cx) {
        let (list, buttons) = if self.debugging && cx.prefs.settings.tv(self.offer).is_some() {
            (Vec::new(), vec![Item::Forget])
        } else if cx.prefs.settings.tv(self.offer).is_some() {
            let forget = (!self.setup && self.forgets(cx)).then_some(Item::Forget);
            let all = (!self.listed(cx).is_empty()).then_some(Item::All);
            (
                all.into_iter().chain(self.listed(cx).iter().map(|a| Item::App(a.id.clone()))).collect(),
                [Item::Done].into_iter().chain(forget).collect(),
            )
        } else {
            let later = self.setup.then_some(Item::Done);
            (self.tvs.iter().map(|t| Item::Tv(t.id.clone())).chain(later).collect(), Vec::new())
        };
        let empty = self.cursor.list().is_empty();
        self.cursor.set(list, buttons);
        // Only the buttons were there to focus.
        if let Some(first) = self.cursor.list().first().filter(|_| empty).cloned() {
            self.cursor.focus(&first);
        }
    }

    /// A Fire TV is let go of in one place, for its apps and its channels.
    fn forgets(&self, cx: &Cx) -> bool {
        cx.prefs.settings.tv(self.offer).is_some_and(|tv| self.debugging || tv.brand != Brand::Fire)
    }

    fn forget(&mut self, cx: &mut Cx) {
        let settings = &mut cx.prefs.settings;
        settings.drop_tv(self.offer);
        for offer in [Offer::Apps, Offer::Channels] {
            if offer == self.offer || settings.tv(offer).is_none() {
                std::mem::take(settings.shown_mut(offer)).iter().for_each(tiles::forget);
            }
        }
        cx.save_prefs();
        let (timer, view) = (std::mem::take(&mut self.timer), std::mem::take(&mut self.view));
        *self = Self { offer: self.offer, debugging: self.debugging, timer, view, ..Self::default() };
        self.place(cx);
        self.ask(cx);
        self.search(cx);
    }

    fn rows(&self, cx: &Cx) -> Vec<Row> {
        let settings = &cx.prefs.settings;
        if settings.tv(self.offer).is_some() {
            if self.debugging {
                return Vec::new();
            }
            let on = |a: &TvApp| settings.shown(self.offer).iter().any(|s| s.id == a.id);
            let all = Row { title: Title::SelectAll, switch: true, on: self.all_shown(cx), apart: true, ..row() };
            let all = (!self.listed(cx).is_empty()).then_some(all);
            let apps = self.listed(cx).iter().map(|a| Row { text: a.title.as_str().into(), switch: true, on: on(a), ..row() });
            return all.into_iter().chain(apps).collect();
        }
        let tv = |t: &Tv| Row { icon: RowIcon::Screen, text: t.name.as_str().into(), chevron: true, ..row() };
        let later = self.setup.then(|| Row { title: Title::Later, ..row() });
        self.tvs.iter().map(tv).chain(later).collect()
    }
}

impl TvAppsPage {
    fn render_setup(&mut self, window: &AppWindow, paired: Option<String>, rows: Vec<Row>, focus: Option<usize>, button: Option<Btn>) {
        let asking = self.asking.is_some();
        let mut sheet = Sheet::new(ListView::SETUP);
        if !asking {
            sheet.list(rows, focus, 5, &mut self.offset);
        }
        if paired.is_some() {
            sheet.gap();
            sheet.buttons(&[Btn::Done], button);
        }
        let title = if paired.is_some() {
            Title::PickTvApps
        } else if asking {
            Title::AcceptOnTv
        } else {
            Title::AddTvApps
        };
        let note = if asking { Note::None } else { self.note };
        let waiting = asking || paired.is_some() && self.apps.is_none() && note == Note::None;
        self.view.draw(window, Head { title, note, waiting, setup: true, ..Head::default() }, sheet);
    }
}

impl Page for TvAppsPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, cx: &mut Cx) {
        self.place(cx);
        self.ask(cx);
        self.search(cx);
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_millis(500), Self::search);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match (key, self.cursor.current().cloned()) {
            (Key::Back, _) | (Key::Ok, Some(Item::Done)) if self.setup => cx.cmds.push(Cmd::Next(Step::TvApps)),
            (Key::Back, _) | (Key::Ok, Some(Item::Done)) => cx.cmds.push(Cmd::Back),
            _ if self.asking.is_some() => {}
            (Key::Ok, Some(Item::Tv(id))) => {
                if let Some(tv) = self.tvs.iter().find(|t| t.id == id).cloned() {
                    self.pair(tv, cx);
                }
            }
            (Key::Ok, Some(Item::All)) => self.toggle_all(cx),
            (Key::Ok, Some(Item::App(id))) => self.toggle(&id, cx),
            (Key::Ok, Some(Item::Forget)) => self.forget(cx),
            _ => drop(self.cursor.press(key)),
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let paired = cx.prefs.settings.tv(self.offer).map(|t| t.name.clone());
        let current = self.cursor.current().filter(|_| cx.focused);
        let button = match current {
            Some(Item::Done) => Some(Btn::Done),
            Some(Item::Forget) => Some(Btn::DisconnectTv),
            _ => None,
        };
        let focus = current.and_then(|c| self.cursor.list().iter().position(|i| i == c));
        let rows = self.rows(cx);
        let nothing = rows.is_empty() && paired.is_none() && self.searched;
        let waiting = self.note == Note::None && if paired.is_some() { self.apps.is_none() } else { rows.is_empty() && !nothing };
        if self.setup {
            return self.render_setup(window, paired, rows, focus, button);
        }
        let mut sheet = Sheet::new(ListView::WIDTH);
        if paired.is_none() {
            sheet.fill(rows, focus, ListView::TOP, &mut self.offset);
        } else {
            sheet.fill_above_buttons(rows, focus, ListView::TOP, &mut self.offset);
            sheet.gap();
            let buttons = [(Btn::Done, !self.debugging), (Btn::DisconnectTv, self.forgets(cx))];
            sheet.buttons(&buttons.into_iter().filter_map(|(b, there)| there.then_some(b)).collect::<Vec<_>>(), button);
        }
        let note = if self.note == Note::None && nothing {
            if self.offer == Offer::Channels { Note::NoFireTv } else { Note::NoTv }
        } else {
            self.note
        };
        let subtitle = paired.unwrap_or_default();
        let title = match self.offer {
            _ if self.debugging => Title::TvDebugging,
            Offer::Channels => Title::TvChannels,
            Offer::Apps => Title::TvApps,
        };
        let head = Head { title, subtitle: &subtitle, note, waiting, empty: nothing, ..Head::default() };
        self.view.draw(window, head, sheet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_channel_is_chosen_at_once_then_none() {
        let mut cx = Cx::test();
        cx.prefs.settings.keep_tv(Tv { brand: Brand::Fire, ..Tv::default() });
        let channel = |id: &str| TvApp { id: id.into(), ..TvApp::default() };
        let mut page = TvAppsPage { apps: Some(vec![channel("channel/1"), channel("channel/2")]), ..TvAppsPage::channels() };
        // Nothing but the button is there until the TV answers.
        let mut waiting = TvAppsPage::channels();
        waiting.place(&cx);
        assert_eq!(waiting.cursor.current(), Some(&Item::Done));
        waiting.apps = page.apps.clone();
        waiting.place(&cx);
        assert_eq!(waiting.cursor.current(), Some(&Item::All));
        page.place(&cx);
        let shown = |cx: &Cx| cx.prefs.settings.fire_tv.channels.len();
        page.toggle("channel/2", &mut cx);
        page.key(Key::Ok, &mut cx);
        assert_eq!((shown(&cx), page.rows(&cx)[0].on), (2, true));
        page.key(Key::Ok, &mut cx);
        assert_eq!((shown(&cx), page.rows(&cx)[0].on), (0, false));
    }

    #[test]
    fn a_chosen_channel_takes_its_name_from_the_tv_and_goes_with_it() {
        let mut cx = Cx::test();
        let channel = |id: &str, title: &str| TvApp { id: id.into(), title: title.into(), ..TvApp::default() };
        cx.prefs.settings.fire_tv.channels = vec![channel("channel/3", "France 3"), channel("channel/9", "W9")];
        let now = TvApp { number: "3".into(), ..channel("channel/3", "F3 Paris") };
        let tv = Tv { brand: Brand::Fire, ..Tv::default() };
        TvAppsPage::channels().told(&mut cx, Ok((tv, vec![now.clone(), channel("channel/4", "France 4")])));
        assert_eq!(cx.prefs.settings.fire_tv.channels, [now]);
    }

    #[test]
    fn every_app_is_chosen_at_once_after_those_already_there() {
        let mut cx = Cx::test();
        cx.prefs.settings.keep_tv(Tv { brand: Brand::Lg, ..Tv::default() });
        let app = |id: &str| TvApp { id: id.into(), ..TvApp::default() };
        let mut page = TvAppsPage { apps: Some(vec![app("test-a"), app("test-b"), app("test-c")]), ..TvAppsPage::default() };
        page.place(&cx);
        let shown = |cx: &Cx| cx.prefs.settings.tv_apps.shown.iter().map(|a| a.id.clone()).collect::<Vec<_>>();
        page.toggle("test-b", &mut cx);
        page.toggle_all(&mut cx);
        assert_eq!((shown(&cx), page.rows(&cx)[0].on), (vec!["test-b".into(), "test-a".into(), "test-c".into()], true));
        page.toggle_all(&mut cx);
        assert!(shown(&cx).is_empty());
        page.cursor.focus(&Item::Done);
        page.key(Key::Ok, &mut cx);
        assert!(matches!(cx.cmds.as_slice(), [Cmd::Back]));
    }

    #[test]
    fn a_fire_tv_accepted_once_gives_all_it_has_until_let_go() {
        let mut cx = Cx::test();
        let fire = Tv { brand: Brand::Fire, id: "fire".into(), ..Tv::default() };
        let mut page = TvAppsPage { asking: Some(Arc::new(())), ..TvAppsPage::debugging() };
        cx.prefs.settings.fire_tv.channels = vec![TvApp::default()];
        // Its channels would take an app put on the TV, and it may have none.
        assert_eq!((page.asked_for(), TvAppsPage::channels().asked_for()), (Offer::Apps, Offer::Channels));
        page.told(&mut cx, Ok((fire.clone(), vec![TvApp { id: "test-a".into(), ..TvApp::default() }])));
        assert!(matches!(cx.cmds.as_slice(), [Cmd::Back]) && cx.prefs.settings.fire_tv.channels.len() == 1);
        assert!([Offer::Apps, Offer::Channels].into_iter().all(|offer| cx.prefs.settings.tv(offer) == Some(&fire)));
        assert!(!TvAppsPage::channels().forgets(&cx) && page.forgets(&cx));
        cx.prefs.settings.tv_apps.shown = vec![TvApp::default()];
        cx.prefs.settings.fire_tv.channels = vec![TvApp::default()];
        // An LG keeps its apps when the Fire TV goes.
        cx.prefs.settings.keep_tv(Tv { brand: Brand::Lg, ..Tv::default() });
        page.forget(&mut cx);
        let settings = &cx.prefs.settings;
        assert_eq!((settings.fire_tv.tv.is_none(), settings.fire_tv.channels.len(), settings.tv_apps.shown.len()), (true, 0, 1));
    }

    #[test]
    fn the_cursor_follows_the_rows_while_the_tv_is_away() {
        let mut cx = Cx::test();
        cx.prefs.settings.keep_tv(Tv { brand: Brand::Lg, ..Tv::default() });
        let app = |id: &str| TvApp { id: id.into(), ..TvApp::default() };
        cx.prefs.settings.tv_apps.shown = vec![app("test-a"), app("test-b")];
        let mut page = TvAppsPage::default();
        page.place(&cx);
        page.cursor.focus(&Item::App("test-a".into()));
        page.key(Key::Ok, &mut cx);
        assert_eq!(page.cursor.current(), Some(&Item::App("test-b".into())));
    }

    #[test]
    fn an_answer_after_a_disconnect_does_not_bring_the_tv_back() {
        let mut cx = Cx::test();
        let fire = Tv { brand: Brand::Fire, id: "fire".into(), ..Tv::default() };
        let mut page = TvAppsPage::debugging();
        page.answered("fire", &mut cx, Ok((fire.clone(), Vec::new())));
        assert!(cx.prefs.settings.fire_tv.tv.is_none());
        let other = Tv { id: "other".into(), ..fire.clone() };
        cx.prefs.settings.keep_tv(other.clone());
        page.answered("fire", &mut cx, Ok((fire, Vec::new())));
        assert_eq!(cx.prefs.settings.fire_tv.tv, Some(other));
    }

    #[test]
    fn a_tv_found_again_keeps_its_place_and_takes_its_new_address() {
        let tv = |id: &str, address: &str| Tv { id: id.into(), address: address.into(), ..Tv::default() };
        let mut page = TvAppsPage::default();
        page.found(vec![tv("a", "192.0.2.1"), tv("b", "192.0.2.2")]);
        page.found(vec![tv("b", "192.0.2.3")]);
        assert_eq!(page.tvs, [tv("a", "192.0.2.1"), tv("b", "192.0.2.3")]);
    }
}
