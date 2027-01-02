//! Commands from the other Fliks apps, applied as the same actions a remote control takes.

use std::rc::Rc;

use fliks_core::api::{Client, Error, Result};
use fliks_core::keyboard;
use fliks_core::models::{Kind, Media};
use fliks_core::music;
use fliks_core::music::player::Start;
use fliks_core::playback::Status;
use fliks_core::remote::{self, Action, Answer, Asked, Event, Listen, Load, ScreenState, TypedField};
use fliks_core::watch_queue;
use slint::Timer;

use super::volume::Level;
use super::{App, with};
use crate::pages::player::{AGAIN, Ahead, Leave, Target};
use crate::pages::{Cmd, Field, title};
use crate::{Failure, Screen, Transition};

impl App {
    /// What the heartbeat says of this device.
    pub fn status(&self) -> Status {
        let Level { value, muted } = self.volume.level();
        let answer = self.answer.clone().filter(|a| a.id.turn == self.cx.client.turn());
        let volume_fixed = self.tv_holds_volume() || self.video.sends_sound_raw();
        let karaoke = self.cx.music.as_ref().map(|m| m.karaoke.told()).unwrap_or_default();
        Status { volume: value, muted, volume_fixed, answer, karaoke }
    }

    pub fn remote(&mut self, event: Event) {
        let (id, action) = match event {
            // It was for the account that left.
            Event::Command { id, .. } if id.turn != self.cx.client.turn() => return,
            // Before `used` and `wake` below: a press on a sleeping box only wakes it.
            Event::Command { action: Action::Key(key), .. } => return self.key(key),
            Event::Command { action: Action::Text { field, text, submit }, .. } => return self.phone_text(&field, text, submit),
            Event::Command { id, action } => (id, action),
            Event::Superseded(sid) => {
                self.cx.music.iter().for_each(|m| m.music.taken_over(&sid));
                return self.playing.iter().for_each(|p| p.taken_over(&sid));
            }
            Event::QueueChanged => return self.read_queue(),
            Event::Reachable => {
                self.cx.client.accept_queue();
                // The server may have been updated, or was away at the start.
                self.probe_parties();
                self.read_queue();
                self.cx.images.retry_failed();
                return self.ask_again(std::time::Duration::ZERO);
            }
        };
        self.used();
        if wakes(&action) {
            self.wake();
            // What it asks for would play behind the app.
            self.back_from_tv_app();
        }
        match action {
            // The account is changing.
            Action::Load(_) | Action::Listen(_) if self.nav.top().is_some_and(|e| e.page.screen() == Screen::Loading) => {
                self.settle(id, Some("busy"))
            }
            Action::Listen(listen) => self.look_up(id, listen),
            Action::Load(load) => {
                self.bar = None;
                self.dismiss();
                self.begin(id, Target { media: load.media, episode: load.episode }, load);
            }
            // Never over a player; the sender does not wait for an answer.
            Action::Browse { media, series } => {
                if self.playing.is_none() && self.confirm.is_none() && self.signed_in() {
                    let kind = if series { Kind::Series } else { Kind::Movie };
                    self.nav.unwind();
                    self.open(title(Media { id: media, kind, ..Media::default() }), Transition::Forward);
                }
            }
            Action::Stop if self.playing.is_some() => {
                self.cx.sought.forget();
                self.settle(id, None);
                self.close_player();
            }
            Action::Stop if self.cx.music.is_some() || self.cx.sought.any() => {
                self.end_music();
                self.settle(id, None);
            }
            // The TV holds the volume: the box's own level stays whole under it.
            Action::Volume(_) | Action::Mute(_) if self.tv_holds_volume() => self.settle(id, Some("unsupported_action")),
            Action::Volume(level) => {
                let done = self.set_level(Level { value: (level.clamp(0.0, 1.0) * 100.0).round() as u8, muted: false });
                self.settle(id, (!done).then_some("unsupported_action"));
            }
            Action::Mute(muted) => {
                let done = self.set_level(Level { muted, ..self.volume.level() });
                self.settle(id, (!done).then_some("unsupported_action"));
            }
            action => {
                let done = match self.playing.as_mut() {
                    Some(session) => session.command(action, &self.cx.client, &mut self.memory, &mut self.video),
                    None => self.music_command(action).map(|()| None),
                };
                if let Ok(Some(Leave::Next(target))) = done {
                    self.playing.iter_mut().for_each(|p| p.pass(target));
                    return self.begin(id, target, Load::default());
                }
                let refused = done.as_ref().err().copied();
                self.leave(done.ok().flatten());
                // First what it changed, so that the answer comes with it.
                self.player_tick();
                self.music_tick();
                self.settle(id, refused);
            }
        }
    }

