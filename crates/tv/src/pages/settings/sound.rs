use fliks_core::focus::Key;
use fliks_system::audio::{Channels, Kind, Output};
use fliks_system::bluetooth;

use super::{Pane, run};
use crate::app::standby::VolumeButtons;
use crate::cursor::Cursor;
use crate::pages::{AddPage, ChoicePage, Cmd, Cx, choice as choice_row};
use crate::sheet::{Sheet, row};
use crate::{Note, Row, RowIcon, Title};

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Output,
    AddHeadset,
    VolumeButtons,
    Channels,
    Passthrough,
    Night,
    Voices,
    Level,
}

#[derive(Default)]
pub struct Sound {
    cursor: Cursor<Item>,
    offset: f32,
    busy: bool,
    no_bluetooth: bool,
    /// The row whose choice page is open, and the outputs it lists: they may come and go meanwhile.
    open: Option<Item>,
    listed: Vec<String>,
}

fn items(outputs: usize, headset: bool, cec: bool, passthrough: bool) -> Vec<Item> {
    let all = [
        (Item::Output, outputs > 1),
        (Item::AddHeadset, headset),
        (Item::VolumeButtons, cec),
        (Item::Channels, true),
        (Item::Passthrough, passthrough),
        (Item::Night, true),
        (Item::Voices, true),
        (Item::Level, true),
    ];
    all.into_iter().filter(|i| i.1).map(|i| i.0).collect()
}

fn setting_row(item: &Item, cx: &Cx) -> Row {
    let choice = &cx.prefs.settings.sound;
    let switch = |title, on| Row { title, switch: true, on, ..row() };
    match item {
        Item::VolumeButtons => choice_row(Title::VolumeButtons, &volume_buttons(cx)),
        Item::Passthrough => switch(Title::Passthrough, choice.passthrough),
        Item::Night => switch(Title::Night, choice.night),
        Item::Voices => switch(Title::Voices, choice.voices),
        Item::Level => switch(Title::Level, choice.level),
        Item::Output => choice_row(Title::Output, &outputs(cx)),
        Item::AddHeadset => Row { icon: RowIcon::Headphones, title: Title::ConnectHeadset, chevron: true, ..row() },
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

const VOLUME_BUTTONS: [(VolumeButtons, Title); 3] =
    [(VolumeButtons::Tv, Title::VolumeTv), (VolumeButtons::Box, Title::VolumeBox), (VolumeButtons::Nothing, Title::VolumeNothing)];

fn volume_buttons(cx: &Cx) -> Vec<Row> {
    let chosen = cx.prefs.settings.power.volume_buttons;
    VOLUME_BUTTONS.map(|(buttons, title)| Row { title, check: buttons == chosen, ..row() }).into()
}

fn outputs(cx: &Cx) -> Vec<Row> {
    let used = cx.sound.current().map(|o| o.id.as_str());
    cx.sound.outputs().iter().map(|o| output_row(o, used == Some(o.id.as_str()))).collect()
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
        let items = items(cx.sound.outputs().len(), !self.no_bluetooth, cx.sys.has_cec(), cx.sound.passes_through());
        self.cursor.set(items, Vec::new());
    }

    fn choose(&mut self, item: Item, title: Title, rows: Vec<Row>, cx: &mut Cx) {
        self.open = Some(item);
        cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(title, rows))));
    }

    fn changed(cx: &mut Cx) {
        cx.save_prefs();
        cx.cmds.push(Cmd::Sound);
    }
}

impl Pane for Sound {
    fn refresh(&mut self, _tick: u32, cx: &mut Cx) {
        self.follow(cx);
        if std::mem::replace(&mut self.busy, true) {
            return;
        }
        let sys = cx.sys.clone();
        run(
            cx,
            move || bluetooth::missing(&sys.bluetooth()),
            |pane: &mut Self, _, missing| (pane.busy, pane.no_bluetooth) = (false, missing),
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        self.follow(cx);
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        let choice = &mut cx.prefs.settings.sound;
        match self.cursor.current().copied() {
            Some(Item::AddHeadset) => cx.cmds.push(Cmd::Open(Box::new(AddPage::headset()))),
            Some(Item::Output) => {
                self.listed = cx.sound.outputs().iter().map(|o| o.id.clone()).collect();
                self.choose(Item::Output, Title::Output, outputs(cx), cx);
            }
            Some(Item::Channels) => self.choose(Item::Channels, Title::Speakers, options(cx), cx),
            Some(Item::VolumeButtons) => self.choose(Item::VolumeButtons, Title::VolumeButtons, volume_buttons(cx), cx),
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
            None => {}
        }
        true
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        self.follow(cx);
        let current = self.cursor.current().filter(|_| focused);
        let items = self.cursor.list();
        let rows = items.iter().map(|item| setting_row(item, cx)).collect();
        let focus = items.iter().position(|item| current == Some(item));
        sheet.fill(rows, focus, super::TOP, &mut self.offset);
        Note::None
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        let choice = &mut cx.prefs.settings.sound;
        match self.open {
            Some(Item::Output) => {
                let Some(id) = self.listed.get(index) else { return };
                cx.sound.pick(id, choice);
            }
            Some(Item::VolumeButtons) => {
                let Some(&(buttons, _)) = VOLUME_BUTTONS.get(index) else { return };
                cx.prefs.settings.power.volume_buttons = buttons;
            }
            _ => {
                let Some(&(layout, _)) = layouts(cx).get(index) else { return };
                cx.prefs.settings.sound.channels = layout;
            }
        }
        Self::changed(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_there_only_when_it_can_do_something() {
        use Item::*;
        assert!(items(1, false, false, false) == [Channels, Night, Voices, Level], "one output is no choice");
        assert!(items(2, true, true, true) == [Output, AddHeadset, VolumeButtons, Channels, Passthrough, Night, Voices, Level]);
    }
}
