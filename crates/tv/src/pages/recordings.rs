//! Live TV's recordings and series: cancelling, stopping, deleting, and opening what was recorded.

use std::time::Duration;

use fliks_core::api::{Client, Error, Result};
use fliks_core::focus::Key;
use fliks_core::livetv::{self, MAX_PAD, Recording, Recordings, State};
use fliks_core::models::Media;
use slint::{Timer, TimerMode};

use super::list::{Head, ListView};
use super::live::episode;
use super::{ChoicePage, Cmd, Cx, Page, title};
use crate::cursor::Cursor;
use crate::draw::{self, clock_at};
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Head as Group, Note, Row, RowKind, Screen, Title};

const REFRESH: Duration = Duration::from_secs(15);
/// How much longer "extend" records, in minutes.
const LONGER: u32 = 15;

/// A recording or a series rule, by its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Recording(i64),
    Rule(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Open,
    Extend,
    Stop,
    Retry,
    Cancel,
    Remove,
    Delete,
    Enable,
    Disable,
    EndSeries,
}

impl Action {
    fn title(self) -> Title {
        match self {
            Action::Open => Title::LiveOpen,
            Action::Extend => Title::LiveExtend,
            Action::Stop => Title::LiveStop,
            Action::Retry => Title::TryAgain,
            Action::Cancel => Title::LiveCancel,
            Action::Remove => Title::LiveRemove,
            Action::Delete => Title::LiveDelete,
            Action::Enable => Title::LiveEnable,
            Action::Disable => Title::LiveDisable,
            Action::EndSeries => Title::LiveEndSeries,
        }
    }

    /// What cannot be undone is asked first.
    fn asks(self, state: Option<State>) -> bool {
        match self {
            Action::Delete | Action::EndSeries => true,
            Action::Cancel => state == Some(State::Recording),
            _ => false,
        }
    }
}

fn actions(r: &Recording) -> Vec<Action> {
    let mut actions = Vec::new();
    let planned = matches!(r.state, State::Scheduled | State::Recording);
    if r.state == State::Done && r.media_id.is_some() && r.media_file_id.is_some() {
        actions.push(Action::Open);
    }
    if r.can.edit && planned && r.pad_after < MAX_PAD {
        actions.push(Action::Extend);
    }
    if r.can.stop && r.state == State::Recording {
        actions.push(Action::Stop);
    }
    if r.can.retry && r.state == State::Failed {
        actions.push(Action::Retry);
    }
    if r.can.delete {
        actions.push(match r.state {
            State::Scheduled | State::Recording => Action::Cancel,
            // A failed one loses what it recorded; a finished one keeps its file.
            State::Failed => Action::Delete,
            _ => Action::Remove,
        });
    }
    actions
}

/// The sections of the page, in order, with their recordings.
fn sections(all: &Recordings) -> [(Group, Vec<&Recording>); 4] {
    let of = |states: &[State]| {
        let mut items: Vec<&Recording> = all.items.iter().filter(|r| states.contains(&r.state)).collect();
        items.sort_by_key(|r| r.starts_at);
        items
    };
    let mut upcoming = of(&[State::Scheduled]);
    upcoming.sort_by_key(|r| r.plan.as_ref().is_none_or(|p| p.status != "conflict"));
    let newest = |mut items: Vec<_>| {
        items.reverse();
        items
    };
    [
        (Group::LiveRecording, of(&[State::Recording, State::Importing])),
        (Group::LiveUpcoming, upcoming),
        (Group::LiveDone, newest(of(&[State::Done]))),
        (Group::LiveFailed, newest(of(&[State::Failed]))),
    ]
}

/// "Channel · 02/01 20:00"
fn when(r: &Recording) -> String {
    let (_, date) = draw::day(r.starts_at.0);
    let at = format!("{date} {}", clock_at(r.starts_at.0));
    if r.channel_name.is_empty() { at } else { format!("{} · {at}", r.channel_name) }
}

#[derive(Default)]
pub struct RecordingsPage {
    all: Option<Recordings>,
    cursor: Cursor<usize>,
    offset: f32,
    /// What each row of the list stands for.
    items: Vec<Option<Item>>,
    rows: Vec<Row>,
    /// The item whose actions are open, then the one asked about.
    menu: Option<(Item, Vec<Action>)>,
    asked: Option<(Item, Action)>,
    tick: Timer,
    view: ListView,
}

