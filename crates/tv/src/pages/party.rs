//! The watch party screens: one list, whose rows the player's panel shows too.

use fliks_core::focus::Key;
use fliks_core::party::clock::{epoch, iso, now_ms};
use fliks_core::party::{self, Followed, Item, Party};
use serde_json::{Value, json};

use super::list::{Head, ListView};
use super::{Cmd, Cx, EntryPage, Page, Section};
use crate::app::party::{Ask, Change};
use crate::cursor::Cursor;
use crate::draw::clock;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Row, RowKind, Screen, Title, Word, Words};
use slint::ComponentHandle;

/// Chat rows shown, and starts offered for a scheduled party: one an hour.
const CHAT: usize = 6;
const HOURS: i64 = 24;

#[derive(Clone, Debug, PartialEq)]
pub enum View {
    List,
    Party(i64),
    Programme(i64),
    People(i64),
    Invite(i64),
    Settings(i64),
    Chat(i64),
    Create(Box<Draft>),
    /// What can be done with this title.
    Offer(Box<Item>),
    Menu(String, Vec<(Word, Act)>),
    /// Over the film.
    Panel,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub name: String,
    pub item: Option<Item>,
    /// Seconds since 1970; none starts now.
    pub when: Option<i64>,
    pub everyone: bool,
    pub reactions: bool,
    pub chat: bool,
    pub invited: Vec<i64>,
}

impl Draft {
    fn new(item: Option<Item>) -> Self {
        Self { item, everyone: true, reactions: true, chat: true, ..Self::default() }
    }

