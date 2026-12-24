//! Commands from the other Fliks apps, applied as the same actions a remote control takes.

use fliks_core::models::{Kind, Media};
use fliks_core::playback::Status;
use fliks_core::remote::{self, Action, Answer, Event, Load};

use super::App;
use super::volume::Level;
use crate::pages::player::{Leave, Target};
use crate::pages::title;
use crate::{Screen, Transition};

impl App {
    /// What the heartbeat says of this device.
    pub fn status(&self) -> Status {
        let Level { value, muted } = self.volume.level();
        Status { volume: value, muted, answer: self.answer.clone() }
    }

    pub fn remote(&mut self, event: Event) {
        let (id, action) = match event {
            Event::Command { id, action } => (id, action),
            Event::Superseded(sid) => {
                self.cx.music.iter().for_each(|m| m.music.taken_over(&sid));
                return self.playing.iter().for_each(|p| p.taken_over(&sid));
            }
        };
        match action {
            // The account is changing.
            Action::Load(_) if self.nav.top().is_some_and(|e| e.page.screen() == Screen::Loading) => self.settle(id, Some("busy")),
            Action::Load(load) => {
                (self.bar, self.confirm) = (None, None);
                self.begin(id, Target { media: load.media, episode: load.episode }, load);
            }
            // Never over a player; the sender does not wait for an answer.
            Action::Browse { media, series } => {
                if self.playing.is_none() && self.confirm.is_none() && self.signed_in() {
                    let kind = if series { Kind::Series } else { Kind::Movie };
                    self.bar = None;
                    self.nav.unwind();
                    self.open(title(Media { id: media, kind, ..Media::default() }), Transition::Forward);
                }
            }
            Action::Stop if self.playing.is_some() => {
                self.settle(id, None);
                self.close_player();
            }
            Action::Stop if self.cx.music.is_some() => {
                self.end_music();
                self.settle(id, None);
            }
            Action::Volume(level) => {
                self.set_level(Level { value: (level.clamp(0.0, 1.0) * 100.0).round() as u8, muted: false });
                self.settle(id, None);
            }
            Action::Mute(muted) => {
                self.set_level(Level { muted, ..self.volume.level() });
                self.settle(id, None);
            }
            action => {
                let done = match self.playing.as_mut() {
                    Some(session) => session.command(action, &self.cx.client, &mut self.memory, &mut self.video),
                    None => self.music_command(action).map(|()| None),
                };
                if let Ok(Some(Leave::Next(target))) = done {
                    return self.begin(id, target, Load::default());
                }
                // First what it changed, so that the answer comes with it.
                self.player_tick();
                self.music_tick();
                self.settle(id, done.err());
            }
        }
    }

    /// The first heartbeat of the new playback answers the command.
    fn begin(&mut self, id: String, target: Target, load: Load) {
        self.answer = Some(Answer { id: id.clone(), refused: None });
        self.launch(target, Some(id), load);
    }

    /// Told by the running playback's heartbeat, else on its own.
    pub fn settle(&mut self, id: String, refused: Option<&'static str>) {
        let answer = Answer { id, refused };
        self.answer = Some(answer.clone());
        if self.video.has_picture() {
            return self.report();
        }
        let client = self.cx.client.clone();
        std::thread::spawn(move || remote::acknowledge(&client, &answer));
    }

    pub fn report(&mut self) {
        let status = self.status();
        self.cx.music.iter_mut().for_each(|m| m.music.report(status.clone()));
        self.playing.iter().for_each(|p| p.report(status.clone()));
    }
}