impl RecordingsPage {
    pub fn new() -> Self {
        Self::default()
    }

    fn lay(&mut self) {
        let Some(all) = &self.all else { return };
        let was = self.cursor.current().and_then(|&i| self.items.get(i).copied()).flatten();
        let (mut rows, mut items) = (Vec::new(), Vec::new());
        let header = |head| Row { kind: RowKind::Header, head, ..row() };
        let recording = |r: &Recording| Row {
            text: [r.title.clone(), episode(r.season_number, r.episode_number, None)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
                .into(),
            detail: when(r).into(),
            value: match r.plan.as_ref().map(|p| p.status.as_str()) {
                Some("conflict") if r.state == State::Scheduled => Title::LiveConflict,
                _ => Title::None,
            },
            chevron: !actions(r).is_empty(),
            ..row()
        };
        let [running, upcoming, done, failed] = sections(all);
        let mut add = |(head, list): (Group, Vec<&Recording>)| {
            if !list.is_empty() {
                rows.push(header(head));
                items.push(None);
            }
            for r in list {
                rows.push(recording(r));
                items.push(Some(Item::Recording(r.id)));
            }
        };
        add(running);
        add(upcoming);
        if !all.rules.is_empty() {
            rows.push(header(Group::LiveSeries));
            items.push(None);
        }
        for rule in &all.rules {
            let channel = rule.channel_name.clone().filter(|_| !rule.any_channel).unwrap_or_default();
            rows.push(Row {
                text: rule.title.as_str().into(),
                detail: channel.into(),
                value: if rule.enabled { Title::None } else { Title::LivePaused },
                chevron: rule.mine,
                ..row()
            });
            items.push(Some(Item::Rule(rule.id)));
        }
        let mut add = |(head, list): (Group, Vec<&Recording>)| {
            if !list.is_empty() {
                rows.push(header(head));
                items.push(None);
            }
            for r in list {
                rows.push(recording(r));
                items.push(Some(Item::Recording(r.id)));
            }
        };
        add(done);
        add(failed);
        (self.rows, self.items) = (rows, items);
        let stops: Vec<usize> = (0..self.items.len()).filter(|&i| self.items[i].is_some()).collect();
        let at = was.and_then(|was| stops.iter().copied().find(|&i| self.items[i] == Some(was)));
        self.cursor.set(stops, Vec::new());
        if let Some(at) = at {
            self.cursor.focus(&at);
        }
    }

    fn recording(&self, id: i64) -> Option<&Recording> {
        self.all.as_ref()?.items.iter().find(|r| r.id == id)
    }

    fn open(&mut self, cx: &mut Cx) {
        let Some(item) = self.cursor.current().and_then(|&i| self.items.get(i).copied()).flatten() else { return };
        let Some(all) = &self.all else { return };
        let (name, actions) = match item {
            Item::Recording(id) => {
                let Some(r) = self.recording(id) else { return };
                (r.title.clone(), actions(r))
            }
            Item::Rule(id) => {
                let Some(rule) = all.rules.iter().find(|r| r.id == id && r.mine) else { return };
                let toggle = if rule.enabled { Action::Disable } else { Action::Enable };
                (rule.title.clone(), vec![toggle, Action::EndSeries])
            }
        };
        match actions.as_slice() {
            [] => {}
            [Action::Open] => self.run(item, Action::Open, cx),
            _ => {
                let options = actions.iter().map(|a| Row { title: a.title(), ..row() }).collect();
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::LiveActions, options).with_subtitle(name))));
                self.menu = Some((item, actions));
            }
        }
    }

    fn run(&mut self, item: Item, action: Action, cx: &mut Cx) {
        let recording = match item {
            Item::Recording(id) => self.recording(id),
            Item::Rule(_) => None,
        };
        if action == Action::Open {
            if let Some((r, media)) = recording.and_then(|r| Some((r, r.media_id?))) {
                let media = Media { id: media, title: r.title.clone(), kind: r.media_type, ..Media::default() };
                cx.cmds.push(Cmd::Open(title(media)));
            }
            return;
        }
        let pad = recording.map_or(0, |r| r.pad_after) + LONGER;
        let work = move |c: &Client| -> Result<()> {
            match (item, action) {
                (Item::Recording(id), Action::Extend) => livetv::extend(c, id, pad),
                (Item::Recording(id), Action::Stop) => livetv::stop(c, id),
                (Item::Recording(id), Action::Retry) => livetv::retry(c, id),
                (Item::Recording(id), _) => livetv::delete(c, id),
                (Item::Rule(id), Action::EndSeries) => livetv::delete_rule(c, id),
                (Item::Rule(id), _) => livetv::enable_rule(c, id, action == Action::Enable),
            }
        };
        cx.changing(work, |page: &mut Self, cx, answer| match answer {
            Ok(()) => page.read(cx),
            Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
            Err(_) => cx.cmds.push(Cmd::ActionFailed),
        });
    }

    fn read(&mut self, cx: &mut Cx) {
        cx.extra(livetv::recordings, |page: &mut Self, _, found| {
            page.all = Some(found);
            page.lay();
        });
    }
}

