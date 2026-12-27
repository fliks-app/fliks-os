//! How the subtitles look, on a page of its own.

use fliks_core::focus::Key;

use super::playback::checked;
use crate::cursor::Cursor;
use crate::pages::list::{Head, ListView};
use crate::pages::{ChoicePage, Cmd, Cx, Page, choice};
use crate::prefs::{self, SubtitleStyle};
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Row, Screen, Title};

pub(crate) const SIZES: [Title; 7] =
    [Title::VerySmall, Title::Small, Title::Medium, Title::Large, Title::VeryLarge, Title::Huge, Title::Largest];
pub(crate) const COLORS: [Title; 4] = [Title::White, Title::Yellow, Title::Green, Title::Cyan];
pub(crate) const BACKGROUNDS: [Title; 3] = [Title::NoBackground, Title::Translucent, Title::Black];
pub(crate) const EDGES: [Title; 4] = [Title::NoEdge, Title::DropShadow, Title::Outline, Title::Raised];

/// A subtitle margin one press further, `way` being -1 or 1.
pub(crate) fn raised(margin: u32, way: i32, max: u32) -> u32 {
    margin.saturating_add_signed(5 * way).min(max)
}

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Size,
    Color,
    Edge,
    Background,
    Height,
    Top,
}

const ITEMS: [Item; 6] = [Item::Size, Item::Color, Item::Edge, Item::Background, Item::Height, Item::Top];

/// Its name, the names of its values and the one in use; `None` for a margin.
fn choices(item: Item, style: &mut SubtitleStyle) -> Option<(Title, &'static [Title], &mut usize)> {
    match item {
        Item::Size => Some((Title::SubSize, &SIZES, &mut style.size)),
        Item::Color => Some((Title::SubColor, &COLORS, &mut style.color)),
        Item::Edge => Some((Title::SubEdge, &EDGES, &mut style.edge)),
        Item::Background => Some((Title::SubBackground, &BACKGROUNDS, &mut style.background)),
        Item::Height | Item::Top => None,
    }
}

pub struct StylePage {
    cursor: Cursor<Item>,
    /// The row whose choice page is open.
    open: Item,
    offset: f32,
    view: ListView,
}

impl StylePage {
    pub fn new() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(ITEMS.to_vec(), Vec::new());
        Self { cursor, open: Item::Size, offset: 0.0, view: ListView::default() }
    }

    fn step(item: Item, way: i32, cx: &mut Cx) {
        let style = &mut cx.prefs.settings.playback.subtitles;
        let (margin, max) = match item {
            Item::Top => (&mut style.top, prefs::TOP_MAX),
            Item::Height => (&mut style.margin, prefs::MARGIN_MAX),
            _ => return,
        };
        let next = raised(*margin, way, max);
        // Nothing to write at either end.
        if std::mem::replace(margin, next) != next {
            cx.save_prefs();
        }
    }
}

impl Page for StylePage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let Some(&item) = self.cursor.current() else { return };
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Left => Self::step(item, -1, cx),
            Key::Right => Self::step(item, 1, cx),
            Key::Ok => {
                if let Some((title, names, &mut current)) = choices(item, &mut cx.prefs.settings.playback.subtitles) {
                    self.open = item;
                    cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(title, checked(names, current)))));
                }
            }
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        if let Some((_, _, current)) = choices(self.open, &mut cx.prefs.settings.playback.subtitles) {
            *current = index;
            cx.save_prefs();
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let mut style = cx.prefs.settings.playback.subtitles;
        let margin = |title, margin: u32| Row { title, stepper: true, value_text: format!("{margin} %").into(), ..row() };
        let rows = ITEMS.map(|item| match item {
            Item::Height => margin(Title::SubHeight, style.margin),
            Item::Top => margin(Title::SubTop, style.top),
            _ => choices(item, &mut style).map_or_else(row, |(title, names, current)| choice(title, &checked(names, *current))),
        });
        let focus = self.cursor.current().filter(|_| cx.focused).and_then(|c| ITEMS.iter().position(|i| i == c));
        let mut sheet = Sheet::new(ListView::WIDTH);
        sheet.fill(rows.into(), focus, ListView::TOP, &mut self.offset);
        self.view.draw(window, Head { title: Title::SubStyle, ..Head::default() }, sheet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_picked_is_kept_and_a_margin_moves_in_place() {
        let mut cx = Cx::test();
        let mut page = StylePage::new();
        for (item, down) in [(Item::Size, 0), (Item::Color, 1), (Item::Edge, 1), (Item::Background, 1)] {
            (0..down).for_each(|_| page.key(Key::Down, &mut cx));
            page.key(Key::Ok, &mut cx);
            assert!(matches!(cx.cmds.pop(), Some(Cmd::Open(_))));
            page.chosen(2, &mut cx);
            assert_eq!(choices(item, &mut cx.prefs.settings.playback.subtitles).map(|c| *c.2), Some(2));
        }
        page.key(Key::Down, &mut cx);
        let before = cx.prefs.settings.playback.subtitles.margin;
        page.key(Key::Right, &mut cx);
        page.key(Key::Ok, &mut cx);
        assert_eq!(cx.prefs.settings.playback.subtitles.margin, before + 5);
        assert!(cx.cmds.is_empty(), "OK on a margin opens nothing");
    }
}
