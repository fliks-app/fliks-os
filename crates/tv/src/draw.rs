//! What the pages share: models, cards, the title block and the keyboard.

use fliks_core::keyboard::{Keyboard, LAYERS};
use fliks_core::models::Media;
use slint::{ComponentHandle, Image, Model, SharedString, VecModel};

use crate::images::{Fit, Images, Shade, Spec};
use crate::{AppWindow, Card, KeyboardData, Meta};

/// Changes a model's rows in place, so their elements keep living and can animate.
pub fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    while model.row_count() > rows.len() {
        model.remove(model.row_count() - 1);
    }
    for (i, row) in rows.into_iter().enumerate() {
        match model.row_data(i) {
            Some(old) if old == row => {}
            Some(_) => model.set_row_data(i, row),
            None => model.push(row),
        }
    }
}

/// The first item shown, moved only as much as the focused one needs.
pub fn scroll(first: usize, focus: usize, visible: usize) -> usize {
    first.clamp((focus + 1).saturating_sub(visible), focus)
}

/// Which item each recycled cell shows: item `i` always lands in slot `i % slots`.
pub fn slots(first: usize, total: usize, slots: usize) -> Vec<Option<usize>> {
    let mut cells = vec![None; slots.min(total)];
    for i in first..(first + slots).min(total) {
        if let Some(cell) = cells.get_mut(i % slots) {
            *cell = Some(i);
        }
    }
    cells
}

/// Whether a card of a row is close enough to the `visible` ones for its picture to be worth asking for.
pub fn near(col: usize, first: usize, visible: usize) -> bool {
    col + visible > first && col < first + visible + 5
}

/// How many cards fit whole in `room`.
pub fn across(room: f32, card: f32, gap: f32) -> usize {
    (((room + gap) / (card + gap)) as usize).max(1)
}

pub fn minutes(seconds: f64) -> i32 {
    (seconds / 60.0).ceil().max(0.0) as i32
}

pub fn card(images: &mut Images, url: Option<&str>, width: u32, height: u32, radius: u32) -> (Image, bool) {
    let image = url.and_then(|u| images.get(Spec::new(u, width, height, Fit::Cover(radius))));
    let loaded = image.is_some();
    (image.unwrap_or_default(), loaded)
}

pub fn poster(images: &mut Images, media: &Media, col: usize, near: bool, width: u32, focused: bool) -> Card {
    let url = media.poster_url.as_deref().filter(|_| near);
    let (image, loaded) = card(images, url, width, width * 3 / 2, 14);
    Card { title: media.title.as_str().into(), image, loaded, col: col as i32, shown: true, focused, ..Card::default() }
}

pub fn meta(images: &mut Images, media: &Media) -> Meta {
    let logo = media.logo_url.as_deref().map(|u| Spec::new(u, 520, 130, Fit::Contain));
    let image = logo.clone().and_then(|spec| images.get(spec));
    let show_title = logo.as_ref().is_none_or(|spec| images.failed(spec));
    Meta {
        title: media.title.as_str().into(),
        has_logo: image.is_some(),
        logo: image.unwrap_or_default(),
        show_title,
        rating: media.rating.map_or(0, |r| (r * 10.0).round() as i32),
        year: media.year.unwrap_or(0),
        minutes: media.runtime.unwrap_or(0),
        genres: media.genres.iter().take(2).cloned().collect::<Vec<_>>().join(", ").into(),
        overview: media.overview.as_deref().unwrap_or_default().into(),
    }
}

/// The picture behind a page, in the shape of the screen.
pub fn backdrop(media: &Media, shade: Shade, (width, height): (f32, f32)) -> Option<Spec> {
    media.fanart_url.as_deref().map(|u| Spec::new(u, 1920, (1920.0 * height / width).round() as u32, Fit::Backdrop(shade)))
}

pub fn keyboard(window: &AppWindow, chars: &std::rc::Rc<VecModel<SharedString>>, keyboard: &Keyboard, focused: bool) {
    let data = window.global::<KeyboardData>();
    sync(chars, LAYERS[keyboard.layer()].chars().map(|c| c.to_string().into()).collect());
    data.set_chars(chars.clone().into());
    data.set_text(keyboard.text.as_str().into());
    data.set_layer(keyboard.layer() as i32);
    data.set_row(if focused { keyboard.row() as i32 } else { -1 });
    data.set_col(keyboard.col() as i32);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wider_screen_shows_more_cards() {
        let counts = |w: f32| {
            [across(w - 284.0, 380.0, 36.0), across(w - 284.0, 220.0, 30.0), across(w - 192.0, 194.0, 25.0), across(w - 216.0, 216.0, 32.0)]
        };
        assert_eq!([counts(1920.0), counts(2580.0)], [[4, 6, 8, 7], [5, 9, 11, 9]]);
    }

    #[test]
    fn a_recycled_cell_keeps_its_item_while_it_stays_in_the_window() {
        assert_eq!(slots(0, 3, 5), [Some(0), Some(1), Some(2)]);
        let before = slots(0, 100, 10);
        let after = slots(7, 100, 10);
        assert!((7..10).all(|i| before[i % 10] == Some(i) && after[i % 10] == Some(i)));
        assert_eq!(after[0], Some(10));
        assert_eq!(slots(98, 100, 10).iter().flatten().count(), 2);
        assert_eq!((scroll(0, 3, 4), scroll(0, 4, 4), scroll(3, 2, 4)), (0, 1, 2));
    }
}
