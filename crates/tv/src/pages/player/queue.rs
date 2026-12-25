//! A playlist's films and episodes, which follow one another. No Slint, no player.

use super::Target;

#[derive(Clone)]
pub struct Queued {
    pub target: Target,
    /// The film's name, or the show's.
    pub name: String,
    /// Season, number and name of an episode.
    pub episode: Option<(i32, i32, Option<String>)>,
}

pub struct Queue {
    pub items: Vec<Queued>,
    /// The list's own choice, in place of the "next episode" setting.
    pub autoplay: bool,
}

impl Queue {
    /// What follows `target`; nothing after the last one.
    pub fn after(&self, target: Target) -> Option<&Queued> {
        self.items.iter().skip_while(|i| i.target != target).nth(1)
    }
}
