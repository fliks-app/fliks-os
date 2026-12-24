use fliks_core::focus::Key;
use fliks_system::audio::{Channels, Kind, Output};

use super::Pane;
use crate::cursor::Cursor;
use crate::pages::{ChoicePage, Cmd, Cx, choice as choice_row};
use crate::sheet::{Sheet, row};
use crate::{Head, Note, Row, RowIcon, Title};

#[derive(Clone, PartialEq)]
enum Item {
    Output(String),
    Channels,
    Passthrough,
    Delay,
    Night,
    Voices,
    Level,
}

#[derive(Default)]
pub struct Sound {
    cursor: Cursor<Item>,
    offset: f32,
    settings_offset: f32,
}

/// The rows under the outputs. A compressed stream goes through as it is: only its delay can change.
fn settings(cx: &Cx) -> Vec<Item> {
    let passes = cx.sound.passes_through();
    let decoded = !(cx.prefs.settings.sound.passthrough && passes);
    let filters = [Item::Night, Item::Voices, Item::Level].into_iter().filter(move |_| decoded);
    let speakers = [Some(Item::Channels), passes.then_some(Item::Passthrough), Some(Item::Delay)];
    speakers.into_iter().flatten().chain(filters).collect()
}

fn setting_row(item: &Item, cx: &Cx) -> Row {
    let choice = &cx.prefs.settings.sound;
    let switch = |title, on| Row { title, switch: true, on, ..row() };
    match item {
        Item::Passthrough => switch(Title::Passthrough, choice.passthrough),
        Item::Night => switch(Title::Night, choice.night),
        Item::Voices => switch(Title::Voices, choice.voices),
        Item::Level => switch(Title::Level, choice.level),
        Item::Delay => {
            let value = format!("{:+} ms", cx.sound.delay(choice));
            Row { title: Title::Delay, stepper: true, value_text: value.into(), ..row() }
        }
        _ => choice_row(Title::Speakers, &options(cx)),
    }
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
        self.cursor.set(outputs.chain(settings(cx)).collect(), Vec::new());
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
        let step = match key {
            Key::Left => -1,
            Key::Right => 1,
            _ => 0,
        };
        if step != 0 && self.cursor.current() == Some(&Item::Delay) {
            cx.sound.shift_delay(step, &mut cx.prefs.settings.sound);
            Self::changed(cx);
            return true;
        }
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        let choice = &mut cx.prefs.settings.sound;
        match self.cursor.current().cloned() {
            Some(Item::Output(id)) => {
                cx.sound.pick(&id, choice);
                Self::changed(cx);
            }
            Some(Item::Channels) => cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::Speakers, options(cx))))),
            Some(Item::Passthrough) => {
                choice.passthrough ^= true;
                Self::changed(cx);
            }
            Some(Item::Night) => {
                choice.night ^= true;
                Self::changed(cx);
            }
            Some(Item::Voices) => {
                choice.voices ^= true;
                Self::changed(cx);
            }
            Some(Item::Level) => {
                choice.level ^= true;
                Self::changed(cx);
            }
            Some(Item::Delay) | None => {}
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
        sheet.list(rows, focus, 2, &mut self.offset);
        sheet.gap();
        let settings = settings(cx);
        let rows = settings.iter().map(|item| setting_row(item, cx)).collect();
        let focus = settings.iter().position(|item| current == Some(item));
        sheet.list(rows, focus, 5, &mut self.settings_offset);
        Note::None
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        if let Some(&(layout, _)) = layouts(cx).get(index) {
            cx.prefs.settings.sound.channels = layout;
            Self::changed(cx);
        }
    }
}
