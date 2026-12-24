//! What the keys do to the controls, and when they go away. No Slint, no player.

use std::time::{Duration, Instant};

use fliks_core::focus::Key;

const HIDE: Duration = Duration::from_secs(4);
/// A cursor left alone this long is where the viewer wants to be.
const REST: Duration = Duration::from_millis(700);
/// Presses closer than this are one held key.
const HELD: Duration = Duration::from_millis(200);
const COUNTDOWN: f64 = 10.0;
pub const BUTTONS: usize = 5;

pub fn seek_step(run: u32) -> f64 {
    match run {
        0..5 => 10.0,
        5..10 => 30.0,
        10..15 => 60.0,
        _ => 120.0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Audio,
    Subtitles,
    Quality,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Toggle,
    Seek(f64),
    SkipIntro,
    Next,
    Open(Menu),
    Choose(Menu, usize),
    /// Left or Right on a row of a menu: -1 or 1.
    Adjust(Menu, usize, i32),
    Stats,
    Close,
}

/// What the keys depend on.
#[derive(Clone, Copy, Default)]
pub struct Context {
    pub position: f64,
    pub duration: f64,
    pub skip: bool,
}

#[derive(Default)]
enum Upcoming {
    #[default]
    Waiting,
    Counting(f64),
    Cancelled,
}

/// The "next episode" countdown near the credits.
#[derive(Default)]
pub struct Countdown(Upcoming);

impl Countdown {
    pub fn seconds(&self) -> Option<u32> {
        match self.0 {
            Upcoming::Counting(left) => Some(left.ceil() as u32),
            _ => None,
        }
    }

    pub fn cancelled(&self) -> bool {
        matches!(self.0, Upcoming::Cancelled)
    }

    pub(super) fn cancel(&mut self) {
        self.0 = Upcoming::Cancelled;
    }

    /// True once, when it is time to go on. Seeking back out of the credits arms it again.
    pub fn tick(&mut self, near_end: bool, paused: bool, elapsed: Duration) -> bool {
        match &mut self.0 {
            _ if !near_end => self.0 = Upcoming::Waiting,
            Upcoming::Waiting => self.0 = Upcoming::Counting(COUNTDOWN),
            Upcoming::Counting(left) if !paused => {
                *left -= elapsed.as_secs_f64();
                if *left <= 0.0 {
                    self.cancel();
                    return true;
                }
            }
            _ => {}
        }
        false
    }
}

#[derive(Default)]
pub struct Controls {
    pub shown: bool,
    /// The focused button; `None` is the progress bar.
    pub button: Option<usize>,
    /// Where a seek would go.
    pub cursor: Option<f64>,
    /// The open list and its focused row.
    pub menu: Option<(Menu, usize)>,
    pub countdown: Countdown,
    skip_dismissed: bool,
    used: Option<Instant>,
    pressed: Option<(Instant, f64)>,
    run: u32,
}

impl Controls {
    pub fn skip_dismissed(&self) -> bool {
        self.skip_dismissed
    }

    pub fn rearm_skip(&mut self) {
        self.skip_dismissed = false;
    }

    pub fn hide(&mut self) {
        (self.shown, self.button, self.cursor, self.menu) = (false, None, None, None);
    }

    /// `rows`: how many the open menu has.
    pub fn key(&mut self, key: Key, at: Instant, cx: Context, rows: usize) -> Option<Action> {
        self.used = Some(at);
        if let Some((menu, row)) = self.menu {
            match key {
                Key::Up => self.menu = Some((menu, row.saturating_sub(1))),
                Key::Down => self.menu = Some((menu, (row + 1).min(rows.saturating_sub(1)))),
                Key::Back => self.menu = None,
                Key::Ok => {
                    self.menu = None;
                    return Some(Action::Choose(menu, row));
                }
                Key::Left => return Some(Action::Adjust(menu, row, -1)),
                Key::Right => return Some(Action::Adjust(menu, row, 1)),
                _ => {}
            }
            return None;
        }
        let counting = self.countdown.seconds().is_some();
        let skip = cx.skip && !self.skip_dismissed;
        if key == Key::Back {
            if counting {
                self.countdown.cancel();
            } else if self.shown {
                self.hide();
            } else {
                return Some(Action::Close);
            }
            return None;
        }
        if key == Key::Ok {
            if let Some(target) = self.cursor.take() {
                self.shown = true;
                return Some(Action::Seek(target));
            }
            if counting {
                self.countdown.cancel();
                return Some(Action::Next);
            }
            if self.button.is_none() && skip {
                self.skip_dismissed = true;
                return Some(Action::SkipIntro);
            }
        }
        let was_shown = std::mem::replace(&mut self.shown, true);
        match key {
            Key::Ok => match self.button {
                Some(1) => return self.open(Menu::Audio),
                Some(2) => return self.open(Menu::Subtitles),
                Some(3) => return self.open(Menu::Quality),
                Some(4) => return Some(Action::Stats),
                _ => return Some(Action::Toggle),
            },
            Key::PlayPause => {
                self.cursor = None;
                return Some(Action::Toggle);
            }
            Key::Up => self.button = None,
            Key::Down | Key::Menu => {
                self.cursor = None;
                self.button.get_or_insert(0);
            }
            Key::Left | Key::Right if self.button.is_some() => {
                let way = if !was_shown {
                    0
                } else if key == Key::Left {
                    -1
                } else {
                    1
                };
                self.button = self.button.map(|b| b.saturating_add_signed(way).min(BUTTONS - 1));
            }
            Key::Left | Key::Rewind => self.move_cursor(-1.0, at, cx),
            Key::Right | Key::Forward => self.move_cursor(1.0, at, cx),
            _ => {}
        }
        None
    }

    fn open(&mut self, menu: Menu) -> Option<Action> {
        self.menu = Some((menu, 0));
        Some(Action::Open(menu))
    }

    fn move_cursor(&mut self, way: f64, at: Instant, cx: Context) {
        let held = self.pressed.is_some_and(|(then, last)| last == way && at - then < HELD);
        self.run = if held { self.run + 1 } else { 0 };
        self.pressed = Some((at, way));
        self.button = None;
        let end = if cx.duration > 0.0 { cx.duration - 1.0 } else { f64::MAX };
        let from = self.cursor.unwrap_or(cx.position);
        self.cursor = Some((from + way * seek_step(self.run)).min(end).max(0.0));
    }

    /// Commits a resting cursor and hides idle controls.
    pub fn tick(&mut self, now: Instant, paused: bool) -> Option<Action> {
        let idle = self.used.map_or(Duration::MAX, |used| now.saturating_duration_since(used));
        if idle >= REST
            && let Some(target) = self.cursor.take()
        {
            return Some(Action::Seek(target));
        }
        if idle >= HIDE && !paused && self.menu.is_none() {
            self.hide();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CX: Context = Context { position: 100.0, duration: 4000.0, skip: false };

    fn ms(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn a_held_arrow_steps_further_and_a_tapped_one_does_not() {
        let (mut c, start) = (Controls::default(), Instant::now());
        for i in 0..3 {
            c.key(Key::Right, ms(start, i * 400), CX, 0);
        }
        assert_eq!(c.cursor, Some(130.0));
        c.cursor = None;
        for i in 0..17 {
            c.key(Key::Forward, ms(start, 2000 + i * 40), CX, 0);
        }
        assert_eq!(c.cursor, Some(100.0 + 5.0 * 10.0 + 5.0 * 30.0 + 5.0 * 60.0 + 2.0 * 120.0));
        c.key(Key::Left, ms(start, 2700), CX, 0);
        assert_eq!(c.cursor, Some(830.0), "the other way starts small again");
    }

    #[test]
    fn a_resting_cursor_is_where_it_jumps() {
        let (mut c, start) = (Controls::default(), Instant::now());
        c.key(Key::Right, start, CX, 0);
        assert_eq!(c.tick(ms(start, 600), false), None);
        assert_eq!(c.tick(ms(start, 700), false), Some(Action::Seek(110.0)));
        c.key(Key::Left, ms(start, 800), CX, 0);
        assert_eq!(c.key(Key::Ok, ms(start, 900), CX, 0), Some(Action::Seek(90.0)));
    }

    #[test]
    fn controls_hide_after_four_seconds_unless_paused_or_in_a_menu() {
        let (mut c, start) = (Controls::default(), Instant::now());
        c.key(Key::Down, start, CX, 0);
        c.tick(ms(start, 3900), false);
        assert!(c.shown);
        c.tick(ms(start, 60_000), true);
        assert!(c.shown, "paused");
        assert_eq!(c.key(Key::Right, ms(start, 60_000), CX, 0), None);
        assert_eq!(c.key(Key::Ok, ms(start, 60_000), CX, 0), Some(Action::Open(Menu::Audio)));
        c.tick(ms(start, 120_000), false);
        assert!(c.shown, "menu");
        c.key(Key::Back, ms(start, 120_000), CX, 2);
        assert!(c.menu.is_none() && c.shown, "Back closes the menu first");
        c.tick(ms(start, 124_000), false);
        assert!(!c.shown);
        assert_eq!(c.key(Key::Back, ms(start, 125_000), CX, 0), Some(Action::Close));
    }

    #[test]
    fn a_menu_row_is_adjusted_sideways_and_stays_open() {
        let (mut c, start) = (Controls::default(), Instant::now());
        c.menu = Some((Menu::Subtitles, 3));
        assert_eq!(c.key(Key::Left, start, CX, 4), Some(Action::Adjust(Menu::Subtitles, 3, -1)));
        assert_eq!(c.key(Key::Right, start, CX, 4), Some(Action::Adjust(Menu::Subtitles, 3, 1)));
        assert!(c.menu.is_some());
    }

    #[test]
    fn back_hides_the_controls_before_it_leaves() {
        let (mut c, start) = (Controls::default(), Instant::now());
        assert_eq!(c.key(Key::Ok, start, CX, 0), Some(Action::Toggle));
        assert_eq!(c.key(Key::Back, start, CX, 0), None);
        assert!(!c.shown);
        assert_eq!(c.key(Key::Back, start, CX, 0), Some(Action::Close));
        assert_eq!(c.key(Key::Ok, start, Context { skip: true, ..CX }, 0), Some(Action::SkipIntro));
    }

    #[test]
    fn the_countdown_fires_once_waits_on_pause_and_stays_cancelled() {
        let second = Duration::from_secs(1);
        let mut n = Countdown::default();
        assert!(!n.tick(true, false, second));
        assert_eq!(n.seconds(), Some(10));
        n.tick(true, true, second * 30);
        assert_eq!(n.seconds(), Some(10));
        assert!(!n.tick(true, false, second * 9));
        assert!(n.tick(true, false, second));
        assert!(!n.tick(true, false, second) && n.seconds().is_none());

        let (mut c, start) = (Controls::default(), Instant::now());
        c.countdown.tick(true, false, second);
        assert_eq!(c.key(Key::Ok, start, CX, 0), Some(Action::Next));
        c.countdown.tick(false, false, second);
        c.countdown.tick(true, false, second);
        assert_eq!(c.key(Key::Back, start, CX, 0), None);
        assert!(c.countdown.cancelled() && !c.countdown.tick(true, false, second * 60));
    }
}
