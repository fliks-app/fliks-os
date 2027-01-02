//! Live TV: the lineup with what is on now, and the guide. The server's channels, not the TV set's.

use std::rc::Rc;
use std::time::Duration;

use fliks_core::api::Error;
use fliks_core::focus::Key;
use fliks_core::livetv::{self, Channel, Filter, Guide, Program, Recordings, Time};
use slint::{ComponentHandle, Timer, TimerMode, VecModel};

use super::program::ProgramPage;
use super::recordings::RecordingsPage;
use super::{ChoicePage, Cmd, Cx, Page, Section};
use crate::draw::{self, clock_at, now, sync};
use crate::images::{Fit, Spec};
use crate::sheet::row;
use crate::{AppWindow, LiveCell, LiveData, LiveRow, LiveTick, Row, Screen, Title};

/// Rows shown whole, and their height, in each view.
const NOW: (usize, f32) = (6, 112.0);
const GUIDE: (usize, f32) = (7, 92.0);
/// The guide's time line: how much of it is on screen, its width, and its steps.
const SPAN: i64 = 9000;
const WIDTH: f32 = 1400.0;
const STEP: i64 = 1800;
const NOW_AHEAD: i64 = 6 * 3600;

fn step(at: i64) -> i64 {
    at.div_euclid(STEP) * STEP
}

/// "20:00 – 21:00"
pub fn hours(program: &Program) -> String {
    format!("{} – {}", clock_at(program.starts_at.0), clock_at(program.ends_at.0))
}

