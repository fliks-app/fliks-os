//! Teaching buttons: one action from the settings, or the six that get around on a new remote.

use std::time::Duration;

use fliks_core::focus::Key;
use fliks_system::input::{Action, Event};
use fliks_system::remotes::{DeviceId, UserMaps};
use slint::{ComponentHandle, Timer, TimerMode};

use super::buttons::{KEYS, remotes};
use super::{Cmd, Cx, Page, remote_key};
use crate::{AppWindow, LearnPhase, RemoteKey, Screen, WelcomeData};

/// Nothing works without them.
const NEEDED: [Key; 6] = [Key::Up, Key::Down, Key::Left, Key::Right, Key::Ok, Key::Back];
/// Seconds without a press.
const IDLE: u32 = 15;
const READY: Duration = Duration::from_secs(2);
/// "Power on" and "Sleep", which a TV may send by itself.
const POWER_ON: u16 = 143;
const TV_SLEEP: u16 = 142;
const TV: DeviceId = DeviceId { vendor: 0, product: 0 };

/// What the page below is told when nothing was kept.
pub const TIMED_OUT: usize = 0;
const UNDONE: usize = 1;

enum Phase {
    Waiting,
    /// Saved already: `undo` is how the buttons were before.
    Recorded {
        device: DeviceId,
        before: Option<Key>,
        undo: UserMaps,
        undo_focused: bool,
    },
    Already,
    /// The six are taught.
    Ready,
}

pub struct LearnPage {
    /// One action of the settings; `None` asks the six of a new remote in turn.
    single: Option<Key>,
    phase: Phase,
    /// The button down.
    pressed: Option<u16>,
    seconds: u32,
    /// What the button just pressed is already for.
    refused: Option<Key>,
    /// The new remote: the first one that sends a button.
    device: Option<DeviceId>,
    learnt: Vec<(u16, Key)>,
    names: Vec<(DeviceId, String)>,
    timer: Timer,
    over: bool,
}

/// What a button asks of the page.
#[derive(Debug, PartialEq, Eq)]
enum Ask {
    Nothing,
    /// A press or a refusal: the count starts again.
    Wait,
    /// The six are all taught.
    Finish,
}

fn unknown(event: &Event) -> bool {
    matches!(event, Event::Button { key: None, action: Action::Press, code, .. } if *code != POWER_ON)
}

/// A button nobody knows, during the first setup: teaching the buttons gives this remote its OK.
pub fn teach_unknown(event: &Event, cx: &mut Cx) -> bool {
    let teach = unknown(event);
    if teach {
        cx.cmds.push(Cmd::Open(Box::new(LearnPage::new(None))));
    }
    teach
}

/// `maps` with what was pressed, unless an arrow, OK or Back would be left without a button.
fn learnt_maps(maps: &UserMaps, device: DeviceId, learnt: &[(u16, Key)]) -> Option<UserMaps> {
    let mut new = maps.clone();
    for &(code, key) in learnt {
        new.learn(device, code, key);
    }
    let kept = NEEDED.iter().all(|&k| {
        learnt.iter().any(|&(code, _)| new.key(device, code) == Some(k))
            || !learnt.iter().any(|&(code, _)| maps.key(device, code) == Some(k))
    });
    kept.then_some(new)
}

/// The action `code` is the only taught button for, among those nothing works without.
fn only_for(maps: &UserMaps, device: DeviceId, code: u16) -> Option<Key> {
    let before = maps.key(device, code).filter(|k| NEEDED.contains(k))?;
    (!maps.taught(device, before).any(|other| other != code)).then_some(before)
}

impl LearnPage {
    fn new(single: Option<Key>) -> Self {
        Self {
            single,
            phase: Phase::Waiting,
            pressed: None,
            seconds: IDLE,
            refused: None,
            device: None,
            learnt: Vec::new(),
            names: Vec::new(),
            timer: Timer::default(),
            over: false,
        }
    }

    pub fn single(key: Key) -> Self {
        Self::new(Some(key))
    }

    fn asked(&self) -> Key {
        self.single.unwrap_or_else(|| KEYS[self.learnt.len().min(NEEDED.len() - 1)])
    }

    /// Takes a button while one is waited for.
    fn button(&mut self, maps: &mut UserMaps, device: DeviceId, code: u16, action: Action) -> Ask {
        let ignored = code == POWER_ON || code == TV_SLEEP && device == TV;
        if self.over || ignored || self.device.is_some_and(|d| d != device) {
            return Ask::Nothing;
        }
        match action {
            Action::Press => {
                self.pressed = Some(code);
                Ask::Wait
            }
            Action::Repeat => Ask::Nothing,
            // A release without its press is the button that opened this page.
            Action::Release if self.pressed.take().is_none_or(|down| down != code) => Ask::Nothing,
            Action::Release => self.released(maps, device, code),
        }
    }

