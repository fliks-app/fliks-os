use fliks_core::focus::Key;

use super::Pane;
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
    Idle,
}

const ITEMS: [Item; 2] = [Item::Saver, Item::Idle];

pub struct Power {
    cursor: Cursor<Item>,
    /// The row whose choice page is open.
    choosing: Item,
    offset: f32,
}

impl Default for Power {
    fn default() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(ITEMS.into(), Vec::new());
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

fn options(item: Item, cx: &Cx) -> Vec<Row> {
    match item {
        Item::Idle => minutes(&IDLE, cx.prefs.settings.power.sleep_idle, Title::Never),
        Item::Saver => minutes(&SAVER, cx.prefs.settings.power.saver, Title::Off),
    }
}

fn title(item: Item) -> Title {
    match item {
        Item::Idle => Title::SleepIdle,
        Item::Saver => Title::ScreenSaver,
    }
}

impl Pane for Power {
    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        if let Some(&item) = self.cursor.current() {
            self.choosing = item;
            cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(title(item), options(item, cx)))));
        }
        true
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        let power = &mut cx.prefs.settings.power;
        let (all, kept): (&[u32], _) = match self.choosing {
            Item::Idle => (&IDLE, &mut power.sleep_idle),
            Item::Saver => (&SAVER, &mut power.saver),
        };
        if let Some(&m) = all.get(index) {
            *kept = m;
            cx.save_prefs();
        }
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let current = self.cursor.current().filter(|_| focused);
        let rows = ITEMS.map(|item| choice(title(item), &options(item, cx)));
        let focus = ITEMS.iter().position(|i| current == Some(i));
        sheet.fill(rows.into(), focus, super::TOP, &mut self.offset);
        Note::None
    }
}
