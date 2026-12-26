//! "TV apps": connects a TV, then says which of its apps the home page shows. Also the last step of the setup.

use std::sync::Arc;
use std::time::Duration;

use fliks_core::focus::Key;
use fliks_system::tvs::{Problem, Tv, TvApp};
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
    App(String),
    Forget,
    /// Leaves the setup step, with or without apps.
    Done,
}

#[derive(Default)]
pub struct TvAppsPage {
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

    fn search(&mut self, cx: &mut Cx) {
        if self.searching || self.asking.is_some() || cx.id != cx.top || cx.prefs.settings.tv_apps.tv.is_some() {
            return;
        }
        self.searching = true;
        let sys = cx.sys.clone();
        cx.run(
            move || sys.find_tvs(),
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

    /// Asks the connected TV what it has.
    fn ask(&mut self, cx: &mut Cx) {
        let Some(tv) = cx.prefs.settings.tv_apps.tv.clone() else { return };
        let sys = cx.sys.clone();
        cx.run(move || sys.tv_apps(&tv), Self::told);
    }

    fn pair(&mut self, tv: Tv, cx: &mut Cx) {
        let here = Arc::new(());
        let wanted = Arc::downgrade(&here);
        (self.asking, self.note) = (Some(here), Note::AcceptOnTv);
        let sys = cx.sys.clone();
        cx.run(move || sys.pair_tv(&tv, &|| wanted.strong_count() > 0), Self::told);
    }

    fn told(&mut self, cx: &mut Cx, answer: Result<(Tv, Vec<TvApp>), Problem>) {
        let asked = self.asking.take().is_some();
        let kept = &mut cx.prefs.settings.tv_apps;
        self.note = match answer {
            Ok((tv, apps)) => {
                let before = (kept.tv.replace(tv), kept.shown.len());
                // Those the TV no longer has would stay on the home page with no switch to take them off.
                let (stay, gone): (Vec<_>, Vec<_>) =
                    std::mem::take(&mut kept.shown).into_iter().partition(|s| apps.is_empty() || apps.iter().any(|a| a.id == s.id));
                kept.shown = stay;
                gone.iter().for_each(tiles::forget);
                if before != (kept.tv.clone(), kept.shown.len()) {
                    cx.save_prefs();
                }
                self.apps = Some(apps);
                Note::None
            }
            Err(Problem::Refused) if asked => Note::RefusedOnTv,
            // Its key is worth nothing now: connected again, it finds the same choices.
            Err(Problem::Refused) => {
                kept.tv = None;
                cx.save_prefs();
                Note::None
            }
            Err(Problem::Unsupported) => Note::TvUnsupported,
            Err(_) => Note::TvAway,
        };
        self.place(cx);
    }

    fn toggle(&mut self, id: &str, cx: &mut Cx) {
        let kept = &mut cx.prefs.settings.tv_apps;
        if let Some(at) = kept.shown.iter().position(|a| a.id == id) {
            tiles::forget(&kept.shown.remove(at));
        } else {
            let (Some(tv), Some(app)) = (kept.tv.clone(), self.apps.iter().flatten().find(|a| a.id == id).cloned()) else { return };
            kept.shown.push(app.clone());
            let sys = cx.sys.clone();
            cx.run(
                move || sys.tv_icon(&tv, &app).is_some_and(|icon| tiles::keep(&app, &icon).is_ok()),
                |_: &mut Self, cx, _| cx.images.retry_failed(),
            );
        }
        cx.save_prefs();
    }

    /// While the TV does not answer, those already chosen.
    fn listed<'a>(&'a self, cx: &'a Cx) -> &'a [TvApp] {
        self.apps.as_ref().unwrap_or(&cx.prefs.settings.tv_apps.shown)
    }

    fn place(&mut self, cx: &Cx) {
        let (list, buttons) = if cx.prefs.settings.tv_apps.tv.is_some() {
            let button = if self.setup { Item::Done } else { Item::Forget };
            (self.listed(cx).iter().map(|a| Item::App(a.id.clone())).collect(), vec![button])
        } else {
            let later = self.setup.then_some(Item::Done);
            (self.tvs.iter().map(|t| Item::Tv(t.id.clone())).chain(later).collect(), Vec::new())
        };
        self.cursor.set(list, buttons);
    }

    fn rows(&self, cx: &Cx) -> Vec<Row> {
        let kept = &cx.prefs.settings.tv_apps;
        if kept.tv.is_some() {
            let on = |a: &TvApp| kept.shown.iter().any(|s| s.id == a.id);
            return self.listed(cx).iter().map(|a| Row { text: a.title.as_str().into(), switch: true, on: on(a), ..row() }).collect();
        }
        let tv = |t: &Tv| Row { icon: RowIcon::Screen, text: t.name.as_str().into(), chevron: true, ..row() };
        let later = self.setup.then(|| Row { title: Title::Later, ..row() });
        self.tvs.iter().map(tv).chain(later).collect()
    }
}

impl TvAppsPage {
    fn render_setup(&mut self, window: &AppWindow, paired: Option<String>, rows: Vec<Row>, focus: Option<usize>, done: bool) {
        let asking = self.asking.is_some();
        let mut sheet = Sheet::new(ListView::SETUP);
        if !asking {
            sheet.list(rows, focus, 5, &mut self.offset);
        }
        if paired.is_some() {
            sheet.gap();
            sheet.buttons(&[Btn::Done], done.then_some(Btn::Done));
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
            (Key::Back, _) => cx.cmds.push(Cmd::Back),
            _ if self.asking.is_some() => {}
            (Key::Ok, Some(Item::Tv(id))) => {
                if let Some(tv) = self.tvs.iter().find(|t| t.id == id).cloned() {
                    self.pair(tv, cx);
                }
            }
            (Key::Ok, Some(Item::App(id))) => self.toggle(&id, cx),
            (Key::Ok, Some(Item::Forget)) => {
                let kept = &mut cx.prefs.settings.tv_apps;
                kept.tv = None;
                std::mem::take(&mut kept.shown).iter().for_each(tiles::forget);
                cx.save_prefs();
                *self = Self { timer: std::mem::take(&mut self.timer), view: std::mem::take(&mut self.view), ..Self::default() };
                self.search(cx);
            }
            _ => drop(self.cursor.press(key)),
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let paired = cx.prefs.settings.tv_apps.tv.as_ref().map(|t| t.name.clone());
        let current = self.cursor.current().filter(|_| cx.focused);
        let forget = current == Some(&Item::Forget);
        let focus = current.and_then(|c| self.cursor.list().iter().position(|i| i == c));
        let rows = self.rows(cx);
        let nothing = rows.is_empty() && paired.is_none() && self.searched;
        let waiting = self.note == Note::None && if paired.is_some() { self.apps.is_none() } else { rows.is_empty() && !nothing };
        if self.setup {
            return self.render_setup(window, paired, rows, focus, current == Some(&Item::Done));
        }
        let mut sheet = Sheet::new(ListView::WIDTH);
        sheet.list(rows, focus, 5, &mut self.offset);
        if paired.is_some() {
            sheet.gap();
            sheet.buttons(&[Btn::DisconnectTv], forget.then_some(Btn::DisconnectTv));
        }
        let note = if self.note == Note::None && nothing { Note::NoTv } else { self.note };
        let subtitle = paired.unwrap_or_default();
        let head = Head { title: Title::TvApps, subtitle: &subtitle, note, waiting, empty: nothing, ..Head::default() };
        self.view.draw(window, head, sheet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tv_found_again_keeps_its_place_and_takes_its_new_address() {
        let tv = |id: &str, address: &str| Tv { id: id.into(), address: address.into(), ..Tv::default() };
        let mut page = TvAppsPage::default();
        page.found(vec![tv("a", "192.0.2.1"), tv("b", "192.0.2.2")]);
        page.found(vec![tv("b", "192.0.2.3")]);
        assert_eq!(page.tvs, [tv("a", "192.0.2.1"), tv("b", "192.0.2.3")]);
    }
}
