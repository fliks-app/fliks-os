//! One programme of the guide: what it is, watching its channel and recording it.

use std::rc::Rc;

use fliks_core::api::{Client, Error, Result};
use fliks_core::focus::Key;
use fliks_core::livetv::{self, Channel, Filter, Program, Recordings, Refusal, State};
use slint::{ComponentHandle, VecModel};

use super::live::{episode, hours};
use super::{Cmd, Cx, Page};
use crate::draw::{self, now, sync};
use crate::{AppWindow, LiveButton, Message, ProgramData, Screen};

pub struct ProgramPage {
    channel: Channel,
    program: Program,
    filter: Filter,
    recordings: Recordings,
    /// The dialog open is about the series, not this airing.
    ending: bool,
    buttons: Vec<LiveButton>,
    focus: usize,
    model: Rc<VecModel<LiveButton>>,
}

impl ProgramPage {
    pub fn new(channel: Channel, program: Program, filter: Filter) -> Self {
        Self {
            channel,
            program,
            filter,
            recordings: Recordings::default(),
            ending: false,
            buttons: Vec::new(),
            focus: 0,
            model: Rc::default(),
        }
    }

    fn lay(&mut self, cx: &Cx) {
        let libraries = cx.live.as_ref().and_then(|s| s.recording.as_ref());
        let mut buttons = vec![LiveButton::Watch];
        if let Some(libraries) = libraries.filter(|_| self.program.ends_at.0 > now()) {
            let takes = libraries.takes(self.channel.restricted);
            match self.recordings.mine(self.channel.id, self.program.starts_at) {
                Some(r) if r.active() => buttons.push(LiveButton::CancelRecord),
                Some(_) => buttons.push(LiveButton::Recorded),
                None if takes => buttons.push(LiveButton::Record),
                None => buttons.push(LiveButton::NoLibrary),
            }
            if self.recordings.rule(self.channel.id, &self.program.title).is_some() {
                buttons.push(LiveButton::CancelSeries);
            } else if takes {
                buttons.push(LiveButton::RecordSeries);
            }
        }
        buttons.push(if self.channel.favorite { LiveButton::Unfavorite } else { LiveButton::Favorite });
        self.focus = self.focus.min(buttons.len() - 1);
        self.buttons = buttons;
    }

    fn read(&mut self, cx: &mut Cx) {
        cx.extra(livetv::recordings, |page: &mut Self, cx, found| {
            page.recordings = found;
            page.lay(cx);
        });
    }

    fn record(&mut self, series: bool, cx: &mut Cx) {
        let (channel, starts) = (self.channel.id, self.program.starts_at);
        cx.changing(
            move |c| Ok(livetv::record(c, channel, starts, series)),
            move |page: &mut Self, cx, answer| {
                let toast = match answer.unwrap_or(Err(Refusal::Other(None))) {
                    Ok(false) => Message::RecordingPlanned,
                    Ok(true) => Message::NoTuner,
                    Err(Refusal::NoLibrary) => Message::NoRecordingFolder,
                    Err(Refusal::NoAccess) => Message::RecordingDenied,
                    Err(Refusal::Other(Some(Error::SignedOut))) => return cx.cmds.push(Cmd::SignIn),
                    Err(Refusal::Other(_)) => Message::Failed,
                };
                cx.cmds.push(Cmd::Toast(toast));
                page.read(cx);
            },
        );
    }

    fn change(cx: &mut Cx, work: impl FnOnce(&Client) -> Result<()> + Send + 'static) {
        cx.changing(work, |page: &mut Self, cx, answer| match answer {
            Ok(()) => page.read(cx),
            Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
            Err(_) => cx.cmds.push(Cmd::ActionFailed),
        });
    }

    /// Cancels this airing's recording.
    fn cancel(&mut self, cx: &mut Cx) {
        if let Some(id) = self.recordings.of(self.channel.id, self.program.starts_at).map(|r| r.id) {
            Self::change(cx, move |c| livetv::delete(c, id));
        }
    }

