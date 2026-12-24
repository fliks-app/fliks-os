use fliks_core::focus::Key;

use super::Pane;
use crate::cursor::Cursor;
use crate::pages::{ChoicePage, Cmd, Cx, Sleep, choice};
use crate::sheet::{Sheet, row};
use crate::{Btn, Head, Note, Row, RowKind, Title};

/// Minutes; 0 is never.
const SAVER: [u32; 5] = [0, 2, 5, 10, 30];
pub const SLEEP: [u32; 7] = [0, 15, 30, 45, 60, 90, 120];
const IDLE: [u32; 4] = [0, 60, 120, 240];

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Saver,
    Sleep,
    Idle,
    PauseWithTv,
    WakeTv,
    TvVolume,
    Standby,
    Restart,
}

const LIST: [Item; 6] = [Item::Saver, Item::Sleep, Item::Idle, Item::PauseWithTv, Item::WakeTv, Item::TvVolume];

pub struct Power {
    cursor: Cursor<Item>,
    /// The row whose choice page is open.
    choosing: Item,
}

impl Default for Power {
    fn default() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(LIST.to_vec(), vec![Item::Standby, Item::Restart]);
        Self { cursor, choosing: Item::Saver }
    }
}

fn minutes(all: &[u32], current: u32, none: Title) -> Vec<Row> {
    all.iter()
        .map(|&m| {
            let check = m == current;
            match m {
                0 => Row { title: none, check, ..row() },
                _ => Row { text: format!("{m} min").into(), check, ..row() },
            }
        })
        .collect()
}

fn options(item: Item, cx: &Cx) -> Vec<Row> {
    match item {
        Item::Sleep => {
            let chosen = match cx.sleep {
                Some(Sleep::At(m, _)) => m,
                _ => 0,
            };
            minutes(&SLEEP, chosen, Title::TimerOff)
        }
        Item::Idle => minutes(&IDLE, cx.prefs.settings.power.sleep_idle, Title::Never),
        _ => minutes(&SAVER, cx.prefs.settings.power.saver, Title::Off),
    }
}

fn title(item: Item) -> Title {
    match item {
        Item::Sleep => Title::SleepTimer,
        Item::Idle => Title::SleepIdle,
        _ => Title::ScreenSaver,
    }
}

impl Pane for Power {
    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        let Some(&item) = self.cursor.current() else { return true };
        let power = &mut cx.prefs.settings.power;
        match item {
            Item::Saver | Item::Sleep | Item::Idle => {
                self.choosing = item;
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(title(item), options(item, cx)))));
                return true;
            }
            Item::Standby => cx.cmds.push(Cmd::Standby),
            Item::Restart => cx.cmds.push(Cmd::AskRestart),
            Item::PauseWithTv => power.pause_with_tv = !power.pause_with_tv,
            Item::WakeTv => power.wake_tv = !power.wake_tv,
            Item::TvVolume => power.tv_volume = !power.tv_volume,
        }
        if LIST.contains(&item) {
            cx.save_prefs();
        }
        true
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        if self.choosing == Item::Sleep {
            cx.sleep = SLEEP.get(index).copied().filter(|&m| m > 0).map(Sleep::after);
            return;
        }
        let power = &mut cx.prefs.settings.power;
        let (all, kept): (&[u32], _) = match self.choosing {
            Item::Idle => (&IDLE, &mut power.sleep_idle),
            _ => (&SAVER, &mut power.saver),
        };
        if let Some(&m) = all.get(index) {
            *kept = m;
            cx.save_prefs();
        }
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let current = self.cursor.current().copied().filter(|_| focused);
        let power = cx.prefs.settings.power;
        let on = |title, on| Row { title, switch: true, on, ..row() };
        let mut rows = vec![
            choice(Title::ScreenSaver, &options(Item::Saver, cx)),
            choice(Title::SleepTimer, &options(Item::Sleep, cx)),
            choice(Title::SleepIdle, &options(Item::Idle, cx)),
            on(Title::PauseWithTv, power.pause_with_tv),
            on(Title::WakeTv, power.wake_tv),
            on(Title::TvVolume, power.tv_volume),
        ];
        rows.insert(3, Row { kind: RowKind::Header, head: Head::Tv, ..row() });
        let focus = LIST.iter().position(|&i| current == Some(i)).map(|i| if i < 3 { i } else { i + 1 });
        sheet.list(rows, focus, 7, &mut 0.0);
        let button = match current {
            Some(Item::Standby) => Some(Btn::Standby),
            Some(Item::Restart) => Some(Btn::Restart),
            _ => None,
        };
        sheet.buttons(&[Btn::Standby, Btn::Restart], button);
        Note::None
    }
}
