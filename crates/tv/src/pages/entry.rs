//! One line to type, handed back to the page below, or the box's name in the first start.

use std::rc::Rc;

use fliks_core::focus::Key;
use fliks_core::keyboard::{Event, Keyboard};
use slint::{ComponentHandle, SharedString, VecModel};

use super::{Cmd, Cx, Field, Page};
use crate::first_start::Step;
use crate::{AppWindow, EntryData, Note, Screen, Title, draw};

pub struct EntryPage {
    title: Title,
    note: Note,
    keyboard: Keyboard,
    /// Which text this is, for the draft.
    which: String,
    chars: Rc<VecModel<SharedString>>,
}

impl EntryPage {
    pub fn new(title: Title, text: &str) -> Self {
        let digits = matches!(title, Title::Address | Title::Gateway | Title::Dns);
        let keyboard = Keyboard::new(text, if digits { 2 } else { 0 }, true);
        Self { title, note: Note::None, keyboard, which: format!("{title:?} {text}"), chars: Rc::default() }
    }

    /// What was wrong with the last text.
    pub fn noted(self, note: Note) -> Self {
        Self { note, ..self }
    }
}

impl Page for EntryPage {
    fn screen(&self) -> Screen {
        Screen::Entry
    }

    fn load(&mut self, cx: &mut Cx) {
        if let Some((_, text)) = cx.draft.as_ref().filter(|(which, _)| *which == self.which) {
            self.keyboard = Keyboard::new(text, self.keyboard.layer(), true);
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if key == Key::Back {
            cx.draft = Some((self.which.clone(), self.keyboard.text.clone()));
            return cx.cmds.push(Cmd::Back);
        }
        let event = self.keyboard.press(key);
        self.text_event(event, cx);
    }

    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        Some(&mut self.keyboard)
    }

    fn field(&mut self) -> Option<Field<'_>> {
        let kind = match self.title {
            Title::Address | Title::Gateway | Title::Dns | Title::ShareHost => "address",
            Title::DeviceName | Title::NameBox | Title::Rename | Title::ShareUser => "name",
            Title::SharePassword => "password",
            _ => "text",
        };
        Some(Field { kind, secret: self.title == Title::SharePassword, keyboard: &mut self.keyboard })
    }

    fn text_event(&mut self, event: Event, cx: &mut Cx) {
        // No DNS server or no user at all is a choice; an empty address is not.
        let optional = matches!(self.title, Title::Dns | Title::ShareUser | Title::SharePassword);
        if event == Event::Submit && (optional || !self.keyboard.text.trim().is_empty()) {
            cx.draft = None;
            let text = self.keyboard.text.trim().to_string();
            if self.title != Title::NameBox {
                return cx.cmds.push(Cmd::Entered(text));
            }
            cx.prefs.settings.name = Some(text);
            cx.save_prefs();
            cx.cmds.push(Cmd::Next(Step::Name));
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        draw::keyboard(window, &self.chars, &self.keyboard, cx.focused);
        let data = window.global::<EntryData>();
        data.set_title(self.title);
        data.set_name(SharedString::default());
        data.set_typing(true);
        data.set_secret(false);
        data.set_reveal_focused(false);
        data.set_submit(if self.title == Title::NameBox { 0 } else { 2 });
        data.set_note(self.note);
    }
}
