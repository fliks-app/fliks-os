//! What plays, in which order: the rules of the other Fliks apps.

use std::hash::{BuildHasher, Hasher, RandomState};

use serde_json::{Value, json};

/// The most tracks a heartbeat carries.
const TOLD: usize = 500;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Song {
    pub item: i64,
    pub album: i64,
    pub title: String,
    pub by: String,
    pub album_title: String,
    pub cover: Option<String>,
    pub seconds: f64,
    /// Decibels that bring the track to the common level, and its loudest sample.
    pub gain: Option<f64>,
    pub peak: Option<f64>,
    /// An episode or an audiobook: long, and resumed where it stopped.
    pub spoken: bool,
}

impl Song {
    /// What to add, in decibels, short of clipping.
    pub fn level(&self) -> f64 {
        let room = self.peak.filter(|p| *p > 0.0).map_or(f64::INFINITY, |p| -20.0 * p.log10());
        self.gain.map_or(0.0, |gain| gain.min(room))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    pub(crate) fn named(name: &str) -> Self {
        match name {
            "all" => Self::All,
            "one" => Self::One,
            _ => Self::Off,
        }
    }
}

/// Never empty.
#[derive(Clone, Debug)]
pub struct Queue {
    pub(super) songs: Vec<Song>,
    /// The play order, as places in `songs`: one track can be there twice.
    pub(super) order: Vec<usize>,
    pub(super) at: usize,
    pub(super) shuffled: bool,
    pub repeat: Repeat,
}

pub fn random(below: usize) -> usize {
    (RandomState::new().build_hasher().finish() % below as u64) as usize
}

impl Queue {
    /// `None` without songs.
    pub fn new(songs: Vec<Song>, start: usize) -> Option<Self> {
        let at = start.min(songs.len().checked_sub(1)?);
        Some(Self { order: (0..songs.len()).collect(), songs, at, shuffled: false, repeat: Repeat::Off })
    }

    /// The queue of another device, in the order it drew.
    pub fn adopt(songs: Vec<Song>, at: usize, shuffled: bool, repeat: Repeat) -> Option<Self> {
        Some(Self { shuffled, repeat, ..Self::new(songs, at)? })
    }

    pub fn mixed(songs: Vec<Song>) -> Option<Self> {
        let start = if songs.is_empty() { 0 } else { random(songs.len()) };
        let mut queue = Self::new(songs, start)?;
        queue.shuffle(true);
        Some(queue)
    }

    pub fn song(&self) -> &Song {
        &self.songs[self.order[self.at]]
    }

    pub fn at(&self) -> usize {
        self.at
    }

    pub fn songs(&self) -> impl ExactSizeIterator<Item = &Song> {
        self.order.iter().map(|&i| &self.songs[i])
    }

    pub fn shuffled(&self) -> bool {
        self.shuffled
    }

    /// The current track stays, the others are drawn after it; off brings the first order back.
    pub fn shuffle(&mut self, on: bool) {
        let now = self.order[self.at];
        self.shuffled = on;
        if on {
            self.order.remove(self.at);
            for i in (1..self.order.len()).rev() {
                self.order.swap(i, random(i + 1));
            }
            self.order.insert(0, now);
            self.at = 0;
        } else {
            self.order.sort_unstable();
            self.at = now;
        }
    }

    pub fn cycle_repeat(&mut self) {
        self.repeat = match self.repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        };
    }

    /// Puts `song` behind the current one, or behind `after` when that one is still ahead.
    pub fn add(&mut self, song: Song, after: Option<i64>) {
        let ahead = |item| self.songs().skip(self.at + 1).position(|s| s.item == item);
        let at = self.at + 1 + after.and_then(ahead).map_or(0, |i| i + 1);
        let place = self.order[at - 1] + 1;
        self.order.iter_mut().filter(|i| **i >= place).for_each(|i| *i += 1);
        self.songs.insert(place, song);
        self.order.insert(at, place);
    }

    pub fn go(&mut self, to: usize) {
        self.at = to.min(self.order.len() - 1);
    }

    pub fn next(&self) -> Option<usize> {
        let wraps = self.repeat == Repeat::All;
        Some(self.at + 1).filter(|&i| i < self.order.len()).or(wraps.then_some(0))
    }

    pub fn previous(&self) -> Option<usize> {
        let wraps = self.repeat == Repeat::All;
        self.at.checked_sub(1).or(wraps.then_some(self.order.len() - 1))
    }

