//! What the keys do to the controls, and when they go away. No Slint, no player.

use std::time::{Duration, Instant};

use fliks_core::focus::Key;

const HIDE: Duration = Duration::from_secs(4);
/// A cursor left alone this long is where the viewer wants to be.
const REST: Duration = Duration::from_millis(700);
/// Presses closer than this are one held key.
const HELD: Duration = Duration::from_millis(200);
const COUNTDOWN: f64 = 10.0;
/// The last button; `Next episode`, when there is one, comes after the first and moves the others.
const LAST: usize = 3;
/// Episodes, or hours, that chain without a key before the player asks.
const EPISODES: u32 = 3;
const HOURS: Duration = Duration::from_secs(4 * 3600);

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
    More,
    /// The ones opened from `More`.
    Quality,
    Speed,
    Chapters,
    Versions,
    Report,
    /// The ones the gear of their list opens.
    AudioSettings,
    SubtitleSettings,
}

impl Menu {
    /// What the gear over this list opens.
    pub fn settings(self) -> Option<Self> {
        match self {
            Self::Audio => Some(Self::AudioSettings),
            Self::Subtitles => Some(Self::SubtitleSettings),
            _ => None,
        }
    }

    /// Where Back returns to.
    pub fn parent(self) -> Option<Self> {
        match self {
            Self::Quality | Self::Speed | Self::Chapters | Self::Versions | Self::Report => Some(Self::More),
            Self::AudioSettings => Some(Self::Audio),
            Self::SubtitleSettings => Some(Self::Subtitles),
            _ => None,
        }
    }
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
    /// The lower quality offered after stalls, taken or not.
    Lower,
    Keep,
    Close,
}

/// What the keys depend on.
#[derive(Clone, Copy, Default)]
pub struct Context {
    pub position: f64,
    pub duration: f64,
    pub skip: bool,
    /// Another episode follows: the button for it is there.
    pub next: bool,
    /// A lower quality is offered.
    pub lower: bool,
    /// The open list has settings of its own.
    pub settings: bool,
}

#[derive(Default)]
enum Upcoming {
    #[default]
    Waiting,
    Counting(f64),
    /// Shown, and waiting for a key.
    Offered,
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

    pub fn offered(&self) -> bool {
        matches!(self.0, Upcoming::Offered)
    }

    pub fn cancelled(&self) -> bool {
        matches!(self.0, Upcoming::Cancelled)
    }

    pub(super) fn cancel(&mut self) {
        self.0 = Upcoming::Cancelled;
    }

