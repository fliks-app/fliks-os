use fliks_core::focus::Key;

use super::Pane;
use super::playback::checked;
use crate::cursor::Cursor;
use crate::pages::{ChoicePage, Cmd, Cx, choice};
use crate::sheet::{Sheet, row};
use crate::{Note, Row, Title};

/// Minutes; 0 is never.
const SAVER: [u32; 5] = [0, 2, 5, 10, 30];
const IDLE: [u32; 4] = [0, 60, 120, 240];

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Saver,
    Background,
    Clock,
    Start,
    Idle,
}

fn items(saver: bool) -> Vec<Item> {
    use Item::*;
    if saver { vec![Saver, Background, Clock, Start, Idle] } else { vec![Saver, Idle] }
}

pub struct Power {
    cursor: Cursor<Item>,
    /// The row whose choice page is open.
    choosing: Item,
    offset: f32,
}

impl Default for Power {
    fn default() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(items(true), Vec::new());
        Self { cursor, choosing: Item::Saver, offset: 0.0 }
    }
}

fn minutes(all: &[u32], current: u32, none: Title) -> Vec<Row> {
    all.iter()
        .map(|&m| {
            let check = m == current;
            match m {
                0 => Row { title: none, check, ..row() },
                _ if m % 60 == 0 => Row { text: format!("{} h", m / 60).into(), check, ..row() },
                _ => Row { text: format!("{m} min").into(), check, ..row() },
            }
        })
        .collect()
}

/// None for a row that opens no choice.
fn options(item: Item, cx: &Cx) -> Vec<Row> {
    match item {
        Item::Background => {
            // A calm board shows the picture of the page, not those of the films.
            let picture = if cx.sys.abilities().calm { Title::SaverPicture } else { Title::SaverFilms };
            checked(&[picture, Title::SaverBlack], cx.prefs.settings.power.saver_black.into())
        }
        Item::Clock | Item::Start => Vec::new(),
        Item::Idle => minutes(&IDLE, cx.prefs.settings.power.sleep_idle, Title::Never),
        Item::Saver => minutes(&SAVER, cx.prefs.settings.power.saver, Title::Off),
    }
}

fn title(item: Item) -> Title {
    match item {
        Item::Idle => Title::SleepIdle,
        Item::Saver => Title::ScreenSaver,
        Item::Background => Title::SaverBackground,
        Item::Clock => Title::SaverClock,
        Item::Start => Title::SaverNow,
    }
}

impl Pane for Power {
    fn refresh(&mut self, _tick: u32, cx: &mut Cx) {
        self.cursor.set(items(cx.prefs.settings.power.saver > 0), Vec::new());
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        match self.cursor.current() {
            Some(Item::Clock) => {
                let clock = &mut cx.prefs.settings.power.saver_clock;
                *clock = !*clock;
                cx.save_prefs();
            }
            Some(Item::Start) => cx.cmds.push(Cmd::Saver),
            Some(&item) => {
                self.choosing = item;
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(title(item), options(item, cx)))));
            }
            None => {}
        }
        true
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        let power = &mut cx.prefs.settings.power;
        let (all, kept): (&[u32], _) = match self.choosing {
            Item::Idle => (&IDLE, &mut power.sleep_idle),
            Item::Saver => (&SAVER, &mut power.saver),
            Item::Background => {
                power.saver_black = index == 1;
                return cx.save_prefs();
            }
            Item::Clock | Item::Start => return,
        };
        if let Some(&m) = all.get(index) {
            *kept = m;
            cx.save_prefs();
            self.refresh(0, cx);
        }
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let current = self.cursor.current().filter(|_| focused);
        let items = self.cursor.list();
        let rows = items.iter().map(|&item| match item {
            Item::Clock => Row { title: title(item), switch: true, on: cx.prefs.settings.power.saver_clock, ..row() },
            Item::Start => Row { title: title(item), ..row() },
            _ => choice(title(item), &options(item, cx)),
        });
        let focus = items.iter().position(|i| current == Some(i));
        sheet.fill(rows.collect(), focus, super::TOP, &mut self.offset);
        Note::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_look_of_the_saver_shows_only_with_a_saver() {
        assert!(items(false) == [Item::Saver, Item::Idle]);
        assert!(items(true).len() == 5);
    }

    #[test]
    fn settings_from_before_keep_the_picture_and_the_clock() {
        let old: crate::app::standby::Power = serde_json::from_str(r#"{"saver":10}"#).unwrap();
        assert!(old.saver == 10 && !old.saver_black && old.saver_clock);
    }
}
