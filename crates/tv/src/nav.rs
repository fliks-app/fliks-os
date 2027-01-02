//! The page stack, and which of its pages is on screen while one replaces another.

use fliks_core::focus::Key;
use slint::Timer;
use std::time::{Duration, Instant};

use crate::{Failure, Transition};

pub struct Entry<P> {
    pub id: u64,
    pub page: P,
    pub failure: Failure,
    /// `None` until the person moves it: the sentence names the button to start on.
    pub failure_focus: Option<usize>,
    /// Loads an unreachable page again; each page has its own.
    pub retry: Timer,
    /// Loads in a row the server did not answer.
    pub tries: u32,
    /// Already on screen once: what it holds does not arrive again.
    visited: bool,
    /// When the page last read its data on coming back; `None` when it is due again.
    pub read: Option<Instant>,
}

impl<P> Entry<P> {
    /// Another failure starts on its own button: a focus moved on the last one does not come back.
    pub fn set_failure(&mut self, failure: Failure) {
        if failure != self.failure {
            self.failure = failure;
            self.failure_focus = None;
        }
    }

    /// The failure page's button in focus: "Network" where the sentence asks for a network.
    pub fn failure_focus(&self, no_network: bool) -> usize {
        let network = self.failure == Failure::Unreachable && no_network;
        self.failure_focus.unwrap_or(usize::from(network))
    }
}

/// Two OK this close are one double press.
const DOUBLE: Duration = Duration::from_millis(500);

/// The last key, when it was an OK: when, and the screen it was pressed on.
pub struct LastOk<S>(Option<(Instant, S)>);

impl<S> Default for LastOk<S> {
    fn default() -> Self {
        Self(None)
    }
}

impl<S: PartialEq> LastOk<S> {
    /// An OK to drop: the second of a double press whose first changed the screen.
    pub fn doubles(&mut self, key: Key, screen: S, now: Instant) -> bool {
        let last = self.0.take();
        if key != Key::Ok {
            return false;
        }
        let double = last.as_ref().is_some_and(|(at, on)| now.saturating_duration_since(*at) < DOUBLE && *on != screen);
        self.0 = if double { last } else { Some((now, screen)) };
        double
    }
}

/// State changes at once; drawing follows: the drawn page leaves, then the top one enters.
pub struct Nav<P> {
    stack: Vec<Entry<P>>,
    /// The roots other ones replaced, kept as they were left.
    parked: Vec<Entry<P>>,
    next: u64,
    drawn: Option<u64>,
    kind: Transition,
}

impl<P> Default for Nav<P> {
    fn default() -> Self {
        Self { stack: Vec::new(), parked: Vec::new(), next: 0, drawn: None, kind: Transition::Fade }
    }
}

impl<P> Nav<P> {
    pub fn push(&mut self, page: P, kind: Transition) -> u64 {
        self.next += 1;
        self.stack.push(Entry {
            id: self.next,
            page,
            failure: Failure::None,
            failure_focus: None,
            retry: Timer::default(),
            tries: 0,
            visited: false,
            read: Some(Instant::now()),
        });
        self.kind = kind;
        self.next
    }

    /// Another root takes the screen, the one now there is parked. True when it had to be made.
    pub fn switch(&mut self, kind: Transition, is: impl Fn(&P) -> bool, make: impl FnOnce() -> P) -> bool {
        self.stack.truncate(1);
        self.parked.append(&mut self.stack);
        match self.parked.iter().position(|e| is(&e.page)) {
            Some(at) => {
                self.stack.push(self.parked.remove(at));
                self.kind = kind;
                false
            }
            None => {
                self.push(make(), kind);
                true
            }
        }
    }

    /// Starts over from another root page.
    pub fn reset(&mut self, page: P) -> u64 {
        self.stack.clear();
        self.parked.clear();
        self.push(page, Transition::Fade)
    }

    pub fn back(&mut self, kind: Transition) -> bool {
        let popped = self.stack.len() > 1;
        if popped {
            self.stack.pop();
            self.kind = kind;
        }
        popped
    }

    /// Drops every page above the root.
    pub fn unwind(&mut self) -> bool {
        let above = self.stack.len() > 1;
        if above {
            self.stack.truncate(1);
            self.kind = Transition::Back;
        }
        above
    }

    /// Whether a page on screen or under it is one of those.
    pub fn any(&self, is: impl Fn(&P) -> bool) -> bool {
        self.stack.iter().any(|e| is(&e.page))
    }

    /// Whether page `id` has a page below, for Back to go to.
    pub fn is_above_root(&self, id: u64) -> bool {
        self.stack.iter().skip(1).any(|e| e.id == id)
    }

    pub fn top(&self) -> Option<&Entry<P>> {
        self.stack.last()
    }

    pub fn top_mut(&mut self) -> Option<&mut Entry<P>> {
        self.stack.last_mut()
    }

    /// The top page, about to load: a retry still waiting would replace what that brings.
    pub fn top_to_load(&mut self) -> Option<&mut Entry<P>> {
        let entry = self.stack.last_mut()?;
        entry.retry.stop();
        Some(entry)
    }

