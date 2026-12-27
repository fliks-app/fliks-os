use fliks_core::focus::Key;

use super::Pane;
use crate::cursor::Cursor;
use crate::pages::{Cmd, Cx, TvAppsPage};
use crate::sheet::{Sheet, row};
use crate::{Note, Row, Title};

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Apps,
    PauseWithTv,
    WakeTv,
    HomeTakesTv,
}

/// Without CEC the box hears nothing of the TV; its apps go by the network.
fn items(cec: bool) -> Vec<Item> {
    use Item::*;
    if cec { vec![Apps, PauseWithTv, WakeTv, HomeTakesTv] } else { vec![Apps] }
}

pub struct Tv {
    cursor: Cursor<Item>,
    offset: f32,
}

impl Default for Tv {
    fn default() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(items(true), Vec::new());
        Self { cursor, offset: 0.0 }
    }
}

impl Pane for Tv {
    fn refresh(&mut self, _tick: u32, cx: &mut Cx) {
        self.cursor.set(items(cx.sys.has_cec()), Vec::new());
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        let Some(&item) = self.cursor.current() else { return true };
        let power = &mut cx.prefs.settings.power;
        let on = match item {
            Item::Apps => {
                cx.cmds.push(Cmd::Open(Box::<TvAppsPage>::default()));
                return true;
            }
            Item::PauseWithTv => &mut power.pause_with_tv,
            Item::WakeTv => &mut power.wake_tv,
            Item::HomeTakesTv => &mut power.home_takes_tv,
        };
        *on = !*on;
        cx.save_prefs();
        true
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let current = self.cursor.current().filter(|_| focused);
        let power = cx.prefs.settings.power;
        let on = |title, on| Row { title, switch: true, on, ..row() };
        let items = self.cursor.list();
        let rows = items.iter().map(|item| match item {
            Item::Apps => Row { title: Title::TvApps, chevron: true, ..row() },
            Item::PauseWithTv => on(Title::PauseWithTv, power.pause_with_tv),
            Item::WakeTv => on(Title::WakeTv, power.wake_tv),
            Item::HomeTakesTv => on(Title::HomeTakesTv, power.home_takes_tv),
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
    fn without_cec_only_the_apps_of_the_tv_are_left() {
        assert!(items(false) == [Item::Apps]);
        assert!(items(true).len() == 4);
    }
}