    fn body(&self, name: &str) -> Value {
        let policy = if self.everyone { "everyone" } else { "host_only" };
        let mut body = self.item.as_ref().map_or_else(|| json!({}), Item::named);
        body["name"] = if self.name.is_empty() { name.into() } else { self.name.as_str().into() };
        body["policy"] = policy.into();
        (body["reactionsEnabled"], body["chatEnabled"]) = (self.reactions.into(), self.chat.into());
        body["inviteeIds"] = self.invited.clone().into();
        if let Some(when) = self.when {
            body["scheduledAt"] = iso(when).into();
        }
        body
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Flag {
    Everyone,
    Reactions,
    Chat,
    Turns,
    Public,
}

impl Flag {
    /// What asks a party for the other value.
    fn patch(self, party: &Party) -> Value {
        match self {
            Self::Everyone => json!({"policy": if party.policy == "everyone" { "host_only" } else { "everyone" }}),
            Self::Reactions => json!({"reactionsEnabled": !party.reactions_enabled}),
            Self::Chat => json!({"chatEnabled": !party.chat_enabled}),
            Self::Turns => json!({"rotation": !party.rotation}),
            Self::Public => json!({"public": !party.public}),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    Name,
    Message,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Go(View),
    Back,
    App(Ask),
    Edit(Field),
    /// The value is read at the press: an act that held it would lose the focus once changed.
    Flip(Flag),
    Ready,
    Invitee(i64),
    When,
    Create,
}

/// What the server said, for the views of a party this box is not in.
#[derive(Default)]
pub struct Data {
    pub list: Vec<Party>,
    pub party: Option<Party>,
    pub queue: Vec<Item>,
    pub followed: Vec<Followed>,
    pub loaded: bool,
}

pub fn word(cx: &Cx, word: Word, arg: &str) -> String {
    let text = |w: AppWindow| w.global::<Words>().invoke_of(word, arg.into()).to_string();
    cx.window.upgrade().map(text).unwrap_or_default()
}

/// A start, as the box shows it.
fn at(cx: &Cx, scheduled: i64) -> String {
    let ahead = (scheduled - now_ms() as i64 / 1000).max(0);
    let time = clock(ahead as f64);
    match ahead / 86_400 {
        0 => time,
        days => format!("{time} · {}", word(cx, Word::InDays, &days.to_string())),
    }
}

/// Running, or when it starts while that is ahead: one not started yet keeps its past time.
fn when(cx: &Cx, party: &Party) -> Option<String> {
    if party.live() {
        return Some(word(cx, Word::Live, ""));
    }
    let start = party.scheduled_at.as_deref().and_then(epoch);
    start.filter(|&t| t > now_ms() as i64 / 1000).map(|t| at(cx, t))
}

/// A line's parts, those there are.
fn joined<const N: usize>(parts: [Option<String>; N]) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// Rows and what OK does on each; none on a line only read.
struct Rows<'a> {
    cx: &'a Cx,
    rows: Vec<(Row, Option<Act>)>,
}

impl Rows<'_> {
    fn word(&self, w: Word) -> String {
        word(self.cx, w, "")
    }

    fn line(&mut self, text: String, detail: String) {
        self.rows.push((Row { kind: RowKind::Plain, text: text.into(), detail: detail.into(), ..row() }, None));
    }

    fn add(&mut self, row: Row, act: Act) {
        self.rows.push((row, Some(act)));
    }

    fn press(&mut self, w: Word, act: Act) {
        let text = self.word(w).into();
        self.add(Row { text, ..row() }, act);
    }

    fn open(&mut self, w: Word, value: String, view: View) {
        let text = self.word(w).into();
        self.add(Row { text, value_text: value.into(), chevron: true, ..row() }, Act::Go(view));
    }

    fn switch(&mut self, w: Word, on: bool, act: Act) {
        let text = self.word(w).into();
        self.add(Row { text, switch: true, on, ..row() }, act);
    }

    /// Asked again before it is done.
    fn confirm(&mut self, w: Word, question: Word, ask: Ask) {
        let menu = View::Menu(self.word(question), vec![(w, Act::App(ask)), (Word::Keep, Act::Back)]);
        self.press(w, Act::Go(menu));
    }

    fn title(&self, item: &Item) -> String {
        if item.hidden { self.word(Word::Hidden) } else { item.title.clone() }
    }
}

fn send(id: i64, method: &'static str, tail: impl Into<String>, body: Option<Value>) -> Ask {
    Ask::Send(Change { id, method, tail: tail.into(), body })
}

/// The party `id` as it is now: the room when this box is in it, else what the page read.
struct Seen<'a> {
    party: &'a Party,
    queue: &'a [Item],
    joined: Option<&'a crate::app::party::Joined>,
    /// This account runs it.
    host: bool,
    me: i64,
}

fn seen<'a>(id: i64, data: &'a Data, cx: &'a Cx) -> Option<Seen<'a>> {
    let joined = cx.party.joined.as_ref().filter(|j| j.room.party.id == id && j.joined);
    let party = joined.map(|j| &j.room.party).or_else(|| data.party.as_ref().filter(|p| p.id == id))?;
    let me = cx.client.user().map_or(0, |u| u.id);
    Some(Seen { party, queue: joined.map_or(&data.queue, |j| &j.room.queue), joined, host: party.host.user_id == me, me })
}

fn name_of<'a>(seen: &'a Seen, user: i64) -> &'a str {
    let members = seen.joined.iter().flat_map(|j| &j.room.members).map(|m| (m.user_id, m.username.as_str()));
    let guests = seen.party.guests.iter().map(|g| (g.user_id, g.username.as_str()));
    members
        .chain(guests)
        .chain([(seen.party.host.user_id, seen.party.host.username.as_str())])
        .find(|(id, _)| *id == user)
        .map_or("", |u| u.1)
}

fn list(rows: &mut Rows, data: &Data) {
    let cx = rows.cx;
    if cx.party.may_create {
        rows.press(Word::NewParty, Act::Go(View::Create(Box::new(Draft::new(None)))));
    }
    if data.list.is_empty() && data.loaded {
        rows.line(rows.word(Word::Nothing), String::new());
    }
    for party in &data.list {
        let members = party.live().then(|| word(cx, Word::Members, &party.member_count.to_string()));
        let item = party.item.as_ref().map(|i| rows.title(i));
        let detail = joined([Some(party.host.username.clone()), when(cx, party), members, item]);
        rows.add(Row { text: party.name.as_str().into(), detail: detail.into(), chevron: true, ..row() }, Act::Go(View::Party(party.id)));
    }
}

fn ready(joined: &crate::app::party::Joined) -> bool {
    joined.room.members.iter().any(|m| m.device_id == joined.device && m.status == "ready")
}

