//! The picture behind the UI, on display planes of its own: the GPU of the Pi is too slow to draw it at 60 Hz.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::Result;
use crate::drm::{Output, Picture, Request};

pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;

/// How long a fade or a zoom takes.
const MOVE: Duration = Duration::from_millis(400);
const ZOOM: f64 = 0.12;
/// How much closer a picture is when it starts to arrive.
const ARRIVAL: f64 = 0.05;
/// Frames after which nothing on its way to the display uses a removed picture any more.
const RETIRED: u8 = 3;

/// What the app asks for; the event loop follows.
#[derive(Default)]
pub struct Wanted {
    pub picture: RefCell<Option<Pixels>>,
    /// The video is on screen: the picture leaves.
    pub covered: Cell<bool>,
    pub zoomed: Cell<bool>,
    /// A weak board: no zoom nor fade.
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
        let left = 1.0 - (now.duration_since(self.since).as_secs_f64() / MOVE.as_secs_f64()).min(1.0);
        self.to + (self.from - self.to) * left.powi(3)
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

pub struct Backdrop {
    lower: Option<Picture>,
    /// The next picture, fading in over the lower one.
    upper: Option<(Picture, Tween)>,
    retired: Vec<(Picture, u8)>,
    shown: Tween,
    zoom: Tween,
}

impl Backdrop {
    pub fn new() -> Self {
        let now = Instant::now();
        Self { lower: None, upper: None, retired: Vec::new(), shown: Tween::still(1.0, now), zoom: Tween::still(0.0, now) }
    }

    /// Whether something of it is on screen.
    pub fn visible(&self) -> bool {
        self.lower.is_some() && self.shown.at(Instant::now()) > 0.0
    }

    /// Adds the picture to the next frame's request; true while it moves.
    pub fn frame(&mut self, output: &Output, request: &Request, wanted: &Wanted) -> Result<bool> {
        self.retired.retain_mut(|(picture, frames)| {
            *frames -= 1;
            if *frames == 0 {
                output.free(picture);
            }
            *frames > 0
        });
        let now = Instant::now();
        let calm = wanted.calm.get();
        let shown = if wanted.covered.get() { 0.0 } else { 1.0 };
        if calm {
            self.shown = Tween::still(shown, now);
        } else {
            self.shown.go(shown, now);
        }
        self.zoom.go(if wanted.zoomed.get() && !calm { ZOOM } else { 0.0 }, now);
        let gone = self.shown.at(now) == 0.0;
        if let Some((picture, _)) = self.upper.take_if(|(_, fade)| gone || !fade.moving(now)) {
            self.settle(picture);
        }
        // One at a time: the last one asked for waits for the end of a fade.
        if self.upper.is_none()
            && let Some(pixels) = wanted.picture.take()
        {
            let picture = output.picture(&pixels)?;
            if calm || gone || self.lower.is_none() {
                self.settle(picture);
            } else {
                let since = Instant::now();
                self.upper = Some((picture, Tween { from: 0.0, to: 1.0, since }));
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
    fn a_tween_turns_back_from_where_it_is() {
        let start = Instant::now();
        let mut tween = Tween::still(0.0, start);
        assert!(!tween.moving(start));
        tween.go(1.0, start);
        let half = start + MOVE / 2;
        assert!((tween.at(half) - 0.875).abs() < 1e-9 && tween.moving(half));
        tween.go(0.0, half);
        assert!((tween.at(half) - 0.875).abs() < 1e-9);
        assert_eq!((tween.at(half + MOVE), tween.moving(half + MOVE)), (0.0, false));
    }
}
