//! The buttons of a film's or a show's page, and "Continue watching" which they can leave.

use fliks_core::api::{Client, Result};
use fliks_core::models::{ContinueItem, List};

use super::{Cx, Page};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleButton {
    Play,
    Like,
    Watched,
    Restart,
    Unresume,
    Cast,
}

/// Those shown, from the left.
pub struct Buttons(Vec<TitleButton>);

impl Buttons {
    pub fn new(first: &[TitleButton]) -> Self {
        Self(first.to_vec())
    }

    /// Takes the new ones and says where the focus of `col` goes: to Play when its button went.
    pub fn lay(&mut self, mut first: Vec<TitleButton>, later: [(TitleButton, bool); 3], col: usize) -> usize {
        let on = self.0.get(col).copied();
        first.extend(later.into_iter().filter_map(|(button, shown)| shown.then_some(button)));
        self.0 = first;
        self.0.iter().position(|&b| Some(b) == on).unwrap_or(0)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn get(&self, col: usize) -> Option<TitleButton> {
        self.0.get(col).copied()
    }

    /// Where `button` is, -1 when it is not shown.
    pub fn at(&self, button: TitleButton) -> i32 {
        self.0.iter().position(|&b| b == button).map_or(-1, |at| at as i32)
    }
}

/// Whether the title is in the home page's "Continue watching".
pub fn in_row(c: &Client, id: i64) -> Result<bool> {
    Ok(c.get::<List<ContinueItem>>("/api/playback/continue-watching")?.0.iter().any(|i| i.media_id == id))
}

/// Takes the title out of "Continue watching", a show with all its episodes.
pub fn unresume<P: Page>(cx: &Cx, id: i64, done: fn(&mut P, &mut Cx)) {
    cx.act("DELETE", format!("/api/playback/hide/{id}"), serde_json::Value::Null, done);
}