fn room(rows: &mut Rows, id: i64, seen: &Seen) {
    let (cx, party) = (rows.cx, seen.party);
    if party.status == "ended" {
        return rows.line(rows.word(Word::Ended), String::new());
    }
    let item = party.item.as_ref().map_or_else(|| rows.word(Word::Later), |i| rows.title(i));
    rows.line(item, joined([Some(party.host.username.clone()), when(cx, party)]));
    let lobby = seen.joined.is_some_and(|j| j.room.live.is_none());
    if let Some(joined) = seen.joined {
        if lobby {
            if seen.host {
                rows.press(Word::Start, Act::App(send(id, "POST", "/start", None)));
            } else {
                rows.line(rows.word(Word::WaitingHost), String::new());
            }
            rows.press(if ready(joined) { Word::NotReady } else { Word::Ready }, Act::Ready);
        }
        if party.chat_enabled {
            rows.open(Word::Chat, String::new(), View::Chat(id));
        }
    } else {
        rows.press(Word::Join, Act::App(Ask::Join(id)));
    }
    let titles = seen.queue.len();
    rows.open(Word::Programme, if titles > 0 { titles.to_string() } else { String::new() }, View::Programme(id));
    if !party.proposals.is_empty() {
        rows.line(rows.word(Word::Suggestions), String::new());
    }
    for proposal in &party.proposals {
        let (up, down) = (proposal.upvoter_ids.len(), proposal.downvoter_ids.len());
        let path = format!("/proposals/{}", proposal.id);
        let vote = |value: i32| Act::App(send(id, "PUT", format!("{path}/vote"), Some(json!({"value": value}))));
        let mut menu = vec![(Word::VoteUp, vote(1)), (Word::VoteDown, vote(-1))];
        if seen.host {
            menu.push((Word::Accept, Act::App(send(id, "POST", format!("{path}/choose"), None))));
        }
        if seen.host || proposal.proposed_by == seen.me {
            menu.push((Word::Remove, Act::App(send(id, "DELETE", path.clone(), None))));
        }
        let title = rows.title(&proposal.item);
        let detail = format!("+{up}  −{down} · {}", name_of(seen, proposal.proposed_by));
        let check = proposal.upvoter_ids.contains(&seen.me);
        rows.add(
            Row { text: title.clone().into(), detail: detail.into(), check, chevron: true, ..row() },
            Act::Go(View::Menu(title, menu)),
        );
    }
    let connected = seen.joined.map_or(party.member_count, |j| j.room.members.iter().filter(|m| m.status != "away").count());
    rows.open(Word::People, word(cx, Word::Members, &connected.to_string()), View::People(id));
    if seen.host {
        rows.open(Word::Settings, String::new(), View::Settings(id));
        let (label, question) = if party.live() { (Word::End, Word::ConfirmEnd) } else { (Word::CancelParty, Word::ConfirmCancel) };
        rows.confirm(label, question, send(id, "DELETE", "", None));
    }
    if seen.joined.is_some() {
        rows.press(Word::Leave, Act::App(Ask::Leave));
    }
    if !seen.host {
        rows.confirm(Word::Quit, Word::ConfirmQuit, send(id, "POST", "/quit", None));
    }
}

fn programme(rows: &mut Rows, id: i64, seen: &Seen) {
    let playing = seen.joined.filter(|j| j.room.live.is_some());
    let control = seen.host || seen.party.policy == "everyone";
    if playing.is_some() && control && seen.queue.len() > 1 {
        rows.press(Word::Previous, Act::App(Ask::Intent("previous", None)));
        rows.press(Word::Next, Act::App(Ask::Intent("next", None)));
    }
    if seen.queue.is_empty() {
        rows.line(rows.word(Word::Later), String::new());
    }
    for (at, item) in seen.queue.iter().enumerate() {
        let current = seen.party.item.as_ref().is_some_and(|i| i.same(item));
        let mut menu = Vec::new();
        if playing.is_some() && control && !current {
            menu.push((Word::PlayNow, Act::App(Ask::Intent("setItem", Some(item.clone())))));
        }
        if seen.host && at > 0 && playing.is_none() {
            let mut items: Vec<Value> = seen.queue.iter().map(Item::named).collect();
            items.swap(at - 1, at);
            menu.push((Word::MoveUp, Act::App(send(id, "PUT", "/programme", Some(json!({"items": items}))))));
        }
        let mine = item.added_by == Some(seen.me);
        if let Some(row_id) = item.item_id.filter(|_| (seen.host || mine) && !(current && playing.is_some())) {
            menu.push((Word::Remove, Act::App(send(id, "DELETE", format!("/programme/items/{row_id}"), None))));
        }
        let title = rows.title(item);
        let mut line = Row { text: title.clone().into(), check: current, ..row() };
        if menu.is_empty() {
            line.kind = RowKind::Plain;
            rows.rows.push((line, None));
        } else {
            line.chevron = true;
            rows.add(line, Act::Go(View::Menu(title, menu)));
        }
    }
}

