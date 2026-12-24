//! "Set up buttons": each key is asked for in turn, and the button pressed is kept for it.

use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use fliks_system::input::{Action, Event};
use fliks_system::remotes::{DeviceId, UserMaps};
use slint::{ComponentHandle, Timer, TimerMode};

use super::{Cmd, Cx, Page, remote_key};
use crate::{AppWindow, Note, Screen, WelcomeData};

const KEYS: [Key; 15] = [
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Ok,
    Key::Back,
    Key::Home,
    Key::Menu,
    Key::PlayPause,
    Key::Rewind,
    Key::Forward,
    Key::VolumeUp,
    Key::VolumeDown,
    Key::Mute,
    Key::Power,
];
/// From here many remotes lack the button: OK skips it.
const OPTIONAL: usize = 11;
/// Without a press for this long, the key is skipped.
const IDLE: Duration = Duration::from_secs(20);
/// A button held this long means "cancel".
const HELD: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct LearnPage {
    at: usize,
    /// The remote being set up: the first one that sends a button.
    device: Option<DeviceId>,
    /// The button down, and since when.
    pressed: Option<(u16, Instant)>,
    learnt: Vec<(u16, Key)>,
    timer: Timer,
    over: bool,
    note: Note,
}

/// "Power on", which a TV may send by itself.
const POWER_ON: u16 = 143;

fn unknown(event: &Event) -> bool {
    matches!(event, Event::Button { key: None, action: Action::Press, code, .. } if *code != POWER_ON)
}

/// A button nobody knows, during the first setup: teaching the buttons gives this remote its OK.
pub fn teach_unknown(event: &Event, cx: &mut Cx) -> bool {
    let teach = unknown(event);
    if teach {
        cx.cmds.push(Cmd::Open(Box::new(LearnPage::default())));
    }
    teach
}

impl LearnPage {
    fn skips(&self, maps: &UserMaps, device: DeviceId, code: u16) -> bool {
        let learnt = self.learnt.iter().find(|l| l.0 == code).map(|l| l.1);
        self.at >= OPTIONAL && learnt.or_else(|| maps.key(device, code)) == Some(Key::Ok)
    }

    fn wait(&mut self, cx: &mut Cx) {
        cx.after(&self.timer, TimerMode::SingleShot, IDLE, Self::skip);
    }

    fn advance(&mut self, cx: &mut Cx) {
        self.at += 1;
        if self.at == KEYS.len() {
            self.finish(cx);
        } else {
            self.wait(cx);
        }
    }

    fn skip(&mut self, cx: &mut Cx) {
        // Nobody is pressing anything: leave rather than walk through every key.
        if self.learnt.is_empty() && self.at >= 1 {
            self.over = true;
            return cx.cmds.push(Cmd::Back);
        }
        self.advance(cx);
    }

    fn finish(&mut self, cx: &mut Cx) {
        if let Some(device) = self.device {
            let mut maps = cx.maps.write().unwrap_or_else(|e| e.into_inner());
            let Some(learnt) = learnt_maps(&maps, device, &self.learnt) else {
                drop(maps);
                (self.at, self.device, self.note) = (0, None, Note::NeededButtons);
                self.learnt.clear();
                return self.wait(cx);
            };
            *maps = learnt;
            if cx.prefs.save_maps(&maps).is_err() {
                cx.cmds.push(Cmd::ActionFailed);
            }
        }
        self.over = true;
        cx.cmds.push(Cmd::Back);
    }
}

/// `maps` with what was pressed, unless an arrow, OK or Back would be left without a button.
fn learnt_maps(maps: &UserMaps, device: DeviceId, learnt: &[(u16, Key)]) -> Option<UserMaps> {
    let mut new = maps.clone();
    for &(code, key) in learnt {
        new.learn(device, code, key);
    }
    let needed = [Key::Up, Key::Down, Key::Left, Key::Right, Key::Ok, Key::Back];
    let kept = needed.iter().all(|&k| {
        learnt.iter().any(|&(code, _)| new.key(device, code) == Some(k))
            || !learnt.iter().any(|&(code, _)| maps.key(device, code) == Some(k))
    });
    kept.then_some(new)
}