    /// The player's change of the queue: shown at once, then what the server holds.
    pub(crate) fn edit_queue(&mut self, edit: impl FnOnce(&mut Ahead), write: impl FnOnce(&Client) -> Result<()> + Send + 'static) {
        if let Some(queue) = self.cx.queue() {
            let mut queue = (**queue).clone();
            edit(&mut queue);
            let queue = Rc::new(queue);
            self.cx.queue = Some((self.cx.client.turn(), queue.clone()));
            self.playing.iter_mut().for_each(|p| p.read_ahead(Some(queue.clone())));
        }
        // A read on its way would show the queue of before.
        self.queue_reads += 1;
        let client = self.cx.client.clone();
        std::thread::spawn(move || {
            let done = write(&client);
            let _ = slint::invoke_from_event_loop(move || {
                with(|a| {
                    match done {
                        Ok(()) => {}
                        Err(Error::SignedOut) => a.cx.cmds.push(Cmd::SignIn),
                        Err(_) => a.cx.cmds.push(Cmd::ActionFailed),
                    }
                    a.read_queue();
                    // What the page under the panel shows of the queue.
                    a.changed(0);
                });
            });
        });
    }

    /// Reads the account's queue again, for the pages and the player; a failure keeps what was read.
    pub(crate) fn read_queue(&mut self) {
        self.queue_reads += 1;
        let (read, client) = (self.queue_reads, self.cx.client.clone());
        std::thread::spawn(move || {
            let turn = client.turn();
            let queue = watch_queue::read(&client);
            let _ = slint::invoke_from_event_loop(move || {
                with(|a| {
                    // A later read is on its way.
                    if a.queue_reads != read {
                        return;
                    }
                    let queue = match queue {
                        Ok(queue) => queue.map(|q| Rc::new(Ahead::of(q))),
                        Err(e) if e.passes() => {
                            return Timer::single_shot(AGAIN, move || {
                                with(|a| {
                                    if a.queue_reads == read {
                                        a.read_queue()
                                    }
                                })
                            });
                        }
                        Err(_) => return,
                    };
                    // A home left open shows it at its next rest.
                    a.nav.due_again(0);
                    a.cx.queue = queue.clone().map(|q| (turn, q));
                    a.playing.iter_mut().for_each(|p| p.read_ahead(queue.clone()));
                });
            });
        });
    }

    /// The text field on screen and its id.
    fn field(&mut self) -> Option<(String, Field<'_>)> {
        if self.playing.is_some() || self.confirm.is_some() || self.on_tv_app() || self.asleep() {
            return None;
        }
        let entry = self.nav.top_mut().filter(|e| e.failure == Failure::None)?;
        let field = entry.page.field()?;
        Some((self.asked.1.to_string(), field))
    }

    /// What a phone typed, taken as the page's own keyboard would.
    fn phone_text(&mut self, id: &str, text: String, submit: bool) {
        let Some((_, field)) = self.field().filter(|(open, _)| open == id) else { return };
        let changed = field.keyboard.text != text;
        field.keyboard.text = text;
        let enter = field.keyboard.enter();
        self.wake();
        self.bar = None;
        self.typist.moved();
        let Some(entry) = self.nav.top_mut() else { return };
        self.cx.id = entry.id;
        if changed {
            entry.page.text_event(keyboard::Event::Changed, &mut self.cx);
        }
        if submit {
            entry.page.text_event(enter, &mut self.cx);
        }
    }