/// "S1 E2 · Title", with what the guide knows of it.
pub fn episode(season: Option<i32>, number: Option<i32>, title: Option<&str>) -> String {
    let season = season.map(|s| format!("S{s}"));
    let number = number.map(|n| format!("E{n}"));
    let numbers: Vec<String> = season.into_iter().chain(number).collect();
    let parts = [Some(numbers.join(" ")), title.map(str::to_string)];
    parts.into_iter().flatten().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// Where the guide's focus goes along a channel's time line; `None` is the channel's own cell.
fn along(programs: &[Program], at: Option<Time>, right: bool, now: Time, to: Time) -> Option<Time> {
    let Some(at) = at else { return right.then_some(now) };
    let cells = livetv::cells(programs, Time(now.0.min(at.0)), to);
    let i = cells.iter().position(|c| at >= c.start && at < c.end);
    let cell = i.map(|i| cells[i]);
    // Unknown time is crossed by steps, not in one leap.
    let known = cell.is_some_and(|c| c.program.is_some());
    if right {
        let end = cell.map_or(at.0 + STEP, |c| c.end.0);
        return Some(Time(if known { end } else { end.min(step(at.0) + STEP) }));
    }
    let start = cell.map_or(at, |c| c.start);
    if !known && at > start && at > now {
        return Some(Time(step(at.0 - 1)).max(start).max(now));
    }
    if start <= now || at <= now {
        return None;
    }
    let before = i.and_then(|i| i.checked_sub(1)).map(|i| cells[i]);
    let back = match before {
        Some(b) if b.program.is_some() => b.start,
        _ => Time((step(at.0) - STEP).max(before.map_or(now.0, |b| b.start.0))),
    };
    Some(back.max(now))
}

/// A server without recordings has no "Recordings" chip.
fn records(cx: &Cx) -> bool {
    cx.live.as_ref().is_some_and(|s| s.recording.is_some())
}

#[derive(Default)]
pub struct LivePage {
    lineup: Option<Vec<Channel>>,
    filter: Filter,
    groups: Vec<String>,
    guide: Guide,
    recordings: Recordings,
    guide_view: bool,
    /// The focused chip; `None` in the channels.
    chip: Option<usize>,
    row: usize,
    first: usize,
    /// The guide's time in focus; `None` on the channel.
    cursor: Option<Time>,
    /// The left edge of the guide.
    edge: i64,
    tick: Timer,
    rows: Rc<VecModel<LiveRow>>,
    cells: Rc<VecModel<LiveCell>>,
    ticks: Rc<VecModel<LiveTick>>,
}

impl LivePage {
    pub fn new() -> Self {
        Self { edge: step(now()), ..Self::default() }
    }

    fn len(&self) -> usize {
        self.lineup.as_ref().map_or(0, Vec::len)
    }

    fn channel(&self) -> Option<&Channel> {
        self.lineup.as_ref()?.get(self.row)
    }

    /// The programme in focus: on now, or the guide's cell.
    fn program(&self) -> Option<&Program> {
        let programs = self.guide.programs(self.channel()?.id);
        let at = if self.guide_view { self.cursor? } else { Time(now()) };
        livetv::now_next(programs, at).0
    }

    fn visible(&self) -> (usize, f32) {
        if self.guide_view { GUIDE } else { NOW }
    }

    /// Keeps the programmes of what is on screen read.
    fn read(&mut self, cx: &mut Cx) {
        // "On now" only needs what follows; the guide reads a day at once.
        let ahead = if self.guide_view { 86_400 } else { NOW_AHEAD };
        let short = self.guide_view && self.guide.to.0 - self.guide.from.0 < ahead;
        if short || self.edge < self.guide.from.0 || self.edge + SPAN > self.guide.to.0 {
            self.guide = Guide::new(Time(self.edge - STEP), Time(self.edge + ahead), self.filter.clone());
        }
        let end = (self.first + self.visible().0 + 2).min(self.len());
        for number in self.guide.wanted(self.first..end) {
            let (from, to, filter) = (self.guide.from, self.guide.to, self.filter.clone());
            let asked = filter.clone();
            cx.spawn(
                move |c| livetv::guide(c, from, to, &asked, number),
                move |page: &mut Self, cx, answer| match answer {
                    // The stretch or the filter may have changed since.
                    Ok(answer) if page.guide.from == from && page.guide.filter == filter => page.guide.take(answer),
                    Ok(_) => {}
                    Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
                    Err(_) => page.guide.forget(number),
                },
            );
        }
    }

    fn read_recordings(&mut self, cx: &mut Cx) {
        if records(cx) {
            cx.extra(livetv::recordings, |page: &mut Self, _, found| page.recordings = found);
        }
    }

    /// The rows and the time line follow the focus.
    fn settle(&mut self, cx: &mut Cx) {
        self.row = self.row.min(self.len().saturating_sub(1));
        self.first = draw::scroll(self.first, self.row, self.visible().0);
        let present = step(now());
        self.edge = match self.cursor.filter(|_| self.guide_view) {
            Some(at) if at.0 < self.edge || at.0 >= self.edge + SPAN - STEP => step(at.0),
            Some(_) => self.edge,
            None => present,
        }
        .max(present);
        self.read(cx);
    }

    fn press(&mut self, chip: usize, cx: &mut Cx) {
        match chip {
            0 | 1 => {
                self.guide_view = chip == 1;
                self.cursor = self.guide_view.then(|| Time(now()));
                self.settle(cx);
            }
            2 => {
                let option = |title, on| Row { title, check: on, ..row() };
                let mut options =
                    vec![option(Title::LiveAll, self.filter == Filter::default()), option(Title::Favourites, self.filter.favorites)];
                options.extend(self.groups.iter().map(|g| Row { text: g.into(), check: self.filter.group.as_ref() == Some(g), ..row() }));
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::LiveGroup, options))));
            }
            _ => cx.cmds.push(Cmd::Open(Box::new(RecordingsPage::new()))),
        }
    }

    fn watch(&self, cx: &mut Cx) {
        if let Some(channel) = self.channel() {
            cx.cmds.push(Cmd::Live { channel: channel.id, filter: self.filter.clone() });
        }
    }

    /// The page of the programme in focus.
    fn about(&self, cx: &mut Cx) -> bool {
        let (Some(channel), Some(program)) = (self.channel(), self.program()) else { return false };
        let page = ProgramPage::new(channel.clone(), program.clone(), self.filter.clone());
        cx.cmds.push(Cmd::Open(Box::new(page)));
        true
    }

    fn channel_key(&mut self, key: Key, cx: &mut Cx) {
        let present = Time(now());
        match key {
            Key::Up if self.row == 0 => self.chip = Some(usize::from(self.guide_view)),
            Key::Up => self.row -= 1,
            Key::Down => self.row += 1,
            Key::Back if self.cursor.is_some_and(|at| at > present) => self.cursor = Some(present),
            Key::Back if self.row > 0 => self.row = 0,
            Key::Back => return cx.cmds.push(Cmd::Back),
            Key::PlayPause | Key::Play => return self.watch(cx),
            Key::Left | Key::Right if self.guide_view => {
                let Some(id) = self.channel().map(|c| c.id) else { return };
                self.cursor = along(self.guide.programs(id), self.cursor, key == Key::Right, present, self.guide.to);
            }
            // A day at a time.
            Key::Rewind | Key::Forward if self.guide_view => {
                let day = if key == Key::Forward { 86_400 } else { -86_400 };
                self.cursor = Some(Time((self.cursor.unwrap_or(present).0 + day).max(present.0)));
            }
            Key::Ok if self.guide_view && self.cursor.is_some() => {
                self.about(cx);
                return;
            }
            Key::Ok => return self.watch(cx),
            Key::Right => {
                self.about(cx);
                return;
            }
            _ => return,
        }
        self.settle(cx);
    }

    fn logo(cx: &mut Cx, channel: &Channel) -> (slint::Image, bool) {
        draw::ready(&mut cx.images, channel.logo_path.as_deref().map(|u| Spec::new(u, 96, 60, Fit::Contain)))
    }

    fn row_of(&self, cx: &mut Cx, index: usize, present: Time) -> LiveRow {
        let Some(channel) = self.lineup.as_ref().and_then(|l| l.get(index)) else {
            return LiveRow { index: -100, ..LiveRow::default() };
        };
        let (logo, has_logo) = Self::logo(cx, channel);
        let on_channel = !self.guide_view || self.cursor.is_none();
        let mut drawn = LiveRow {
            index: index as i32,
            number: channel.number.map(|n| n.to_string()).unwrap_or_default().into(),
            name: channel.name.as_str().into(),
            logo,
            has_logo,
            favorite: channel.favorite,
            focused: cx.focused && self.chip.is_none() && index == self.row && on_channel,
            ..LiveRow::default()
        };
        if !self.guide_view {
            let (on, next) = livetv::now_next(self.guide.programs(channel.id), present);
            if let Some(p) = on {
                drawn.title = p.title.as_str().into();
                drawn.time = hours(p).into();
                drawn.progress = (present.0 - p.starts_at.0) as f32 / (p.ends_at.0 - p.starts_at.0).max(1) as f32;
            }
            if let Some(p) = next {
                drawn.next = p.title.as_str().into();
                drawn.next_time = clock_at(p.starts_at.0).into();
            }
        }
        drawn
    }

    fn draw_guide(&self, data: &LiveData, focused: bool, present: i64) {
        let (edge, end) = (Time(self.edge), Time(self.edge + SPAN));
        let x = |at: Time| (at.0 - self.edge) as f32 * (WIDTH / SPAN as f32);
        let mut cells = Vec::new();
        let from = self.first.saturating_sub(1);
        for index in from..(self.first + GUIDE.0 + 1).min(self.len()) {
            let Some(channel) = self.lineup.as_ref().and_then(|l| l.get(index)) else { continue };
            let programs = self.guide.programs(channel.id);
            for cell in livetv::cells(programs, edge, end) {
                let program = cell.program.map(|i| &programs[i]);
                let at = self.cursor.filter(|_| focused && index == self.row);
                let recording = program.and_then(|p| self.recordings.of(channel.id, p.starts_at)).filter(|r| r.active());
                let dot = recording.map_or(0, |r| 1 + i32::from(r.plan.as_ref().is_some_and(|p| p.status == "conflict")));
                cells.push(LiveCell {
                    row: index as i32,
                    x: x(cell.start),
                    w: x(cell.end) - x(cell.start),
                    text: program.map(|p| p.title.as_str()).unwrap_or_default().into(),
                    focused: at.is_some_and(|at| at >= cell.start && at < cell.end),
                    dot,
                });
            }
        }
        sync(&self.cells, cells);
        data.set_cells(self.cells.clone().into());
        let ticks = (0..SPAN / STEP).map(|i| {
            let at = Time(self.edge + i * STEP);
            LiveTick { x: x(at), text: clock_at(at.0).into() }
        });
        sync(&self.ticks, ticks.collect());
        data.set_ticks(self.ticks.clone().into());
        let (day, date) = draw::day(self.edge);
        data.set_day(day);
        data.set_date(date.into());
        data.set_now_x(if (self.edge..self.edge + SPAN).contains(&present) { x(Time(present)) } else { -1.0 });
        let program = self.program().filter(|_| self.cursor.is_some());
        let info = program.map(|p| p.title.clone()).or_else(|| self.channel().map(|c| c.name.clone()));
        data.set_info(info.unwrap_or_default().into());
        let time = program.map(|p| {
            let parts = [hours(p), episode(p.season_number, p.episode_number, None)];
            parts.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
        });
        data.set_info_time(time.unwrap_or_default().into());
    }
}