fn people(rows: &mut Rows, id: i64, seen: &Seen) {
    let members = seen.joined.map_or(&[][..], |j| &j.room.members);
    for member in members {
        let status = rows.word(match member.status.as_str() {
            "ready" => Word::StReady,
            "buffering" => Word::StBuffering,
            "away" => Word::StAway,
            _ => Word::StWaiting,
        });
        let role = if member.role == "host" { rows.word(Word::Host) } else { String::new() };
        let line = Row { text: member.username.as_str().into(), detail: status.into(), value_text: role.into(), ..row() };
        if !seen.host || member.user_id == seen.me {
            rows.rows.push((Row { kind: RowKind::Plain, ..line }, None));
            continue;
        }
        let user = member.user_id;
        let question = word(rows.cx, Word::ConfirmKick, &member.username);
        let kick = send(id, "POST", format!("/members/{user}/kick"), None);
        let confirm = View::Menu(question, vec![(Word::Kick, Act::App(kick)), (Word::Keep, Act::Back)]);
        let menu =
            vec![(Word::MakeHost, Act::App(send(id, "POST", format!("/members/{user}/host"), None))), (Word::Kick, Act::Go(confirm))];
        rows.add(Row { chevron: true, ..line }, Act::Go(View::Menu(member.username.clone(), menu)));
    }
    let away = seen.party.guests.iter().filter(|g| !members.iter().any(|m| m.user_id == g.user_id));
    for guest in away.cloned().collect::<Vec<_>>() {
        rows.line(guest.username, rows.word(Word::StAbsent));
    }
    if seen.host {
        rows.open(Word::Invite, String::new(), View::Invite(id));
    }
}

fn invite(rows: &mut Rows, id: i64, seen: &Seen, data: &Data) {
    if data.followed.is_empty() && data.loaded {
        rows.line(rows.word(Word::Nobody), String::new());
    }
    for user in &data.followed {
        let invited = seen.party.guests.iter().any(|g| g.user_id == user.id);
        let value = if invited { rows.word(Word::Invited) } else { String::new() };
        let line = Row { text: user.username.as_str().into(), value_text: value.into(), ..row() };
        rows.add(line, Act::App(send(id, "POST", "/invitees", Some(json!({"userIds": [user.id]})))));
    }
}

fn settings(rows: &mut Rows, seen: &Seen) {
    let party = seen.party;
    rows.add(Row { text: rows.word(Word::Name).into(), value_text: party.name.as_str().into(), ..row() }, Act::Edit(Field::Name));
    rows.switch(Word::Control, party.policy == "everyone", Act::Flip(Flag::Everyone));
    rows.switch(Word::Reactions, party.reactions_enabled, Act::Flip(Flag::Reactions));
    rows.switch(Word::Chat, party.chat_enabled, Act::Flip(Flag::Chat));
    rows.switch(Word::Turns, party.rotation, Act::Flip(Flag::Turns));
    rows.switch(Word::Public, party.public, Act::Flip(Flag::Public));
}

fn quick(rows: &mut Rows) {
    for phrase in [Word::QuickPause, Word::QuickFive, Word::QuickWait] {
        let text = rows.word(phrase);
        rows.press(phrase, Act::App(Ask::Say(text)));
    }
}

fn chat(rows: &mut Rows, seen: &Seen, panel: bool) {
    let messages = seen.joined.map_or(&[][..], |j| &j.room.messages);
    for message in &messages[messages.len().saturating_sub(CHAT)..] {
        match &message.system {
            Some(system) => {
                if let Some(line) = crate::app::party::said(rows.cx, system, seen.party) {
                    rows.line(line, String::new());
                }
            }
            None => rows.line(message.text.clone(), message.username.clone().unwrap_or_default()),
        }
    }
    quick(rows);
    if !panel {
        rows.press(Word::Write, Act::Edit(Field::Message));
    }
}