impl Page for LearnPage {
    fn screen(&self) -> Screen {
        Screen::Welcome
    }

    fn load(&mut self, cx: &mut Cx) {
        self.wait(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if key == Key::Back {
            cx.cmds.push(Cmd::Back);
        }
    }

    fn input(&mut self, event: &Event, cx: &mut Cx) -> bool {
        let &Event::Button { device, code, action, .. } = event else { return false };
        if self.over || self.device.is_some_and(|d| d != device) {
            return true;
        }
        match action {
            Action::Press => {
                self.pressed = Some((code, Instant::now()));
                self.wait(cx);
            }
            Action::Repeat => {
                if self.pressed.is_some_and(|(_, since)| since.elapsed() >= HELD) {
                    self.over = true;
                    cx.cmds.push(Cmd::Back);
                }
            }
            Action::Release => {
                // A release without its press is the button that opened this page.
                if self.pressed.take().is_none_or(|(down, _)| down != code) {
                    return true;
                }
                let skips = self.skips(&cx.maps.read().unwrap_or_else(|e| e.into_inner()), device, code);
                if skips {
                    self.advance(cx);
                } else if !self.learnt.iter().any(|l| l.0 == code) {
                    self.device = Some(device);
                    self.learnt.push((code, KEYS[self.at]));
                    self.advance(cx);
                }
            }
        }
        true
    }

    fn render(&mut self, window: &AppWindow, _cx: &mut Cx) {
        let data = window.global::<WelcomeData>();
        let at = self.at.min(KEYS.len() - 1);
        data.set_learning(true);
        data.set_key(remote_key(KEYS[at]));
        data.set_note(self.note);
        data.set_step(at as i32 + 1);
        data.set_steps(KEYS.len() as i32);
        data.set_optional(at >= OPTIONAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_press_nobody_knows_opens_it() {
        let press = |code, key, action| Event::Button { device: DeviceId { vendor: 1, product: 2 }, code, key, action };
        assert!(unknown(&press(400, None, Action::Press)));
        assert!(!unknown(&press(POWER_ON, None, Action::Press)), "a TV coming on");
        assert!(!unknown(&press(103, Some(Key::Up), Action::Press)) && !unknown(&press(400, None, Action::Release)));
    }

    #[test]
    fn ok_skips_only_the_buttons_a_remote_may_lack() {
        let id = DeviceId { vendor: 1, product: 2 };
        let maps = UserMaps::default();
        let mut page = LearnPage { at: OPTIONAL - 1, learnt: vec![(400, Key::Ok)], ..LearnPage::default() };
        assert!(!page.skips(&maps, id, 400));
        for at in OPTIONAL..KEYS.len() {
            page.at = at;
            assert!(page.skips(&maps, id, 400), "the OK just taught");
            assert!(page.skips(&maps, id, 96), "an OK already known");
            assert!(!page.skips(&maps, id, 115));
        }
        let learnt = learnt_maps(&maps, id, &[(401, Key::VolumeUp), (402, Key::Power)]).unwrap();
        assert_eq!([learnt.key(id, 401), learnt.key(id, 402)], [Some(Key::VolumeUp), Some(Key::Power)]);
    }

    #[test]
    fn a_mapping_that_loses_ok_or_an_arrow_is_refused() {
        let id = DeviceId { vendor: 1, product: 2 };
        let maps = UserMaps::default();
        // The OK button given to Menu, OK itself skipped.
        assert_eq!(learnt_maps(&maps, id, &[(96, Key::Menu)]), None);
        assert_eq!(learnt_maps(&maps, id, &[(103, Key::Down)]), None);
        // Swapped with another: both still there.
        assert!(learnt_maps(&maps, id, &[(96, Key::Menu), (139, Key::Ok)]).is_some());
        assert!(learnt_maps(&maps, id, &[(115, Key::PlayPause)]).is_some());
    }
}
