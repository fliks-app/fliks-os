//! A long text shown a screenful at a time: the licences, the problem report.

use std::rc::Rc;

use fliks_core::focus::Key;
use slint::{ComponentHandle, SharedString, VecModel};

use super::{Cmd, Cx, Page};
use crate::draw::sync;
use crate::{AppWindow, Screen, TextData, Title};

const LICENCES: &str = "/usr/share/fliks/licenses.txt";
/// Lines on screen, and characters on a line.
const SHOWN: usize = 24;
const WIDE: usize = 120;

pub struct TextPage {
    title: Title,
    lines: Option<Vec<String>>,
    top: usize,
    shown: Rc<VecModel<SharedString>>,
}

/// Cuts long lines, so that only what is on screen reaches the interface.
fn wrap(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for line in text.lines() {
        let chars: Vec<char> = line.chars().collect();
        lines.extend(chars.chunks(WIDE).map(|c| c.iter().collect()));
        if chars.is_empty() {
            lines.push(String::new());
        }
    }
    lines
}

fn scrolled(top: usize, key: Key, lines: usize) -> usize {
    let to = match key {
        Key::Up => top.saturating_sub(4),
        Key::Down => top + 4,
        Key::Left | Key::Rewind => top.saturating_sub(SHOWN),
        Key::Right | Key::Forward => top + SHOWN,
        _ => top,
    };
    to.min(lines.saturating_sub(SHOWN))
}

impl TextPage {
    fn new(title: Title) -> Self {
        Self { title, lines: None, top: 0, shown: Rc::default() }
    }

    pub fn licences() -> Self {
        Self::new(Title::Licences)
    }

    pub fn report() -> Self {
        Self::new(Title::Report)
    }
}

impl Page for TextPage {
    fn screen(&self) -> Screen {
        Screen::Text
    }

    fn load(&mut self, cx: &mut Cx) {
        let (licences, sys) = (self.title == Title::Licences, cx.sys.clone());
        cx.run(
            move || match licences {
                true => wrap(&std::fs::read_to_string(LICENCES).unwrap_or_default()),
                false => wrap(&sys.log().join("\n")),
            },
            move |page: &mut Self, _, lines| {
                // The log is read from its end.
                page.top = if licences { 0 } else { lines.len().saturating_sub(SHOWN) };
                page.lines = Some(lines);
            },
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            key => self.top = scrolled(self.top, key, self.lines.as_ref().map_or(0, Vec::len)),
        }
    }

    fn render(&mut self, window: &AppWindow, _cx: &mut Cx) {
        let data = window.global::<TextData>();
        let lines = self.lines.as_deref().unwrap_or_default();
        sync(&self.shown, lines.iter().skip(self.top).take(SHOWN).map(|l| l.as_str().into()).collect());
        data.set_title(self.title);
        data.set_lines(self.shown.clone().into());
        data.set_waiting(self.lines.is_none());
        data.set_empty(self.lines.as_ref().is_some_and(Vec::is_empty));
        data.set_more(self.top + SHOWN < lines.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_texts_are_cut_and_scrolled_within_their_ends() {
        assert_eq!(wrap(&format!("a\n\n{}", "b".repeat(WIDE + 1))).len(), 4);
        assert_eq!(scrolled(0, Key::Up, 100), 0);
        assert_eq!(scrolled(0, Key::Right, 100), SHOWN);
        assert_eq!(scrolled(75, Key::Down, 100), 100 - SHOWN);
        assert_eq!(scrolled(0, Key::Down, 3), 0);
    }
}