fn create(rows: &mut Rows, draft: &Draft, data: &Data) {
    let item = draft.item.as_ref().map_or_else(|| rows.word(Word::Later), |i| i.title.clone());
    rows.line(item, String::new());
    let name = if draft.name.is_empty() { rows.word(Word::DefaultName) } else { draft.name.clone() };
    rows.add(Row { text: rows.word(Word::Name).into(), value_text: name.into(), ..row() }, Act::Edit(Field::Name));
    let when = draft.when.map_or_else(|| rows.word(Word::Now), |t| at(rows.cx, t));
    rows.add(Row { text: rows.word(Word::When).into(), value_text: when.into(), stepper: true, ..row() }, Act::When);
    rows.switch(Word::Control, draft.everyone, Act::Flip(Flag::Everyone));
    rows.switch(Word::Reactions, draft.reactions, Act::Flip(Flag::Reactions));
    rows.switch(Word::Chat, draft.chat, Act::Flip(Flag::Chat));
    if !data.followed.is_empty() {
        rows.line(rows.word(Word::Invite), String::new());
    }
    for user in &data.followed {
        let line = Row { text: user.username.as_str().into(), switch: true, on: draft.invited.contains(&user.id), ..row() };
        rows.add(line, Act::Invitee(user.id));
    }
    rows.press(if draft.when.is_some() { Word::Schedule } else { Word::Create }, Act::Create);
}

fn offer(rows: &mut Rows, item: &Item, data: &Data) {
    let me = rows.cx.client.user().map_or(0, |u| u.id);
    if rows.cx.party.may_create {
        rows.press(Word::NewParty, Act::Go(View::Create(Box::new(Draft::new(Some(item.clone()))))));
    }
    for party in &data.list {
        let host = party.host.user_id == me;
        let (label, tail, body) = if host || party.live() && party.policy == "everyone" {
            (Word::AddTo, "/programme/items", json!({"items": [item.named()], "where": "last"}))
        } else if !party.live() {
            (Word::SuggestTo, "/proposals", item.named())
        } else {
            continue;
        };
        let text = word(rows.cx, label, &party.name);
        rows.add(Row { text: text.into(), ..row() }, Act::App(send(party.id, "POST", tail, Some(body))));
    }
}

/// The rows of `view`, and its heading.
pub fn rows(view: &View, data: &Data, cx: &Cx) -> (String, Vec<(Row, Option<Act>)>) {
    let mut rows = Rows { cx, rows: Vec::new() };
    let heading = match view {
        View::List => {
            list(&mut rows, data);
            // The top bar's button names the page, and stands where a heading would.
            String::new()
        }
        View::Offer(item) => {
            offer(&mut rows, item, data);
            rows.word(Word::WatchTogether)
        }
        View::Create(draft) => {
            create(&mut rows, draft, data);
            rows.word(Word::NewParty)
        }
        View::Menu(title, entries) => {
            for (w, act) in entries {
                rows.press(*w, act.clone());
            }
            title.clone()
        }
        View::Panel => {
            let id = cx.party.joined.as_ref().map_or(0, |j| j.room.party.id);
            let Some(seen) = seen(id, data, cx) else { return (String::new(), Vec::new()) };
            if seen.party.chat_enabled {
                quick(&mut rows);
                rows.open(Word::Chat, String::new(), View::Chat(id));
            }
            rows.open(Word::Programme, String::new(), View::Programme(id));
            rows.open(Word::People, String::new(), View::People(id));
            rows.press(Word::Resync, Act::App(Ask::Resync));
            if seen.host {
                rows.confirm(Word::End, Word::ConfirmEnd, send(id, "DELETE", "", None));
            }
            rows.press(Word::Leave, Act::App(Ask::Leave));
            seen.party.name.clone()
        }
        View::Party(id) | View::Programme(id) | View::People(id) | View::Invite(id) | View::Settings(id) | View::Chat(id) => {
            let id = *id;
            let Some(seen) = seen(id, data, cx) else { return (String::new(), Vec::new()) };
            match view {
                View::Party(_) => {
                    room(&mut rows, id, &seen);
                    seen.party.name.clone()
                }
                View::Programme(_) => {
                    programme(&mut rows, id, &seen);
                    rows.word(Word::Programme)
                }
                View::People(_) => {
                    people(&mut rows, id, &seen);
                    rows.word(Word::People)
                }
                View::Invite(_) => {
                    invite(&mut rows, id, &seen, data);
                    rows.word(Word::Invite)
                }
                View::Settings(_) => {
                    settings(&mut rows, &seen);
                    rows.word(Word::Settings)
                }
                _ => {
                    chat(&mut rows, &seen, false);
                    rows.word(Word::Chat)
                }
            }
        }
    };
    (heading, rows.rows)
}