    fn released(&mut self, maps: &mut UserMaps, device: DeviceId, code: u16) -> Ask {
        let Some(key) = self.single else {
            self.refused = self.learnt.iter().find(|l| l.0 == code).map(|l| l.1);
            if self.refused.is_none() {
                self.device = Some(device);
                self.learnt.push((code, self.asked()));
            }
            return if self.learnt.len() == NEEDED.len() { Ask::Finish } else { Ask::Wait };
        };
        let before = maps.key(device, code);
        if before == Some(key) {
            self.phase = Phase::Already;
        } else if let Some(only) = only_for(maps, device, code) {
            self.refused = Some(only);
        } else {
            let undo = maps.clone();
            maps.learn(device, code, key);
            self.phase = Phase::Recorded { device, before, undo, undo_focused: false };
        }
        Ask::Wait
    }

    fn wait(&mut self, cx: &mut Cx) {
        self.seconds = IDLE;
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_secs(1), Self::count);
    }

    fn count(&mut self, cx: &mut Cx) {
        // A button held down is being pressed, not waited for.
        if !matches!(self.phase, Phase::Waiting) || self.pressed.is_some() || self.over {
            return;
        }
        self.seconds -= 1;
        if self.seconds > 0 {
            return;
        }
        if self.single.is_some() {
            self.over = true;
            cx.cmds.push(Cmd::Chosen(TIMED_OUT));
        } else if self.learnt.len() == NEEDED.len() - 1 {
            // A remote without Back keeps the five others.
            self.finish(cx);
        } else {
            self.leave(cx);
        }
    }

    fn leave(&mut self, cx: &mut Cx) {
        self.over = true;
        cx.cmds.push(Cmd::Back);
    }

    fn finish(&mut self, cx: &mut Cx) {
        let Some(device) = self.device else { return self.leave(cx) };
        let mut maps = cx.maps.write().unwrap_or_else(|e| e.into_inner());
        let Some(learnt) = learnt_maps(&maps, device, &self.learnt) else {
            drop(maps);
            return self.leave(cx);
        };
        *maps = learnt;
        if cx.prefs.save_maps(&maps).is_err() {
            cx.cmds.push(Cmd::ActionFailed);
        }
        drop(maps);
        self.phase = Phase::Ready;
        cx.after(&self.timer, TimerMode::SingleShot, READY, Self::leave);
    }
}

impl Page for LearnPage {
    fn screen(&self) -> Screen {
        Screen::Welcome
    }

    fn load(&mut self, cx: &mut Cx) {
        self.wait(cx);
        let (sys, french) = (cx.sys.clone(), cx.prefs.french());
        cx.run(move || remotes(sys.as_ref(), french), |page: &mut Self, _, names| page.names = names);
    }

    /// Only once a button was recorded: until then every button is the answer.
    fn key(&mut self, key: Key, cx: &mut Cx) {
        if self.over {
            return;
        }
        match &mut self.phase {
            Phase::Recorded { undo_focused, undo, .. } => match key {
                Key::Left => *undo_focused = false,
                Key::Right => *undo_focused = true,
                Key::Ok if *undo_focused => {
                    let mut maps = cx.maps.write().unwrap_or_else(|e| e.into_inner());
                    *maps = undo.clone();
                    if cx.prefs.save_maps(&maps).is_err() {
                        cx.cmds.push(Cmd::ActionFailed);
                    }
                    self.over = true;
                    cx.cmds.push(Cmd::Chosen(UNDONE));
                }
                Key::Ok | Key::Back => self.leave(cx),
                _ => {}
            },
            Phase::Already if matches!(key, Key::Ok | Key::Back) => self.leave(cx),
            _ => {}
        }
    }

    fn input(&mut self, event: &Event, cx: &mut Cx) -> bool {
        let &Event::Button { device, code, action, .. } = event else { return false };
        if matches!(self.phase, Phase::Recorded { .. } | Phase::Already) {
            return false;
        }
        if matches!(self.phase, Phase::Ready) {
            return true;
        }
        let maps = cx.maps.clone();
        let mut maps = maps.write().unwrap_or_else(|e| e.into_inner());
        let ask = self.button(&mut maps, device, code, action);
        if matches!(self.phase, Phase::Recorded { .. }) && cx.prefs.save_maps(&maps).is_err() {
            cx.cmds.push(Cmd::ActionFailed);
        }
        drop(maps);
        match ask {
            Ask::Nothing => {}
            Ask::Wait => self.wait(cx),
            Ask::Finish => self.finish(cx),
        }
        true
    }