    fn cancel_series(&mut self, cx: &mut Cx) {
        if let Some(id) = self.recordings.rule(self.channel.id, &self.program.title).map(|r| r.id) {
            Self::change(cx, move |c| livetv::delete_rule(c, id));
        }
    }

    /// What runs is lost: asked first.
    fn ask(&mut self, series: bool, cx: &mut Cx) {
        self.ending = series;
        cx.cmds.push(Cmd::AskRecording { name: self.program.title.clone(), series });
    }

    fn press(&mut self, cx: &mut Cx) {
        let Some(&button) = self.buttons.get(self.focus) else { return };
        match button {
            LiveButton::Watch => cx.cmds.push(Cmd::Live { channel: self.channel.id, filter: self.filter.clone() }),
            LiveButton::Record => self.record(false, cx),
            LiveButton::RecordSeries => self.record(true, cx),
            LiveButton::CancelRecord => match self.recordings.of(self.channel.id, self.program.starts_at) {
                Some(r) if r.state == State::Recording => self.ask(false, cx),
                _ => self.cancel(cx),
            },
            LiveButton::CancelSeries => match self.recordings.rule(self.channel.id, &self.program.title) {
                Some(rule) if rule.recording() => self.ask(true, cx),
                _ => self.cancel_series(cx),
            },
            LiveButton::Favorite | LiveButton::Unfavorite => {
                let (id, on) = (self.channel.id, !self.channel.favorite);
                self.channel.favorite = on;
                Self::change(cx, move |c| livetv::set_favorite(c, id, on));
                self.lay(cx);
            }
            LiveButton::Recorded | LiveButton::NoLibrary => {}
        }
    }
}

impl Page for ProgramPage {
    fn screen(&self) -> Screen {
        Screen::Program
    }

    fn load(&mut self, cx: &mut Cx) {
        self.lay(cx);
        if cx.live.as_ref().is_some_and(|s| s.recording.is_some()) {
            self.read(cx);
        }
    }

    /// The player may have recorded it meanwhile.
    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        self.load(cx);
    }

    /// The dialog's yes.
    fn chosen(&mut self, _index: usize, cx: &mut Cx) {
        if self.ending {
            self.cancel_series(cx);
        } else {
            self.cancel(cx);
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Left => self.focus = self.focus.saturating_sub(1),
            Key::Right => self.focus = (self.focus + 1).min(self.buttons.len().saturating_sub(1)),
            Key::Ok => self.press(cx),
            Key::PlayPause | Key::Play => cx.cmds.push(Cmd::Live { channel: self.channel.id, filter: self.filter.clone() }),
            _ => {}
        }
    }

    fn plays(&self) -> bool {
        true
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<ProgramData>();
        let (p, present) = (&self.program, now());
        data.set_title(p.title.as_str().into());
        data.set_channel(self.channel.name.as_str().into());
        let (day, date) = draw::day(p.starts_at.0);
        data.set_day(day);
        data.set_date(date.into());
        data.set_time(hours(p).into());
        data.set_episode(episode(p.season_number, p.episode_number, p.subtitle.as_deref()).into());
        data.set_text(p.description.as_deref().unwrap_or_default().into());
        let on = p.starts_at.0 <= present && present < p.ends_at.0;
        let progress = (present - p.starts_at.0) as f32 / (p.ends_at.0 - p.starts_at.0).max(1) as f32;
        data.set_progress(if on { progress } else { -1.0 });
        sync(&self.model, self.buttons.clone());
        data.set_buttons(self.model.clone().into());
        data.set_focus(if cx.focused { self.focus as i32 } else { -1 });
        let recording = self.recordings.mine(self.channel.id, p.starts_at);
        data.set_conflict(recording.is_some_and(|r| r.plan.as_ref().is_some_and(|p| p.status == "conflict")));
    }
}