    pub fn root(&self) -> Option<&Entry<P>> {
        self.stack.first()
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Entry<P>> {
        self.stack.iter_mut().chain(&mut self.parked).find(|e| e.id == id)
    }

    /// What every page but `but` holds is out of date: each reads again when next on screen.
    pub fn due_again(&mut self, but: u64) {
        for entry in self.stack.iter_mut().chain(&mut self.parked).filter(|e| e.id != but) {
            entry.read = None;
        }
    }

    /// For a change that is not a move in the stack: a film opening or closing over the page.
    pub fn set_kind(&mut self, kind: Transition) {
        self.kind = kind;
    }

    pub fn kind(&self) -> Transition {
        self.kind
    }

    /// The page on screen is no longer the one to show.
    pub fn leaving(&self) -> bool {
        self.drawn.is_some() && self.drawn != self.top().map(|e| e.id)
    }

    pub fn is_empty_screen(&self) -> bool {
        self.drawn.is_none()
    }

    /// Puts the top page on screen; tells whether it is its first time there.
    pub fn show_top(&mut self) -> bool {
        let Some(entry) = self.stack.last_mut() else { return false };
        self.drawn = Some(entry.id);
        !std::mem::replace(&mut entry.visited, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_failure_page_starts_on_the_button_its_sentence_names() {
        let mut nav = Nav::default();
        nav.push((), Transition::Fade);
        let entry = nav.top_mut().unwrap();
        entry.failure = Failure::Unreachable;
        assert_eq!((entry.failure_focus(false), entry.failure_focus(true)), (0, 1));
        entry.failure_focus = Some(2);
        assert_eq!(entry.failure_focus(true), 2, "a focus the person moved stays");
        entry.set_failure(Failure::Unreachable);
        assert_eq!(entry.failure_focus(false), 2, "as long as the failure does");
        entry.set_failure(Failure::None);
        entry.set_failure(Failure::Unreachable);
        assert_eq!(entry.failure_focus(false), 0);
    }

    #[test]
    fn a_navigation_retargets_the_running_transition() {
        let mut nav = Nav::default();
        nav.reset("home");
        assert!(!nav.leaving() && nav.is_empty_screen());
        assert!(nav.show_top());

        // Opening, then opening again before the swap: only the last page is ever shown.
        nav.push("film", Transition::Forward);
        nav.push("other", Transition::Forward);
        assert!(nav.leaving());
        assert_eq!(nav.top().map(|e| e.page), Some("other"));

        // Back to the page still on screen: nothing to swap, and it moves back the other way.
        assert!(nav.back(Transition::Back) && nav.back(Transition::Back));
        assert!(!nav.leaving() && nav.kind() == Transition::Back);
        assert!(!nav.show_top(), "home was already shown");

        // Back while the next page enters: it leaves again.
        nav.push("film", Transition::Forward);
        assert!(nav.show_top());
        assert!(nav.back(Transition::Back));
        assert!(nav.leaving() && !nav.back(Transition::Back));
    }

    #[test]
    fn only_a_double_ok_that_changed_the_screen_is_dropped() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        // The screen: the page on top, and whether a film covers it.
        let (list, film, playing) = ((1, false), (2, false), (2, true));
        let drops = |keys: &[(Key, (u64, bool), u64)]| {
            let mut last = LastOk::default();
            keys.iter().map(|&(key, screen, ms)| last.doubles(key, screen, at(ms))).collect::<Vec<_>>()
        };
        // OK OK, and a third one: all of a double press.
        assert_eq!(drops(&[(Key::Ok, list, 0), (Key::Ok, film, 200), (Key::Ok, film, 400)]), [false, true, true]);
        // OK Down OK in a list.
        assert_eq!(drops(&[(Key::Ok, list, 0), (Key::Down, film, 100), (Key::Ok, film, 200)]), [false; 3]);
        assert_eq!(drops(&[(Key::Back, film, 0), (Key::Ok, list, 100)]), [false; 2]);
        // The player's Stop: the second OK would start the film again.
        assert_eq!(drops(&[(Key::Ok, playing, 0), (Key::Ok, film, 200)]), [false, true]);
        assert_eq!(drops(&[(Key::Ok, list, 0), (Key::Ok, film, 500)]), [false; 2], "after the delay");
        assert_eq!(drops(&[(Key::Ok, list, 0), (Key::Ok, list, 100)]), [false; 2], "nothing changed");
    }

    #[test]
    fn a_film_closes_the_way_it_opened_until_the_next_move() {
        let mut nav = Nav::default();
        nav.reset("home");
        nav.push("film", Transition::Open);
        nav.set_kind(Transition::Player);
        assert!(nav.kind() == Transition::Player);
        assert!(nav.back(Transition::Close) && nav.kind() == Transition::Close);
    }

    #[test]
    fn a_change_leaves_every_other_page_due() {
        let mut nav = Nav::default();
        nav.reset("home");
        nav.switch(Transition::Fade, |p| *p == "library", || "library");
        let film = nav.push("film", Transition::Forward);
        nav.due_again(film);
        assert!(nav.stack[0].read.is_none() && nav.stack[1].read.is_some() && nav.parked[0].read.is_none());
    }

    #[test]
    fn a_load_stops_the_retry_still_waiting() {
        let mut nav = Nav::default();
        nav.reset("code");
        let waiting = &nav.top_mut().unwrap().retry;
        waiting.start(slint::TimerMode::SingleShot, std::time::Duration::from_secs(10), || ());
        assert!(!nav.top_to_load().unwrap().retry.running());
    }

    #[test]
    fn a_root_comes_back_as_it_was_left() {
        let mut nav = Nav::default();
        let home = nav.reset("home");
        nav.show_top();
        nav.push("film", Transition::Fade);
        assert!(nav.switch(Transition::SectionRight, |p| *p == "library", || "library"));
        assert!(!nav.back(Transition::Back), "the film is gone with its root");
        assert!(nav.get_mut(home).is_some(), "an answer still finds the parked page");
        assert!(!nav.switch(Transition::SectionLeft, |p| *p == "home", || unreachable!()));
        assert_eq!(nav.top().map(|e| e.id), Some(home));
        assert!(!nav.show_top(), "already shown once");
    }
}