    pub(super) fn say_screen(&mut self) {
        let asked = self.nav.top_mut().and_then(|e| Some((e.id, e.page.field()?.kind)));
        let new = asked.is_some() && asked != self.asked.0;
        self.asked = (asked, self.asked.1 + u64::from(new));
        let active = self.signed_in() && self.in_use();
        let field = self.field().filter(|_| active);
        let field = field.map(|(id, f)| TypedField::new(id, f.kind, f.secret, &f.keyboard.text));
        // The thread ends with the app only.
        let _ = self.screens.send(ScreenState { active, field });
    }

    /// The first heartbeat of the new playback answers the command.
    fn begin(&mut self, id: Asked, target: Target, load: Load) {
        if let Some(session) = self.playing.as_mut() {
            session.watched();
        }
        self.answer = Some(Answer { id: id.clone(), refused: None });
        self.launch(target, Some(id), load, None);
    }

    /// Finds the songs, then plays them; a play asked for in the meantime wins.
    fn look_up(&mut self, id: Asked, listen: Listen) {
        let number = self.cx.sought.begin_for(id.clone());
        let client = self.cx.client.clone();
        std::thread::spawn(move || {
            let found = music::asked(&client, id.turn, &listen);
            let _ = slint::invoke_from_event_loop(move || {
                with(|a| {
                    if !a.cx.sought.awaits(number) {
                        return;
                    }
                    let Ok(Some((queue, at))) = found else {
                        a.cx.sought.end(number);
                        return a.settle(id, Some("load_failed"));
                    };
                    // The film releases its session first.
                    a.close_player_then(move |a| {
                        if a.cx.sought.end(number) {
                            a.bar = None;
                            a.dismiss();
                            a.answer = Some(Answer { id: id.clone(), refused: None });
                            a.start_music(queue, Start { at: Some(at), paused: listen.paused }, Some(id));
                        }
                    });
                });
            });
        });
    }

    /// Told by the running playback's heartbeat, else on its own.
    pub fn settle(&mut self, id: Asked, refused: Option<&'static str>) {
        let answer = Answer { id, refused };
        self.answer = Some(answer.clone());
        // A channel has no heartbeat to tell it by.
        if self.video.has_picture() && !self.watches_live() {
            return self.report();
        }
        self.acknowledge(answer);
    }

    /// A change of account waits for it.
    fn acknowledge(&mut self, answer: Answer) {
        let client = self.cx.client.clone();
        self.closing.retain(|c| !c.is_finished());
        self.closing.push(std::thread::spawn(move || remote::acknowledge(&client, &answer)));
    }

    /// Answers the loads that something else came before.
    pub fn refuse_void(&mut self) {
        for id in self.cx.sought.void() {
            self.acknowledge(Answer { id, refused: Some("cancelled") });
        }
    }

    pub fn report(&mut self) {
        let status = self.status();
        self.cx.music.iter_mut().for_each(|m| m.music.report(status.clone()));
        self.playing.iter().for_each(|p| p.report(status.clone()));
    }
}

/// Only what puts something on screen or in the speakers brings the box out of standby.
fn wakes(action: &Action) -> bool {
    matches!(
        action,
        Action::Load(_)
            | Action::Listen(_)
            | Action::Browse { .. }
            | Action::Play
            | Action::Toggle
            | Action::Next
            | Action::Karaoke { stage: Some(true), .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_sent_from_a_phone_wakes_the_box_like_a_film() {
        assert!(wakes(&Action::Listen(Listen::default())) && wakes(&Action::Load(Load::default())));
        assert!(!wakes(&Action::Pause) && !wakes(&Action::Mute(true)));
    }
}
