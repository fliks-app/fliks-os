//! What follows what: a playlist's items, and the account's queue ahead of them. No Slint, no player.

use fliks_core::models::{Entry, Kind};
use fliks_core::playback::NextEpisode;
use fliks_core::watch_queue;

use super::Target;

#[derive(Clone)]
pub struct Queued {
    pub target: Target,
    /// The film's name, or the show's.
    pub name: String,
    /// Season, number and name of an episode.
    pub episode: Option<(i32, i32, Option<String>)>,
}

impl Queued {
    /// A playlist row: a film or one episode. A show without its episode names nothing.
    pub fn of(entry: &Entry) -> Option<Self> {
        let Entry { media, episode, .. } = entry;
        if !media.kind.supported() || media.kind == Kind::Album || media.kind == Kind::Series && episode.is_none() {
            return None;
        }
        let target = Target { media: media.id, episode: episode.as_ref().map(|e| e.episode.id) };
        let episode =
            episode.as_ref().map(|e| (e.season.as_ref().map_or(0, |s| s.season_number), e.episode.episode_number, e.episode.title.clone()));
        Some(Self { target, name: media.title.clone(), episode })
    }

    /// The episode `next` of the show `media`.
    pub fn episode(media: i64, name: String, next: &NextEpisode) -> Self {
        let target = Target { media, episode: Some(next.episode_id) };
        Self { target, name, episode: Some((next.season_number, next.episode_number, next.title.clone())) }
    }
}

/// What the show or playlist still has, while a queued title plays.
#[derive(Clone)]
pub enum Aside {
    Next(Option<Queued>),
    /// The episode left before its next one was known.
    After(Target),
}

/// A failed read of the queue or of what follows is asked again after this.
pub const AGAIN: std::time::Duration = std::time::Duration::from_secs(5);

/// The account's queue as last read, row by row.
#[derive(Clone)]
pub struct Ahead {
    pub list: i64,
    pub rows: Vec<(i64, Queued)>,
}

impl Ahead {
    pub fn of(queue: fliks_core::watch_queue::Queue) -> Self {
        let rows = queue.rows.iter().filter_map(|r| Some((r.item_id, Queued::of(r)?))).collect();
        Self { list: queue.list, rows }
    }

    pub fn without(&mut self, row: i64) {
        self.rows.retain(|(r, _)| *r != row);
    }

    /// Those of `shown` in that order, as [`watch_queue::reorder`] will have them.
    pub fn arrange(&mut self, shown: &[i64]) {
        let ids: Vec<i64> = self.rows.iter().map(|(row, _)| *row).collect();
        let next = watch_queue::order(&ids, shown);
        self.rows.sort_by_key(|(row, _)| next.iter().position(|id| id == row));
    }

    pub fn row_of(&self, target: Target) -> Option<i64> {
        self.rows.iter().find(|(_, q)| q.target == target).map(|(row, _)| *row)
    }

    /// The first row that neither plays nor is one of `gone`.
    pub fn first(&self, playing: Target, gone: &[i64]) -> Option<&Queued> {
        self.rows.iter().find(|(row, q)| q.target != playing && !gone.contains(row)).map(|(_, q)| q)
    }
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