impl Page for LivePage {
    fn screen(&self) -> Screen {
        Screen::Live
    }

    fn section(&self) -> Option<Section> {
        Some(Section::LiveTv)
    }

    fn ready(&self) -> bool {
        self.lineup.is_some()
    }

    fn load(&mut self, cx: &mut Cx) {
        let filter = self.filter.clone();
        let asked = filter.clone();
        cx.fetch(
            move |c| livetv::channels(c, &asked),
            move |page: &mut Self, cx, lineup| {
                if page.filter != filter {
                    return;
                }
                // The focus stays on its channel when the order changes.
                let on = page.channel().map(|c| c.id);
                page.row = lineup.iter().position(|c| Some(c.id) == on).unwrap_or(0);
                if lineup.is_empty() {
                    page.chip = Some(2);
                }
                page.lineup = Some(lineup);
                page.settle(cx);
            },
        );
        cx.extra(livetv::groups, |page: &mut Self, _, groups| page.groups = groups);
        self.read_recordings(cx);
        cx.after(&self.tick, TimerMode::Repeated, Duration::from_secs(30), |page: &mut Self, cx| {
            // The time in focus does not fall behind.
            page.cursor = page.cursor.map(|at| at.max(Time(now())));
            page.settle(cx);
        });
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        self.read_recordings(cx);
        if changed {
            self.load(cx);
        }
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        let filter = Filter { favorites: index == 1, group: index.checked_sub(2).and_then(|i| self.groups.get(i)).cloned() };
        if filter != self.filter {
            (self.filter, self.lineup, self.row, self.first, self.chip) = (filter, None, 0, 0, None);
            self.guide = Guide::default();
            self.load(cx);
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let Some(chip) = self.chip else {
            return match self.lineup {
                Some(_) => self.channel_key(key, cx),
                None if key == Key::Back => cx.cmds.push(Cmd::Back),
                None => {}
            };
        };
        match key {
            Key::Left => self.chip = Some(chip.saturating_sub(1)),
            Key::Right => self.chip = Some((chip + 1).min(if records(cx) { 3 } else { 2 })),
            Key::Up => cx.cmds.push(Cmd::OpenBar),
            Key::Down if self.len() > 0 => self.chip = None,
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Ok => self.press(chip, cx),
            _ => {}
        }
    }

    /// Menu on a channel opens what is known of its programme.
    fn menu(&mut self, cx: &mut Cx) -> bool {
        self.chip.is_none() && self.about(cx)
    }

    fn plays(&self) -> bool {
        self.chip.is_none() && self.len() > 0
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<LiveData>();
        let present = now();
        data.set_loaded(self.lineup.is_some());
        data.set_empty(self.lineup.as_ref().is_some_and(Vec::is_empty));
        data.set_view(i32::from(self.guide_view));
        data.set_chip(self.chip.filter(|_| cx.focused).map_or(-1, |c| c as i32));
        data.set_group(self.filter.group.as_deref().unwrap_or_default().into());
        data.set_favorites(self.filter.favorites);
        data.set_records(records(cx));
        let (visible, pitch) = self.visible();
        let from = self.first.saturating_sub(1);
        let slots = draw::slots(from, self.len(), visible + 3);
        let rows = slots.into_iter().map(|at| self.row_of(cx, at.unwrap_or(usize::MAX), Time(present))).collect();
        sync(&self.rows, rows);
        data.set_rows(self.rows.clone().into());
        data.set_scroll(self.first as f32 * pitch);
        if self.guide_view {
            self.draw_guide(&data, cx.focused && self.chip.is_none(), present);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(start: i64, end: i64) -> Program {
        let row = serde_json::json!({"startsAt": Time(start).iso(), "endsAt": Time(end).iso(), "title": "p"});
        serde_json::from_value(row).unwrap()
    }

    #[test]
    fn the_guide_focus_walks_programmes_and_ends_on_the_channel() {
        let programs = [program(0, 3000), program(3000, 5000), program(5000, 20_000)];
        let (now, to) = (Time(1000), Time(86_400));
        let go = |at: Option<i64>, right| along(&programs, at.map(Time), right, now, to).map(|t| t.0);
        assert_eq!(go(None, true), Some(1000), "the programme on air first");
        assert_eq!(go(Some(1000), true), Some(3000));
        assert_eq!(go(Some(3000), true), Some(5000));
        assert_eq!(go(Some(5000), false), Some(3000));
        assert_eq!(go(Some(3000), false), Some(1000), "no further back than now");
        assert_eq!(go(Some(1000), false), None);
        assert_eq!(go(None, false), None);
        assert_eq!(go(Some(20_000), true), Some(21_600), "unknown time by half hours");
        assert_eq!(go(Some(21_600), false), Some(20_000));
    }

    #[test]
    fn an_episode_is_named_by_what_is_known() {
        assert_eq!(episode(Some(2), Some(5), Some("Pilot")), "S2 E5 · Pilot");
        assert_eq!(episode(None, Some(5), None), "E5");
        assert_eq!(episode(None, None, None), "");
    }
}
