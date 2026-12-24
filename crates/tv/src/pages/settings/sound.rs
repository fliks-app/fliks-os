use fliks_core::focus::Key;
use fliks_system::audio::{Channels, Kind, Output};

use super::Pane;
use crate::cursor::Cursor;
use crate::pages::{ChoicePage, Cmd, Cx, choice};
use crate::sheet::{Sheet, row};
use crate::{Head, Note, Row, RowIcon, Title};

#[derive(Clone, PartialEq)]
enum Item {
    Output(String),
    Channels,
    Passthrough,
}

#[derive(Default)]
pub struct Sound {
    cursor: Cursor<Item>,
    offset: f32,
}

/// The speaker layouts to pick from, 5.1 only where the output takes it.
fn layouts(cx: &Cx) -> Vec<(Channels, Row)> {
    let surround = cx.sound.surround();
    let chosen = cx.prefs.settings.sound.channels;
    [(Channels::Auto, Title::SoundAuto), (Channels::Stereo, Title::Stereo), (Channels::Surround, Title::Surround)]
        .into_iter()
        .filter(|&(layout, _)| surround || layout != Channels::Surround)
        .map(|(layout, title)| (layout, Row { title, check: layout == chosen, ..row() }))
        .collect()
}

fn options(cx: &Cx) -> Vec<Row> {
    layouts(cx).into_iter().map(|(_, row)| row).collect()
}

fn output_row(output: &Output, current: bool) -> Row {
    let (icon, title) = match output.kind {
        Kind::Tv => (RowIcon::Screen, Title::TvScreen),
        Kind::Usb => (RowIcon::Speaker, Title::None),
        Kind::Headset => (RowIcon::Headphones, Title::None),
    };
    Row { icon, title, text: output.name.as_str().into(), check: current, ..row() }
}

impl Sound {
    /// Outputs come and go, and so does what each one offers.
    fn follow(&mut self, cx: &Cx) {
        let outputs = cx.sound.outputs().iter().map(|o| Item::Output(o.id.clone()));
        let passthrough = cx.sound.passes_through().then_some(Item::Passthrough);
        self.cursor.set(outputs.chain([Item::Channels]).chain(passthrough).collect(), Vec::new());
    }

    fn changed(cx: &mut Cx) {
        cx.save_prefs();
        cx.cmds.push(Cmd::Sound);
    }
}

impl Pane for Sound {
    fn refresh(&mut self, _tick: u32, cx: &mut Cx) {
        self.follow(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        self.follow(cx);
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        match self.cursor.current().cloned() {
            Some(Item::Output(id)) => {
                cx.sound.pick(&id, &mut cx.prefs.settings.sound);
                Self::changed(cx);
            }
            Some(Item::Channels) => cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::Speakers, options(cx))))),
            Some(Item::Passthrough) => {
                cx.prefs.settings.sound.passthrough ^= true;
                Self::changed(cx);
            }
            None => {}
        }
        true
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        self.follow(cx);
        let current = self.cursor.current().filter(|_| focused);
        sheet.header(Head::Output);
        let used = cx.sound.current().map(|o| o.id.as_str());
        let outputs = cx.sound.outputs();
        let rows = outputs.iter().map(|o| output_row(o, used == Some(o.id.as_str()))).collect();
        let focus = outputs.iter().position(|o| current == Some(&Item::Output(o.id.clone())));
        sheet.list(rows, focus, 3, &mut self.offset);
        sheet.gap();
        let mut rows = vec![choice(Title::Speakers, &options(cx))];
        if cx.sound.passes_through() {
            let on = cx.prefs.settings.sound.passthrough;
            rows.push(Row { title: Title::Passthrough, switch: true, on, ..row() });
        }
        let focus = match current {
            Some(Item::Channels) => Some(0),
            Some(Item::Passthrough) => Some(1),
            _ => None,
        };
        sheet.list(rows, focus, 2, &mut 0.0);
        Note::None
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        if let Some(&(layout, _)) = layouts(cx).get(index) {
            cx.prefs.settings.sound.channels = layout;
            Self::changed(cx);
        }
    }
}