    /// What follows when the track plays to its end.
    pub fn follows(&self) -> Option<usize> {
        if self.repeat == Repeat::One { Some(self.at) } else { self.next() }
    }

    /// For the heartbeat: a window around the current track.
    pub(crate) fn told(&self) -> Value {
        let start = self.at.saturating_sub(TOLD / 2).min(self.order.len().saturating_sub(TOLD));
        let items: Vec<i64> = self.songs().skip(start).take(TOLD).map(|s| s.item).collect();
        let repeat = match self.repeat {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        };
        json!({"itemIds": items, "index": self.at - start, "shuffle": self.shuffled, "repeat": repeat})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(n: i64, start: usize) -> Queue {
        let songs = (1..=n).map(|item| Song { item, album: 7, ..Song::default() }).collect();
        Queue::new(songs, start).unwrap()
    }

    fn items(q: &Queue) -> Vec<i64> {
        q.songs().map(|s| s.item).collect()
    }

    #[test]
    fn shuffle_keeps_the_current_track_and_gives_the_order_back() {
        let mut q = queue(40, 9);
        q.shuffle(true);
        assert_eq!((q.at(), q.song().item, q.shuffled()), (0, 10, true));
        assert_ne!(items(&q), (1..=40).collect::<Vec<_>>());
        let mut all = items(&q);
        all.sort_unstable();
        assert_eq!(all, (1..=40).collect::<Vec<_>>());
        q.go(5);
        let now = q.song().item;
        q.shuffle(false);
        assert_eq!((q.song().item, items(&q)), (now, (1..=40).collect()));

        assert!(Queue::new(vec![], 3).is_none() && Queue::mixed(vec![]).is_none());
        let mut one = queue(1, 5);
        one.shuffle(true);
        assert_eq!((one.at(), one.next()), (0, None));
    }

    #[test]
    fn repeat_decides_what_comes_after_the_ends() {
        let mut q = queue(3, 2);
        assert_eq!((q.next(), q.follows(), q.previous()), (None, None, Some(1)));
        q.cycle_repeat();
        assert_eq!((q.next(), q.follows()), (Some(0), Some(0)));
        q.go(0);
        assert_eq!(q.previous(), Some(2));
        q.cycle_repeat();
        assert_eq!((q.repeat, q.follows(), q.next(), q.previous()), (Repeat::One, Some(0), Some(1), None));
        q.cycle_repeat();
        assert_eq!(q.repeat, Repeat::Off);
    }

    #[test]
    fn added_songs_follow_in_the_order_they_were_added() {
        let song = |item| Song { item, album: 9, ..Song::default() };
        let mut q = queue(3, 0);
        q.add(song(10), None);
        q.add(song(11), Some(10));
        assert_eq!(items(&q), [1, 10, 11, 2, 3]);
        q.go(3);
        q.add(song(12), Some(11));
        assert_eq!((q.song().item, items(&q)), (2, vec![1, 10, 11, 2, 12, 3]), "the last added has played");
        q.shuffle(true);
        q.add(song(13), None);
        assert_eq!((q.song().item, items(&q)[1]), (2, 13));
        q.shuffle(false);
        let mut all = items(&q);
        all.sort_unstable();
        assert_eq!((q.song().item, all), (2, vec![1, 2, 3, 10, 11, 12, 13]));
    }

    #[test]
    fn the_server_hears_of_a_window_around_the_track() {
        let short = queue(3, 1).told();
        assert_eq!(short, json!({"itemIds": [1, 2, 3], "index": 1, "shuffle": false, "repeat": "off"}));
        for (at, first, index) in [(0, 1, 0), (600, 351, 250), (1199, 701, 499)] {
            let told = queue(1200, at).told();
            assert_eq!((told["itemIds"][0].clone(), told["index"].clone()), (json!(first), json!(index)));
            assert_eq!(told["itemIds"].as_array().unwrap().len(), TOLD);
        }
    }

    #[test]
    fn levelling_stops_short_of_clipping() {
        let level = |gain, peak| Song { gain, peak, ..Song::default() }.level();
        assert_eq!(level(None, Some(0.5)), 0.0);
        assert_eq!(level(Some(-7.0), Some(1.0)), -7.0);
        assert_eq!(level(Some(3.0), None), 3.0);
        assert!((level(Some(9.0), Some(0.5)) - 6.02).abs() < 0.01);
    }
}
