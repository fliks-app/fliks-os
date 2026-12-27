use fliks_core::focus::Key;

use super::Pane;
use crate::cursor::Cursor;
use crate::pages::{ChoicePage, Cmd, Cx, TvAppsPage, choice};
use crate::sheet::{Sheet, row};
use crate::{Btn, Head, Note, Row, RowKind, Title};

/// Minutes; 0 is never.
const SAVER: [u32; 5] = [0, 2, 5, 10, 30];
const IDLE: [u32; 4] = [0, 60, 120, 240];

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Saver,
    Idle,
    PauseWithTv,
    WakeTv,
    HomeTakesTv,
    TvApps,
    Standby,
    Restart,
}

const LIST: [Item; 6] = [Item::Saver, Item::Idle, Item::PauseWithTv, Item::WakeTv, Item::HomeTakesTv, Item::TvApps];
const BUTTONS: [Item; 2] = [Item::Standby, Item::Restart];

/// Without CEC the box hears nothing of the TV; its apps go by the network.
fn items(cec: bool) -> Vec<Item> {
    LIST.into_iter().filter(|i| cec || !matches!(i, Item::PauseWithTv | Item::WakeTv | Item::HomeTakesTv)).collect()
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
        cursor.set(items(true), BUTTONS.into());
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
        _ => minutes(&SAVER, cx.prefs.settings.power.saver, Title::Off),
    }
}

fn title(item: Item) -> Title {
    match item {
        Item::Idle => Title::SleepIdle,
        _ => Title::ScreenSaver,
    }
}

impl Pane for Power {
    fn refresh(&mut self, _tick: u32, cx: &mut Cx) {
        self.cursor.set(items(cx.sys.has_cec()), BUTTONS.into());
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        let Some(&item) = self.cursor.current() else { return true };
        let power = &mut cx.prefs.settings.power;
        match item {
            Item::Saver | Item::Idle => {
                self.choosing = item;
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(title(item), options(item, cx)))));
                return true;
            }
            Item::TvApps => {
                cx.cmds.push(Cmd::Open(Box::<TvAppsPage>::default()));
                return true;
            }
            Item::Standby => cx.cmds.push(Cmd::Standby),
            Item::Restart => cx.cmds.push(Cmd::AskRestart),
            Item::PauseWithTv => power.pause_with_tv = !power.pause_with_tv,
            Item::WakeTv => power.wake_tv = !power.wake_tv,
            Item::HomeTakesTv => power.home_takes_tv = !power.home_takes_tv,
        }
        if LIST.contains(&item) {
            cx.save_prefs();
        }
        true
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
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
        let items = self.cursor.list();
        let mut rows: Vec<Row> = items
            .iter()
            .map(|item| match item {
                Item::PauseWithTv => on(Title::PauseWithTv, power.pause_with_tv),
                Item::WakeTv => on(Title::WakeTv, power.wake_tv),
                Item::HomeTakesTv => on(Title::HomeTakesTv, power.home_takes_tv),
                Item::TvApps => Row { title: Title::TvApps, chevron: true, ..row() },
                &item => choice(title(item), &options(item, cx)),
            })
            .collect();
        rows.insert(2, Row { kind: RowKind::Header, head: Head::Tv, ..row() });
        let focus = items.iter().position(|&i| current == Some(i)).map(|i| if i < 2 { i } else { i + 1 });
        sheet.list(rows, focus, 7, &mut self.offset);
        let button = match current {
            Some(Item::Standby) => Some(Btn::Standby),
            Some(Item::Restart) => Some(Btn::Restart),
            _ => None,
        };
        sheet.buttons(&[Btn::Standby, Btn::Restart], button);
        Note::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_cec_only_the_apps_of_the_tv_are_left() {
        assert!(items(false) == [Item::Saver, Item::Idle, Item::TvApps]);
        assert!(items(true) == LIST);
    }
}
