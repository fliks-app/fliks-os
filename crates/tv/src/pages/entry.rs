//! One line to type, handed back to the page below, or the box's name in the first start.

use std::rc::Rc;

use fliks_core::focus::Key;
use fliks_core::keyboard::{Event, Keyboard};
use slint::{ComponentHandle, SharedString, VecModel};

use super::secret::Shown;
use super::{Cmd, Cx, Field, Page};
use crate::first_start::Step;
use crate::{AppWindow, EntryData, Note, Screen, Title, draw};

/// All of `EntryData`: what a page does not name is off.
#[derive(Default)]
pub struct EntryHead<'a> {
    pub title: Title,
    pub name: &'a str,
    pub note: Note,
    pub typing: bool,
    pub secret: Shown,
    pub submit: i32,
    pub other: bool,
    pub other_focused: bool,
    pub anyway: bool,
    pub anyway_focused: bool,
}

pub fn draw_head(window: &AppWindow, head: EntryHead) {
    let data = window.global::<EntryData>();
    data.set_title(head.title);
    data.set_name(head.name.into());
    data.set_note(head.note);
    data.set_typing(head.typing);
    data.set_secret(head.secret.secret);
    data.set_revealed(head.secret.revealed);
    data.set_reveal_focused(head.secret.focused);
    data.set_submit(head.submit);
    data.set_other(head.other);
    data.set_other_focused(head.other_focused);
    data.set_anyway(head.anyway);
    data.set_anyway_focused(head.anyway_focused);
}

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
            Title::SingSearch => "search",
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
        let submit = match self.title {
            Title::NameBox => 0,
            Title::SingSearch => 5,
            _ => 2,
        };
        draw_head(window, EntryHead { title: self.title, note: self.note, typing: true, submit, ..EntryHead::default() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_leaves_nothing_of_the_one_before() {
        crate::layers::headless();
        let window = AppWindow::new().unwrap();
        let secret = Shown { secret: true, revealed: true, focused: true };
        let left = EntryHead { secret, other: true, other_focused: true, anyway: true, anyway_focused: true, ..EntryHead::default() };
        draw_head(&window, left);
        draw_head(&window, EntryHead::default());
        let data = window.global::<EntryData>();
        assert!(!data.get_secret() && !data.get_revealed() && !data.get_reveal_focused());
        assert!(!data.get_other() && !data.get_other_focused() && !data.get_anyway() && !data.get_anyway_focused());
    }
}
