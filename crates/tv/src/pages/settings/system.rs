use fliks_core::focus::Key;

use super::Pane;
use crate::cursor::Cursor;
use crate::pages::entry::EntryPage;
use crate::pages::{Cmd, Cx};
use crate::sheet::{Sheet, row};
use crate::{Head, Note, Row, RowIcon, Title};

#[derive(Clone, PartialEq)]
enum Item {
    Language(&'static str),
    Name,
}

pub struct System {
    cursor: Cursor<Item>,
}

impl Default for System {
    fn default() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(vec![Item::Language("fr"), Item::Language("en"), Item::Name], Vec::new());
        Self { cursor }
    }
}

impl Pane for System {
    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        match self.cursor.current() {
            Some(&Item::Language(language)) => {
                cx.prefs.settings.language = Some(language.into());
                cx.prefs.apply_language();
                cx.save_prefs();
            }
            Some(Item::Name) => {
                cx.cmds.push(Cmd::Open(Box::new(EntryPage::new(Title::DeviceName, cx.prefs.name()))));
            }
            None => {}
        }
        true
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let current = self.cursor.current().filter(|_| focused);
        let french = cx.prefs.french();
        sheet.header(Head::Language);
        let languages = [("fr", "Français", french), ("en", "English", !french)];
        let rows = languages.iter().map(|&(_, name, check)| Row { icon: RowIcon::Language, text: name.into(), check, ..row() });
        let focus = languages.iter().position(|l| current == Some(&Item::Language(l.0)));
        sheet.list(rows.collect(), focus, 2, &mut 0.0);
        sheet.gap();
        sheet.header(Head::Device);
        let name = Row { icon: RowIcon::Name, title: Title::DeviceName, detail: cx.prefs.name().into(), chevron: true, ..row() };
        sheet.list(vec![name], (current == Some(&Item::Name)).then_some(0), 1, &mut 0.0);
        let version = env!("CARGO_PKG_VERSION");
        sheet.card(Row { icon: RowIcon::Version, title: Title::Version, detail: version.into(), ..row() }, None);
        Note::None
    }

    fn entered(&mut self, text: String, cx: &mut Cx) {
        cx.prefs.settings.name = Some(text);
        cx.save_prefs();
    }
}