pub struct PartyPage {
    view: View,
    data: Data,
    /// What the rows do, in their order, and the one in focus.
    cursor: Cursor<Act>,
    editing: Option<Field>,
    offset: f32,
    list: ListView,
}

impl PartyPage {
    pub fn new(view: View) -> Self {
        Self { view, data: Data::default(), cursor: Cursor::default(), editing: None, offset: 0.0, list: ListView::default() }
    }

    fn acts(&mut self, cx: &Cx) -> (String, Vec<(Row, Option<Act>)>) {
        let (heading, rows) = rows(&self.view, &self.data, cx);
        self.cursor.set_back(rows.iter().filter_map(|(_, act)| act.clone()).collect());
        (heading, rows)
    }

    /// The next start offered after `when`, `by` steps away; none is now.
    fn step(when: Option<i64>, now: i64, by: i64) -> Option<i64> {
        let first = (now / 3600 + 1) * 3600;
        let at = when.map_or(0, |t| (t - first) / 3600 + 1);
        let at = (at + by).rem_euclid(HOURS + 1);
        (at > 0).then(|| first + (at - 1) * 3600)
    }

    fn press(&mut self, act: Act, cx: &mut Cx) {
        match act {
            Act::Go(view) => {
                // The choice made, its list is not to come back to.
                if matches!(self.view, View::Offer(_)) {
                    cx.cmds.push(Cmd::Back);
                }
                cx.cmds.push(Cmd::Open(Box::new(Self::new(view))));
            }
            Act::Back => cx.cmds.push(Cmd::Back),
            Act::App(ask) => {
                let done = matches!(self.view, View::Menu(..) | View::Offer(_));
                cx.cmds.push(Cmd::Party(ask));
                if done {
                    cx.cmds.push(Cmd::Back);
                }
            }
            Act::Edit(field) => {
                self.editing = Some(field);
                let (title, text) = match (field, &self.view) {
                    (Field::Message, _) => (Title::Message, String::new()),
                    (Field::Name, View::Create(draft)) => (Title::Rename, draft.name.clone()),
                    (Field::Name, View::Settings(id)) => {
                        (Title::Rename, seen(*id, &self.data, cx).map_or_else(String::new, |s| s.party.name.clone()))
                    }
                    _ => (Title::Rename, String::new()),
                };
                cx.cmds.push(Cmd::Open(Box::new(EntryPage::new(title, &text))));
            }
            Act::Create => {
                if let View::Create(draft) = &self.view {
                    let body = draft.body(&word(cx, Word::DefaultName, ""));
                    cx.cmds.push(Cmd::Party(Ask::Create(body)));
                }
            }
            Act::Flip(flag) => match &mut self.view {
                View::Create(draft) => match flag {
                    Flag::Everyone => draft.everyone ^= true,
                    Flag::Reactions => draft.reactions ^= true,
                    Flag::Chat => draft.chat ^= true,
                    // Not offered before the party exists.
                    Flag::Turns | Flag::Public => {}
                },
                &mut View::Settings(id) => {
                    if let Some(body) = seen(id, &self.data, cx).map(|s| flag.patch(s.party)) {
                        cx.cmds.push(Cmd::Party(send(id, "PATCH", "", Some(body))));
                    }
                }
                _ => {}
            },
            Act::Ready => {
                let View::Party(id) = self.view else { return };
                let Some(joined) = seen(id, &self.data, cx).and_then(|s| s.joined) else { return };
                let status = if ready(joined) { "waiting" } else { "ready" };
                let body = json!({"deviceId": joined.device, "status": status, "position": 0});
                cx.cmds.push(Cmd::Party(send(id, "POST", "/status", Some(body))));
            }
            Act::Invitee(user) => {
                if let View::Create(draft) = &mut self.view {
                    match draft.invited.iter().position(|&u| u == user) {
                        Some(at) => drop(draft.invited.remove(at)),
                        None => draft.invited.push(user),
                    }
                }
            }
            Act::When => self.shift(1),
        }
    }

    fn shift(&mut self, by: i64) {
        if let View::Create(draft) = &mut self.view {
            draft.when = Self::step(draft.when, now_ms() as i64 / 1000, by);
        }
    }
}