    fn render(&mut self, window: &AppWindow, _cx: &mut Cx) {
        let data = window.global::<WelcomeData>();
        let shown = |key: Option<Key>| key.map_or(RemoteKey::None, remote_key);
        let (phase, before, device, undo_focused) = match &self.phase {
            Phase::Waiting => (LearnPhase::Waiting, None, None, false),
            Phase::Recorded { device, before, undo_focused, .. } => (LearnPhase::Recorded, *before, Some(*device), *undo_focused),
            Phase::Already => (LearnPhase::Already, None, None, false),
            Phase::Ready => (LearnPhase::Ready, None, None, false),
        };
        let name = self.names.iter().find(|n| Some(n.0) == device).map_or("", |n| n.1.as_str());
        data.set_learning(true);
        data.set_phase(phase);
        data.set_round(self.single.is_none());
        data.set_key(if matches!(self.phase, Phase::Ready) { RemoteKey::None } else { remote_key(self.asked()) });
        data.set_before(shown(before));
        data.set_refused(shown(self.refused));
        data.set_last(shown(self.learnt.last().map(|l| l.1)));
        data.set_undo_focused(undo_focused);
        data.set_device(name.into());
        data.set_step(self.learnt.len() as i32 + 1);
        data.set_steps(NEEDED.len() as i32);
        data.set_seconds(self.seconds as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REMOTE: DeviceId = DeviceId { vendor: 1, product: 2 };

    #[test]
    fn only_a_press_nobody_knows_opens_it() {
        let press = |code, key, action| Event::Button { device: REMOTE, code, key, action };
        assert!(unknown(&press(400, None, Action::Press)));
        assert!(!unknown(&press(POWER_ON, None, Action::Press)), "a TV coming on");
        assert!(!unknown(&press(103, Some(Key::Up), Action::Press)) && !unknown(&press(400, None, Action::Release)));
    }

    fn tap(page: &mut LearnPage, maps: &mut UserMaps, code: u16) -> Ask {
        assert_eq!(page.button(maps, REMOTE, code, Action::Press), Ask::Wait);
        page.button(maps, REMOTE, code, Action::Release)
    }

    #[test]
    fn a_button_that_is_the_only_ok_is_refused_until_another_is_taught() {
        let mut maps = UserMaps::default();
        let mut page = LearnPage::single(Key::Menu);
        tap(&mut page, &mut maps, 96);
        assert!(matches!(page.phase, Phase::Waiting) && page.refused == Some(Key::Ok));
        assert_eq!(maps, UserMaps::default());
        maps.learn(REMOTE, 400, Key::Ok);
        tap(&mut page, &mut maps, 96);
        assert!(matches!(page.phase, Phase::Recorded { before: Some(Key::Ok), .. }));
        assert_eq!(maps.key(REMOTE, 96), Some(Key::Menu));
    }

    #[test]
    fn a_press_is_recorded_with_what_it_takes_to_undo_it() {
        let mut maps = UserMaps::default();
        let mut page = LearnPage::single(Key::Back);
        tap(&mut page, &mut maps, 139);
        let Phase::Recorded { before, undo, .. } = &page.phase else { panic!("not recorded") };
        assert_eq!((*before, undo), (Some(Key::Menu), &UserMaps::default()));
        let mut same = LearnPage::single(Key::Back);
        tap(&mut same, &mut maps, 139);
        assert!(matches!(same.phase, Phase::Already));
    }

    #[test]
    fn the_release_that_opened_the_page_and_what_a_tv_sends_record_nothing() {
        let mut maps = UserMaps::default();
        let mut page = LearnPage::single(Key::Menu);
        assert_eq!(page.button(&mut maps, REMOTE, 96, Action::Release), Ask::Nothing);
        assert_eq!(page.button(&mut maps, REMOTE, POWER_ON, Action::Press), Ask::Nothing);
        assert_eq!(page.button(&mut maps, TV, TV_SLEEP, Action::Press), Ask::Nothing);
        assert_eq!(maps, UserMaps::default());
    }

    #[test]
    fn the_six_of_a_new_remote_are_asked_once_each() {
        let mut maps = UserMaps::default();
        let mut page = LearnPage::new(None);
        for code in 400..404 {
            assert_eq!(tap(&mut page, &mut maps, code), Ask::Wait);
        }
        assert_eq!(tap(&mut page, &mut maps, 400), Ask::Wait);
        assert!(page.refused == Some(Key::Up) && page.learnt.len() == 4);
        tap(&mut page, &mut maps, 404);
        // Back never comes: the five are kept.
        let five = learnt_maps(&maps, REMOTE, &page.learnt).unwrap();
        assert_eq!((five.key(REMOTE, 400), five.key(REMOTE, 404)), (Some(Key::Up), Some(Key::Ok)));
        assert_eq!(tap(&mut page, &mut maps, 405), Ask::Finish);
    }

    #[test]
    fn a_mapping_that_loses_ok_or_an_arrow_is_refused() {
        let maps = UserMaps::default();
        assert_eq!(learnt_maps(&maps, REMOTE, &[(96, Key::Menu)]), None);
        assert_eq!(learnt_maps(&maps, REMOTE, &[(103, Key::Down)]), None);
        assert!(learnt_maps(&maps, REMOTE, &[(96, Key::Menu), (139, Key::Ok)]).is_some());
        assert!(learnt_maps(&maps, REMOTE, &[(115, Key::PlayPause)]).is_some());
    }
}
