//! One value among a few: opened by a row, the pick goes back to the page below.

use fliks_core::focus::Key;

use super::list::{Head, ListView};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Board, Note, Row, Screen, Title};

/// The row that opens a `ChoicePage`: it shows the checked option.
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
    note: Note,
    subtitle: String,
    /// The board drawn beside the options, and the pin each one is.
    board: Board,
    pins: Vec<u8>,
    view: ListView,
}

impl ChoicePage {
    pub fn new(title: Title, options: Vec<Row>) -> Self {
        let mut cursor = Cursor::default();
        cursor.set((0..options.len()).collect(), Vec::new());
        cursor.focus(&options.iter().position(|o| o.check).unwrap_or(0));
        Self {
            title,
            options,
            cursor,
            offset: 0.0,
            note: Note::None,
            subtitle: String::new(),
            board: Board::None,
            pins: Vec::new(),
            view: ListView::default(),
        }
    }

    pub fn with_subtitle(self, subtitle: String) -> Self {
        Self { subtitle, ..self }
    }

    /// The row in focus.
    pub fn current(&self) -> Option<usize> {
        self.cursor.current().copied()
    }

    /// Opens on this row in place of the checked one.
    pub fn with_focus(mut self, at: usize) -> Self {
        self.cursor.focus(&at);
        self
    }

    /// A line under the list.
    pub fn with_note(self, note: Note) -> Self {
        Self { note, ..self }
    }

    /// `pins`: numbers on the header, one per option, 0 for none.
    pub fn with_board(self, board: Board, pins: Vec<u8>) -> Self {
        Self { board, pins, ..self }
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
        let mut sheet = Sheet::new(if self.board == Board::None { ListView::WIDTH } else { ListView::BESIDE });
        let focus = self.cursor.current().copied().filter(|_| cx.focused);
        match self.note {
            Note::None => sheet.fill(self.options.clone(), focus, ListView::TOP, &mut self.offset),
            _ => sheet.list(self.options.clone(), focus, 6, &mut self.offset),
        }
        let pin = self.cursor.current().and_then(|&i| self.pins.get(i)).copied().unwrap_or(0);
        // A list still to fill: its note is in the middle.
        let empty = self.options.is_empty();
        self.view.draw(
            window,
            Head { title: self.title, subtitle: &self.subtitle, note: self.note, empty, board: self.board, pin, ..Head::default() },
            sheet,
        );
    }
}
