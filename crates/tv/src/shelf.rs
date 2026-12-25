//! One row of posters: it slides under the focused one, which opens into its wide picture and says what it is.

use std::rc::Rc;
use std::time::Duration;

use fliks_core::models::Media;
use slint::{Timer, TimerMode, VecModel};

use crate::draw::{self, sync};
use crate::images::{Fit, Images, Spec};
use crate::pages::{Cx, MARGIN, Page};
use crate::{Caption, Card};

const WIDTH: f32 = 200.0;
const HEIGHT: f32 = 300.0;
const PITCH: f32 = WIDTH + 26.0;
/// The width of the open card, 16:9.
const OPEN: f32 = 533.0;
/// How long focus rests before the card says what it is.
const REST: Duration = Duration::from_millis(150);

/// What follows the focus: nothing while the arrow is held.
#[derive(Default)]
pub struct Follow {
    open: bool,
    rested: bool,
    timer: Timer,
}

impl Follow {
    /// Focus has moved; `rested` is called once it stays.
    pub fn moved<P: Page>(&mut self, cx: &Cx, rested: fn(&mut P, &mut Cx)) {
        (self.open, self.rested) = (!cx.running, false);
        cx.after(&self.timer, TimerMode::SingleShot, REST, rested);
    }

    pub fn rested(&self) -> bool {
        self.rested
    }

    pub fn settle(&mut self) {
        (self.open, self.rested) = (true, true);
    }
}

/// A title as a row shows it.
pub struct Shown<'a> {
    pub media: &'a Media,
    /// Where it was left: episode, minutes left, share watched.
    pub resume: Option<(&'a str, i32, f32)>,
}

#[derive(Default)]
pub struct Shelf {
    pub cards: Rc<VecModel<Card>>,
    pub scroll: f32,
    pub caption: Caption,
    /// The account masks what was not seen.
    pub hides: bool,
}

/// The row stops when its last card, open, touches the right margin.
fn scroll(at: usize, count: usize, room: f32) -> f32 {
    let total = count.max(1) as f32 * PITCH - (PITCH - WIDTH) + OPEN - WIDTH;
    (at as f32 * PITCH).min((total - room).max(0.0))
}

/// How many cards of a row are made: up to a screen past the focused one.
fn built(at: usize, count: usize, width: f32) -> usize {
    (at + (width / PITCH) as usize + 3).min(count)
}

fn wide(media: &Media) -> Option<Spec> {
    media.fanart_url.as_deref().map(|u| Spec::new(u, OPEN as u32, HEIGHT as u32, Fit::Wide(14)))
}

impl Shelf {
    /// `follow` when the row has focus; `near` when its cards are worth making.
    pub fn draw<'a>(
        &mut self,
        images: &mut Images,
        items: impl ExactSizeIterator<Item = Shown<'a>>,
        at: usize,
        follow: Option<&Follow>,
        near: bool,
        size: (f32, f32),
    ) {
        let room = size.0 - 2.0 * MARGIN;
        self.scroll = scroll(at, items.len(), room);
        self.caption.shown = false;
        let mut x = 0.0;
        // A far row has no card at all; a near one only those it can soon show.
        let count = if near { built(at, items.len(), size.0) } else { 0 };
        let mut cards = Vec::with_capacity(count);
        for (c, Shown { media, resume }) in items.enumerate().take(count) {
            let left = x - self.scroll;
            let near = left > -room && left < room + 5.0 * PITCH;
            let focused = follow.is_some() && c == at;
            let (image, loaded) = draw::ready(images, draw::poster(media, WIDTH as u32).filter(|_| near));
            // The neighbours are made ready; a card that closes keeps its picture while it fades.
            let mut beside = |spec: Option<Spec>| {
                let spec = spec.filter(|_| c.abs_diff(at) <= 1)?;
                if follow.is_some_and(|f| f.open) { images.get(spec) } else { images.cached(&spec) }
            };
            let (wide, logo) = (beside(wide(media)), beside(draw::logo(media)));
            let open = focused && follow.is_some_and(|f| f.open) && wide.is_some();
            if focused && follow.is_some_and(|f| f.rested) {
                // Ready when its page opens.
                draw::behind(media, size).and_then(|spec| images.get(spec));
                let (label, minutes, _) = resume.unwrap_or_default();
                self.caption =
                    Caption { meta: draw::meta(images, media, self.hides, media.watched), label: label.into(), minutes, x, shown: true };
            }
            cards.push(Card {
                title: media.title.as_str().into(),
                image,
                loaded,
                wide: wide.unwrap_or_default(),
                open,
                logo: logo.unwrap_or_default(),
                progress: resume.map_or(0.0, |r| r.2),
                x,
                watched: false,
                row: 0,
                shown: true,
                focused,
                ..Card::default()
            });
            x += PITCH + if open { OPEN - WIDTH } else { 0.0 };
        }
        sync(&self.cards, cards);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_slides_under_the_focus_and_stops_at_its_end() {
        assert_eq!([scroll(0, 20, 1728.0), scroll(3, 20, 1728.0)], [0.0, 3.0 * PITCH]);
        let end = scroll(19, 20, 1728.0);
        assert_eq!(19.0 * PITCH - end + OPEN, 1728.0);
        assert_eq!(scroll(2, 4, 1728.0), 0.0, "everything fits");
    }

    #[test]
    fn a_row_makes_only_the_cards_it_can_show() {
        assert_eq!([built(0, 20, 1920.0), built(5, 20, 1920.0), built(19, 20, 1920.0)], [11, 16, 20]);
    }
}
