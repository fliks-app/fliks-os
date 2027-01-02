//! What the pages share: models, cards, the title block and the keyboard.

use fliks_core::keyboard::{Keyboard, LAYERS};
use fliks_core::models::{Kind, Media};
use slint::{ComponentHandle, Image, Model, SharedString, VecModel};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::images::{Fit, Images, Spec};
use crate::{AppWindow, KeyboardData, Meta};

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

/// The first item shown, moved only as much as the focused one needs. An empty list shows none.
pub fn scroll(first: usize, focus: usize, visible: usize) -> usize {
    first.clamp((focus + 1).saturating_sub(visible.max(1)), focus)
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

/// 4:07, or 1:02:09.
pub fn time(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (s / 3600, s / 60 % 60, s % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

pub fn minutes(seconds: f64) -> i32 {
    (seconds / 60.0).ceil().max(0.0) as i32
}

/// The picture, and whether it is there.
pub fn ready(images: &mut Images, spec: Option<Spec>) -> (Image, bool) {
    let image = spec.and_then(|spec| images.get(spec));
    let loaded = image.is_some();
    (image.unwrap_or_default(), loaded)
}

/// The poster of a title; `None` when it has none.
pub fn poster(media: &Media, width: u32) -> Option<Spec> {
    media.poster_url.as_deref().map(|u| Spec::new(u, width, width * 3 / 2, Fit::Cover(14)))
}

/// A square picture.
pub fn cover(url: &str, width: u32, radius: u32) -> Spec {
    Spec::new(url, width, width, Fit::Cover(radius))
}

/// The cover as light behind its page; the display stretches it.
pub fn glow(url: &str) -> Spec {
    Spec::new(url, 480, 270, Fit::Glow)
}

/// `hides` when the account masks the synopsis of what was not `seen`: of a film only, a show says nothing of an episode.
pub fn meta(images: &mut Images, media: &Media, hides: bool, seen: bool) -> Meta {
    let logo = logo(media);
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
        overview: synopsis(media, hides, seen).into(),
    }
}

fn synopsis(media: &Media, hides: bool, seen: bool) -> &str {
    if hides && media.kind == Kind::Movie && !seen { "" } else { media.overview.as_deref().unwrap_or_default() }
}

pub fn logo(media: &Media) -> Option<Spec> {
    media.logo_url.as_deref().map(|u| Spec::new(u, 560, 170, Fit::Contain))
}

/// The picture beside the words about a title, in the shape of the screen.
pub fn backdrop(media: &Media, size: (f32, f32)) -> Option<Spec> {
    screen(media, size, Fit::Backdrop)
}

/// The picture behind the page of a title: faint under the episodes of a series.
pub fn behind(media: &Media, size: (f32, f32)) -> Option<Spec> {
    screen(media, size, if media.kind == Kind::Series { Fit::Faint } else { Fit::Backdrop })
}

fn screen(media: &Media, (width, height): (f32, f32), fit: Fit) -> Option<Spec> {
    media.fanart_url.as_deref().map(|u| Spec::new(u, 1920, (1920.0 * height / width).round() as u32, fit))
}

unsafe extern "C" {
    fn tzset();
}

/// English counts to twelve; French to twenty-four.
pub static TWELVE_HOURS: AtomicBool = AtomicBool::new(false);

fn time_of_day(hour: i32, minute: i32, twelve: bool) -> String {
    match twelve {
        true => format!("{}:{minute:02} {}", (hour + 11) % 12 + 1, if hour < 12 { "AM" } else { "PM" }),
        false => format!("{hour:02}:{minute:02}"),
    }
}

fn local(at: libc::time_t) -> libc::tm {
    // SAFETY: `localtime_r` fills the zeroed struct it is given.
    unsafe {
        // Reads `/etc/localtime` again when the zone was changed.
        tzset();
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&at, &mut tm);
        tm
    }
}

/// Seconds since 1970 on this box.
pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// The local time of day at `at`, in seconds since 1970.
pub fn clock_at(at: i64) -> String {
    let tm = local(at as libc::time_t);
    time_of_day(tm.tm_hour, tm.tm_min, TWELVE_HOURS.load(Ordering::Relaxed))
}

/// The local time of day, `seconds` from now.
pub fn clock(seconds: f64) -> String {
    clock_at(now() + seconds as i64)
}

/// The local day of `at`: how many days from today, and its date.
pub fn day(at: i64) -> (i32, String) {
    let number = |at: i64| {
        let tm = local(at as libc::time_t);
        (at + tm.tm_gmtoff).div_euclid(86_400)
    };
    let tm = local(at as libc::time_t);
    let (day, month) = (tm.tm_mday, tm.tm_mon + 1);
    let date = match TWELVE_HOURS.load(Ordering::Relaxed) {
        true => format!("{month}/{day}"),
        false => format!("{day:02}/{month:02}"),
    };
    ((number(at) - number(now())) as i32, date)
}

pub fn keyboard(window: &AppWindow, chars: &std::rc::Rc<VecModel<SharedString>>, keyboard: &Keyboard, focused: bool) {
    let data = window.global::<KeyboardData>();
    sync(chars, LAYERS[keyboard.layer()].chars().map(|c| c.to_string().into()).collect());
    data.set_chars(chars.clone().into());
    data.set_text(keyboard.text.as_str().into());
    data.set_layer(keyboard.layer() as i32);
    data.set_accents(keyboard.layers() == LAYERS.len());
    data.set_row(if focused { keyboard.row() as i32 } else { -1 });
    data.set_col(keyboard.col() as i32);
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_synopsis_of_a_film_not_seen_is_masked() {
        let of = |kind| Media { kind, overview: Some("x".into()), ..Media::default() };
        assert_eq!(synopsis(&of(Kind::Movie), true, false), "");
        assert_eq!(synopsis(&of(Kind::Movie), true, true), "x");
        assert_eq!(synopsis(&of(Kind::Movie), false, false), "x");
        assert_eq!(synopsis(&of(Kind::Series), true, false), "x");
    }

    #[test]
    fn the_clock_follows_the_language() {
        let time = super::time_of_day;
        assert_eq!([time(0, 5, true), time(12, 0, true), time(15, 30, true)], ["12:05 AM", "12:00 PM", "3:30 PM"]);
        assert_eq!(time(15, 30, false), "15:30");
    }

    use super::*;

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