    /// True once, when it is time to go on. Seeking back out of the credits arms it again.
    /// Without `auto` the next episode is only offered.
    pub fn tick(&mut self, near_end: bool, auto: bool, paused: bool, elapsed: Duration) -> bool {
        match &mut self.0 {
            _ if !near_end => self.0 = Upcoming::Waiting,
            Upcoming::Waiting => self.0 = if auto { Upcoming::Counting(COUNTDOWN) } else { Upcoming::Offered },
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

/// What has played since the last key, to ask whether anyone still watches.
#[derive(Clone, Copy)]
pub struct Watching {
    episodes: u32,
    since: Instant,
}

impl Watching {
    pub fn new(now: Instant) -> Self {
        Self { episodes: 0, since: now }
    }

    /// An episode ran into the next on its own.
    pub fn chained(&mut self) {
        self.episodes += 1;
    }

    pub fn asks(&self, now: Instant) -> bool {
        self.episodes >= EPISODES || now.saturating_duration_since(self.since) >= HOURS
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
    /// A file that followed another: the first OK only brings the bar up.
    fresh: bool,
}

impl Controls {
    /// What the next file starts with: no bar, lest a second OK skip or pause it.
    pub fn following() -> Self {
        Self { fresh: true, ..Self::default() }
    }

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
            // A gear, or an arrow back, over the list: the row after its last.
            let over = cx.settings || menu.parent().is_some();
            let on_it = over && row >= rows;
            match key {
                Key::Up if on_it => {}
                Key::Up => self.menu = Some((menu, row.checked_sub(1).unwrap_or(if over { rows } else { 0 }))),
                Key::Down if on_it => self.menu = Some((menu, 0)),
                Key::Down => self.menu = Some((menu, (row + 1).min(rows.saturating_sub(1)))),
                Key::Back => {
                    self.menu = None;
                    return menu.parent().and_then(|parent| self.open(parent));
                }
                Key::Ok if on_it => return menu.settings().or(menu.parent()).and_then(|to| self.open(to)),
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
        let counting = self.countdown.seconds().is_some() || self.countdown.offered();
        let skip = cx.skip && !self.skip_dismissed;
        if key == Key::Back {
            if counting {
                self.countdown.cancel();
            } else if cx.lower {
                return Some(Action::Keep);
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
            // A focused button, or a list, comes before the card.
            if counting && self.button.is_none() {
                self.countdown.cancel();
                return Some(Action::Next);
            }
            if self.button.is_none() && cx.lower {
                return Some(Action::Lower);
            }
            if self.button.is_none() && skip {
                self.skip_dismissed = true;
                return Some(Action::SkipIntro);
            }
        }
        let was_shown = std::mem::replace(&mut self.shown, true);
        if std::mem::take(&mut self.fresh) && !was_shown && key == Key::Ok {
            return None;
        }
        match key {
            Key::Ok => match self.button {
                Some(1) if cx.next => return Some(Action::Next),
                button => match button.map_or(0, |b| b.saturating_sub(cx.next.into())) {
                    1 => return self.open(Menu::Audio),
                    2 => return self.open(Menu::Subtitles),
                    LAST => return self.open(Menu::More),
                    _ => return Some(Action::Toggle),
                },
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
                self.button = self.button.map(|b| b.saturating_add_signed(way).min(LAST + usize::from(cx.next)));
            }
            Key::Left | Key::Rewind => self.move_cursor(-1.0, at, cx),
            Key::Right | Key::Forward => self.move_cursor(1.0, at, cx),
            _ => {}
        }
        None
    }

    pub fn open(&mut self, menu: Menu) -> Option<Action> {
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

    const CX: Context = Context { position: 100.0, duration: 4000.0, skip: false, next: false, lower: false, settings: false };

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
        c.menu = Some((Menu::SubtitleSettings, 3));
        assert_eq!(c.key(Key::Left, start, CX, 4), Some(Action::Adjust(Menu::SubtitleSettings, 3, -1)));
        assert_eq!(c.key(Key::Right, start, CX, 4), Some(Action::Adjust(Menu::SubtitleSettings, 3, 1)));
        assert!(c.menu.is_some());
    }

    #[test]
    fn the_gear_is_over_the_list_and_back_returns_to_it() {
        let (mut c, start) = (Controls::default(), Instant::now());
        let cx = Context { settings: true, ..CX };
        c.menu = Some((Menu::Subtitles, 3));
        c.key(Key::Down, start, cx, 4);
        assert_eq!(c.menu, Some((Menu::Subtitles, 3)), "not after the last track");
        (0..9).for_each(|_| {
            c.key(Key::Up, start, cx, 4);
        });
        assert_eq!(c.menu, Some((Menu::Subtitles, 4)), "a held Up ends on the gear");
        c.key(Key::Down, start, cx, 4);
        assert_eq!(c.menu, Some((Menu::Subtitles, 0)));
        c.key(Key::Up, start, CX, 4);
        assert_eq!(c.menu, Some((Menu::Subtitles, 0)), "no settings, no gear");
        c.key(Key::Up, start, cx, 4);
        assert_eq!(c.key(Key::Ok, start, cx, 4), Some(Action::Open(Menu::SubtitleSettings)));
        assert_eq!(c.key(Key::Back, start, CX, 7), Some(Action::Open(Menu::Subtitles)));
    }

    #[test]
    fn the_arrow_back_is_over_a_nested_list() {
        let (mut c, start) = (Controls::default(), Instant::now());
        for (menu, parent) in [(Menu::SubtitleSettings, Menu::Subtitles), (Menu::Quality, Menu::More)] {
            c.menu = Some((menu, 0));
            c.key(Key::Up, start, CX, 4);
            assert_eq!(c.menu, Some((menu, 4)));
            assert_eq!(c.key(Key::Ok, start, CX, 4), Some(Action::Open(parent)));
        }
    }

    #[test]
    fn it_asks_after_three_chained_episodes_or_four_hours() {
        let start = Instant::now();
        let mut watching = Watching::new(start);
        (0..2).for_each(|_| watching.chained());
        assert!(!watching.asks(start));
        watching.chained();
        assert!(watching.asks(start));
        assert!(Watching::new(start).asks(start + Duration::from_secs(4 * 3600)));

        let (mut n, mut c) = (Countdown::default(), Controls::default());
        assert!(!n.tick(true, false, false, Duration::from_secs(60)) && n.offered() && n.seconds().is_none());
        c.countdown = n;
        assert_eq!(c.key(Key::Ok, start, CX, 0), Some(Action::Next));
    }

    #[test]
    fn a_focused_button_beats_the_card_and_next_is_there_only_with_an_episode() {
        let (mut c, start) = (Controls::default(), Instant::now());
        let cx = Context { next: true, ..CX };
        c.countdown.tick(true, true, false, Duration::from_secs(1));
        c.key(Key::Down, start, cx, 0);
        (0..3).for_each(|_| {
            c.key(Key::Right, start, cx, 0);
        });
        assert_eq!(c.key(Key::Ok, start, cx, 0), Some(Action::Open(Menu::Subtitles)));
        c.menu = None;
        (0..9).for_each(|_| {
            c.key(Key::Right, start, cx, 0);
        });
        assert_eq!((c.button, c.key(Key::Ok, start, cx, 0)), (Some(4), Some(Action::Open(Menu::More))));
        (c.menu, c.button) = (None, Some(1));
        assert_eq!(c.key(Key::Ok, start, cx, 0), Some(Action::Next));
        (0..9).for_each(|_| {
            c.key(Key::Right, start, CX, 0);
        });
        assert_eq!(c.button, Some(3), "no episode, no button");
    }

    #[test]
    fn ok_takes_the_lower_quality_and_back_keeps_this_one() {
        let (mut c, start) = (Controls::default(), Instant::now());
        let cx = Context { lower: true, skip: true, ..CX };
        assert_eq!(c.key(Key::Ok, start, cx, 0), Some(Action::Lower));
        assert_eq!(c.key(Key::Back, start, cx, 0), Some(Action::Keep));
        c.key(Key::Down, start, cx, 0);
        assert_eq!(c.key(Key::Ok, start, cx, 0), Some(Action::Toggle), "a focused button comes first");
    }

    #[test]
    fn back_goes_from_a_nested_list_to_more() {
        let (mut c, start) = (Controls::default(), Instant::now());
        c.menu = Some((Menu::Chapters, 2));
        assert_eq!(c.key(Key::Back, start, CX, 4), Some(Action::Open(Menu::More)));
        assert_eq!(c.key(Key::Back, start, CX, 4), None);
        assert!(c.menu.is_none());
    }

    #[test]
    fn a_double_press_on_next_episode_goes_one_forward_and_does_not_pause() {
        let (start, next) = (Instant::now(), Context { next: true, ..CX });
        let mut c = Controls { shown: true, button: Some(1), ..Controls::default() };
        assert_eq!(c.key(Key::Ok, start, next, 0), Some(Action::Next));
        let mut c = Controls::following();
        assert!(!c.shown);
        assert_eq!(c.key(Key::Ok, start, next, 0), None);
        assert!(c.shown && c.button.is_none());
        assert_eq!(c.key(Key::Ok, start, next, 0), Some(Action::Toggle));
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
        assert!(!n.tick(true, true, false, second));
        assert_eq!(n.seconds(), Some(10));
        n.tick(true, true, true, second * 30);
        assert_eq!(n.seconds(), Some(10));
        assert!(!n.tick(true, true, false, second * 9));
        assert!(n.tick(true, true, false, second));
        assert!(!n.tick(true, true, false, second) && n.seconds().is_none());

        let (mut c, start) = (Controls::default(), Instant::now());
        c.countdown.tick(true, true, false, second);
        assert_eq!(c.key(Key::Ok, start, CX, 0), Some(Action::Next));
        c.countdown.tick(false, true, false, second);
        c.countdown.tick(true, true, false, second);
        assert_eq!(c.key(Key::Back, start, CX, 0), None);
        assert!(c.countdown.cancelled() && !c.countdown.tick(true, true, false, second * 60));
    }
}
