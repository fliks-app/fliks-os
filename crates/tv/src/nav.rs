//! The page stack, and which of its pages is on screen while one replaces another.

use crate::Transition;

pub struct Entry<P> {
    pub id: u64,
    pub page: P,
    /// 1: unreachable, 2: other failure.
    pub failure: i32,
    pub failure_focus: usize,
    /// Already on screen once: what it holds does not arrive again.
    visited: bool,
}

/// State changes at once; drawing follows: the drawn page leaves, then the top one enters.
pub struct Nav<P> {
    stack: Vec<Entry<P>>,
    next: u64,
    drawn: Option<u64>,
    kind: Transition,
}

impl<P> Default for Nav<P> {
    fn default() -> Self {
        Self { stack: Vec::new(), next: 0, drawn: None, kind: Transition::Fade }
    }
}

impl<P> Nav<P> {
    pub fn push(&mut self, page: P, kind: Transition) -> u64 {
        self.next += 1;
        self.stack.push(Entry { id: self.next, page, failure: 0, failure_focus: 0, visited: false });
        self.kind = kind;
        self.next
    }

    /// Starts over from another root page.
    pub fn reset(&mut self, page: P) -> u64 {
        self.stack.clear();
        self.push(page, Transition::Fade)
    }

    pub fn back(&mut self) -> bool {
        let popped = self.stack.len() > 1;
        if popped {
            self.stack.pop();
            self.kind = Transition::Back;
        }
        popped
    }

    /// Drops every page above the root, to then push another one there or stay.
    pub fn unwind(&mut self) -> bool {
        let above = self.stack.len() > 1;
        if above {
            self.stack.truncate(1);
            self.kind = Transition::Back;
        }
        above
    }

    pub fn top(&self) -> Option<&Entry<P>> {
        self.stack.last()
    }

    pub fn top_mut(&mut self) -> Option<&mut Entry<P>> {
        self.stack.last_mut()
    }

    pub fn root(&self) -> Option<&Entry<P>> {
        self.stack.first()
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Entry<P>> {
        self.stack.iter_mut().find(|e| e.id == id)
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
        assert!(nav.back() && nav.back());
        assert!(!nav.leaving() && nav.kind() == Transition::Back);
        assert!(!nav.show_top(), "home was already shown");

        // Back while the next page enters: it leaves again.
        nav.push("film", Transition::Forward);
        assert!(nav.show_top());
        assert!(nav.back());
        assert!(nav.leaving() && !nav.back());
    }
}
