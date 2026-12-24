//! One value among a few: opened by a row, the pick goes back to the page below.

use fliks_core::focus::Key;

use super::list::{Head, ListView};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Row, Screen, Title};

/// The row that opens a `ChoicePage`: it shows the checked option.
#[allow(dead_code)] // For the settings sections to come.
pub fn choice(title: Title, options: &[Row]) -> Row {
    let current = options.iter().find(|o| o.check).cloned().unwrap_or_default();
    Row { title, value: current.title, value_text: current.text, chevron: true, ..row() }
}

pub struct ChoicePage {
    title: Title,
    /// Each names itself by `title` or `text`; `check` marks the current one.
    options: Vec<Row>,
    cursor: Cursor<usize>,
    offset: f32,
    view: ListView,
}

impl ChoicePage {
    #[allow(dead_code)] // For the settings sections to come.
    pub fn new(title: Title, options: Vec<Row>) -> Self {
        let mut cursor = Cursor::default();
        cursor.set((0..options.len()).collect(), Vec::new());
        cursor.focus(&options.iter().position(|o| o.check).unwrap_or(0));
        Self { title, options, cursor, offset: 0.0, view: ListView::default() }
    }
}

impl Page for ChoicePage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Ok => cx.cmds.extend(self.cursor.current().map(|&i| Cmd::Chosen(i))),
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let mut sheet = Sheet::new(ListView::WIDTH);
        let focus = self.cursor.current().copied().filter(|_| cx.focused);
        sheet.list(self.options.clone(), focus, 6, &mut self.offset);
        self.view.draw(window, Head { title: self.title, ..Head::default() }, sheet);
    }
}
