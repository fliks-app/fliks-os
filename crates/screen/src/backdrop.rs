//! The picture behind the UI, on display planes of its own: the GPU of the Pi is too slow to draw it at 60 Hz.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use slint::{Rgba8Pixel, SharedPixelBuffer};

#[cfg(target_os = "linux")]
use crate::Result;
#[cfg(target_os = "linux")]
use crate::drm::{Output, Picture, Request};

pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;

/// How long a fade or a zoom takes: Slint's `Motion.slow`, and the way out of a film.
pub const MOVE: Duration = Duration::from_millis(400);
const ZOOM: f64 = 0.12;
/// How much closer a picture is when it starts to arrive.
const ARRIVAL: f64 = 0.05;
/// Frames after which nothing on its way to the display uses a removed picture any more.
const RETIRED: u8 = 3;

/// `Motion.enter`, cubic-bezier(0.2, 0.7, 0.2, 1): the page over the picture moves on it too.
fn enter(x: f64) -> f64 {
    let curve = |a: f64, b: f64, t: f64| 3.0 * a * t * (1.0 - t).powi(2) + 3.0 * b * t * t * (1.0 - t) + t.powi(3);
    if x >= 1.0 {
        return 1.0;
    }
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..30 {
        let t = (low + high) / 2.0;
        if curve(0.2, 0.2, t) < x { low = t } else { high = t }
    }
    curve(0.7, 1.0, low)
}

/// How much of the picture is in front. A held film is covered to the end, even by then another's turn.
fn front(covered: bool, held: bool) -> f64 {
    if covered && !held { 0.0 } else { 1.0 }
}

/// What the app asks for; the event loop follows.
#[derive(Default)]
pub struct Wanted {
    pub picture: RefCell<Option<Pixels>>,
    /// The video is on screen: the picture leaves.
    pub covered: Cell<bool>,
    pub zoomed: Cell<bool>,
    /// No zoom, and a new picture takes the place of the old one at once.
    pub calm: Cell<bool>,
}

/// A value on its way from one end to the other.
struct Tween {
    from: f64,
    to: f64,
    since: Instant,
}

impl Tween {
    fn still(value: f64, now: Instant) -> Self {
        Self { from: value, to: value, since: now }
    }

    fn at(&self, now: Instant) -> f64 {
        let spent = (now.duration_since(self.since).as_secs_f64() / MOVE.as_secs_f64()).min(1.0);
        self.from + (self.to - self.from) * enter(spent)
    }

    fn go(&mut self, to: f64, now: Instant) {
        if self.to != to {
            *self = Self { from: self.at(now), to, since: now };
        }
    }

    fn moving(&self, now: Instant) -> bool {
        self.at(now) != self.to
    }
}

#[cfg(target_os = "linux")]
pub struct Backdrop {
    lower: Option<Picture>,
    /// The next picture, fading in over the lower one.
    upper: Option<(Picture, Tween)>,
    retired: Vec<(Picture, u8)>,
    shown: Tween,
    zoom: Tween,
}

#[cfg(target_os = "linux")]
impl Backdrop {
    pub fn new() -> Self {
        let now = Instant::now();
        Self { lower: None, upper: None, retired: Vec::new(), shown: Tween::still(1.0, now), zoom: Tween::still(0.0, now) }
    }

    /// Whether something of it is on screen.
    pub fn visible(&self) -> bool {
        self.lower.is_some() && self.shown.at(Instant::now()) > 0.0
    }

    /// Fully in front of the film.
    pub fn covers(&self) -> bool {
        self.shown.at(Instant::now()) >= 1.0
    }

    /// In front at once.
    pub fn cover_now(&mut self) {
        self.shown = Tween::still(1.0, Instant::now());
    }

    /// Adds the picture to the next frame's request; true while it moves.
    pub fn frame(&mut self, output: &Output, request: &Request, wanted: &Wanted, held: bool) -> Result<bool> {
        self.retired.retain_mut(|(picture, frames)| {
            *frames -= 1;
            if *frames == 0 {
                output.free(picture);
            }
            *frames > 0
        });
        let now = Instant::now();
        let calm = wanted.calm.get();
        self.shown.go(front(wanted.covered.get(), held), now);
        self.zoom.go(if wanted.zoomed.get() && !calm { ZOOM } else { 0.0 }, now);
        let gone = self.shown.at(now) == 0.0;
        if let Some((picture, _)) = self.upper.take_if(|(_, fade)| gone || !fade.moving(now)) {
            self.settle(picture);
        }
        // One at a time: the last one asked for waits for the end of a fade.
        if self.upper.is_none()
            && let Some(pixels) = wanted.picture.take()
        {
            match output.picture(&pixels) {
                Ok(picture) if calm || gone || self.lower.is_none() => self.settle(picture),
                Ok(picture) => {
                    let since = Instant::now();
                    self.upper = Some((picture, Tween { from: 0.0, to: 1.0, since }));
                }
                // No memory for it: the old background stays.
                Err(e) => eprintln!("screen: {e}"),
            }
        }
        let (shown, zoom) = (self.shown.at(now), self.zoom.at(now));
        output.place(request, 0, self.lower.as_ref().filter(|_| !gone), shown, zoom)?;
        // Over the lower one, so that both together never let the background through.
        let upper = self.upper.as_ref().map(|(picture, fade)| (picture, fade.at(now)));
        let fade = upper.map_or(1.0, |u| u.1);
        output.place(request, 1, upper.map(|u| u.0), fade * shown, zoom + (1.0 - fade) * ARRIVAL)?;
        Ok(self.upper.is_some() || wanted.picture.borrow().is_some() || self.shown.moving(now) || self.zoom.moving(now))
    }

    fn settle(&mut self, picture: Picture) {
        self.retired.extend(self.lower.replace(picture).map(|old| (old, RETIRED)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_film_waits_for_the_held_one_to_be_covered() {
        assert_eq!((front(false, false), front(false, true)), (1.0, 1.0));
        assert_eq!((front(true, false), front(true, true)), (0.0, 1.0));
    }

    #[test]
    fn a_tween_turns_back_from_where_it_is() {
        let start = Instant::now();
        let mut tween = Tween::still(0.0, start);
        assert!(!tween.moving(start));
        tween.go(1.0, start);
        let half = start + MOVE / 2;
        let there = tween.at(half);
        // Slint's own values for this curve.
        assert!((enter(0.2) - 0.638).abs() < 0.001 && (there - 0.930).abs() < 0.001 && tween.moving(half));
        assert_eq!(enter(1.0), 1.0);
        tween.go(0.0, half);
        assert!((tween.at(half) - there).abs() < 1e-9);
        assert_eq!((tween.at(half + MOVE), tween.moving(half + MOVE)), (0.0, false));
    }
}