impl Page for PartyPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn ready(&self) -> bool {
        self.data.loaded
    }

    fn section(&self) -> Option<Section> {
        (self.view == View::List).then_some(Section::Parties)
    }

    fn load(&mut self, cx: &mut Cx) {
        let me = cx.client.user().map_or(0, |u| u.id);
        match self.view {
            View::List | View::Offer(_) => cx.fetch(
                |c| party::list(c).map(Option::unwrap_or_default),
                |page: &mut Self, _, list| (page.data.list, page.data.loaded) = (list, true),
            ),
            View::Party(id) | View::Programme(id) | View::People(id) | View::Settings(id) | View::Chat(id) => cx.fetch(
                // An older server has no programme.
                move |c| Ok((party::get(c, id)?, party::programme(c, id).unwrap_or_default())),
                |page: &mut Self, _, (party, queue)| {
                    (page.data.party, page.data.queue, page.data.loaded) = (Some(party), queue, true);
                },
            ),
            View::Invite(id) => cx.fetch(
                move |c| Ok((party::get(c, id)?, party::following(c, me)?)),
                |page: &mut Self, _, (party, followed)| {
                    (page.data.party, page.data.followed, page.data.loaded) = (Some(party), followed, true);
                },
            ),
            View::Create(_) => {
                self.data.loaded = true;
                // Without anyone to invite, the rest still creates.
                cx.extra(move |c| party::following(c, me), |page: &mut Self, _, followed| page.data.followed = followed);
            }
            View::Menu(..) | View::Panel => self.data.loaded = true,
        }
    }

    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        self.load(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        self.acts(cx);
        match key {
            Key::Back => {
                // Leaving the party's own page leaves the party.
                if matches!(self.view, View::Party(id) if cx.party.joined.as_ref().is_some_and(|j| j.room.party.id == id)) {
                    cx.cmds.push(Cmd::Party(Ask::Leave));
                }
                cx.cmds.push(Cmd::Back);
            }
            Key::Ok => {
                if let Some(act) = self.cursor.current().cloned() {
                    self.press(act, cx);
                }
            }
            Key::Left | Key::Right if self.cursor.current() == Some(&Act::When) => self.shift(if key == Key::Left { -1 } else { 1 }),
            Key::Up if self.view == View::List && !self.cursor.press(key) => cx.cmds.push(Cmd::OpenBar),
            Key::Up if self.view == View::List => {}
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn entered(&mut self, text: String, cx: &mut Cx) {
        match (self.editing.take(), &mut self.view) {
            (Some(Field::Name), View::Create(draft)) => draft.name = text,
            (Some(Field::Name), View::Settings(id)) => cx.cmds.push(Cmd::Party(send(*id, "PATCH", "", Some(json!({"name": text}))))),
            (Some(Field::Message), _) => cx.cmds.push(Cmd::Party(Ask::Say(text))),
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let (heading, rows) = self.acts(cx);
        let focus = self.cursor.current().filter(|_| cx.focused);
        let at = focus.and_then(|on| rows.iter().position(|(_, act)| act.as_ref() == Some(on)));
        let mut sheet = Sheet::new(ListView::WIDTH);
        sheet.fill(rows.into_iter().map(|(row, _)| row).collect(), at, ListView::TOP, &mut self.offset);
        let waiting = !self.data.loaded;
        self.list.draw(window, Head { name: &heading, waiting, ..Head::default() }, sheet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_steps_through_the_coming_hours_and_back_to_now() {
        let now = 7200 + 60;
        let first = PartyPage::step(None, now, 1);
        assert_eq!(first, Some(10_800));
        assert_eq!(PartyPage::step(first, now, 1), Some(14_400));
        assert_eq!(PartyPage::step(first, now, -1), None);
        assert_eq!(PartyPage::step(None, now, -1), Some(10_800 + 23 * 3600));
    }

    #[test]
    fn a_new_party_says_its_title_and_its_switches() {
        let item = Item { media_id: 4, episode_id: Some(9), ..Item::default() };
        let draft = Draft { invited: vec![2], when: Some(0), ..Draft::new(Some(item)) };
        let body = draft.body("Watch together");
        assert_eq!(body["name"], "Watch together");
        assert_eq!((body["mediaId"].as_i64(), body["episodeId"].as_i64()), (Some(4), Some(9)));
        assert_eq!((body["policy"].as_str(), body["inviteeIds"][0].as_i64()), (Some("everyone"), Some(2)));
        assert_eq!(body["scheduledAt"], "1970-01-01T00:00:00Z");
    }
}