impl Page for RecordingsPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn ready(&self) -> bool {
        self.all.is_some()
    }

    fn load(&mut self, cx: &mut Cx) {
        cx.fetch(livetv::recordings, |page: &mut Self, _, found| {
            page.all = Some(found);
            page.lay();
        });
        cx.after(&self.tick, TimerMode::Repeated, REFRESH, Self::read);
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.read(cx);
        }
    }

    /// An action picked, or the dialog's yes.
    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        if let Some((item, actions)) = self.menu.take() {
            let Some(&action) = actions.get(index) else { return };
            let state = match item {
                Item::Recording(id) => self.recording(id).map(|r| (r.state, r.title.clone())),
                Item::Rule(id) => {
                    let rule = self.all.as_ref().and_then(|a| a.rules.iter().find(|r| r.id == id));
                    rule.map(|r| (State::Scheduled, r.title.clone()))
                }
            };
            let Some((state, name)) = state else { return };
            if action.asks(Some(state)) {
                self.asked = Some((item, action));
                cx.cmds.push(Cmd::AskRecording { name, series: action == Action::EndSeries });
            } else {
                self.run(item, action, cx);
            }
        } else if let Some((item, action)) = self.asked.take() {
            self.run(item, action, cx);
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Ok => {
                (self.menu, self.asked) = (None, None);
                self.open(cx);
            }
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let mut sheet = Sheet::new(ListView::WIDTH);
        let focus = self.cursor.current().copied().filter(|_| cx.focused);
        sheet.fill(self.rows.clone(), focus, ListView::TOP, &mut self.offset);
        let empty = self.all.is_some() && self.rows.is_empty();
        let note = if empty { Note::NoRecordings } else { Note::None };
        self.view.draw(window, Head { title: Title::LiveRecordings, note, empty, waiting: self.all.is_none(), ..Head::default() }, sheet);
    }
}

#[cfg(test)]
mod tests {
    use fliks_core::livetv::Time;

    use super::*;

    fn item(id: i64, state: &str, starts: i64, conflict: bool) -> Recording {
        let status = if conflict { "conflict" } else { "ok" };
        let row = serde_json::json!({"id": id, "title": "t", "state": state, "startsAt": Time(starts).iso(),
            "plan": {"status": status}, "can": {"edit": true, "stop": true, "delete": true, "retry": true}});
        serde_json::from_value(row).unwrap()
    }

    #[test]
    fn conflicts_come_first_and_the_newest_done_on_top() {
        let all = Recordings {
            items: vec![
                item(1, "scheduled", 30, false),
                item(2, "scheduled", 40, true),
                item(3, "done", 10, false),
                item(4, "done", 20, false),
                item(5, "cancelled", 5, false),
            ],
            rules: Vec::new(),
        };
        let ids = sections(&all).map(|(_, list)| list.iter().map(|r| r.id).collect::<Vec<_>>());
        assert_eq!(ids, [vec![], vec![2, 1], vec![4, 3], vec![]]);
    }

    #[test]
    fn a_recording_offers_what_its_state_and_the_server_allow() {
        use Action::*;
        let offered = |state| actions(&item(1, state, 0, false));
        assert_eq!(offered("scheduled"), [Extend, Cancel]);
        assert_eq!(offered("recording"), [Extend, Stop, Cancel]);
        assert_eq!(offered("failed"), [Retry, Delete]);
        assert_eq!(offered("done"), [Remove]);
        assert!(Cancel.asks(Some(State::Recording)) && !Cancel.asks(Some(State::Scheduled)) && !Remove.asks(None));
    }
}
