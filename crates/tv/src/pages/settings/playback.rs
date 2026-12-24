use fliks_core::focus::Key;

use super::Pane;
use crate::Note;
use crate::pages::Cx;
use crate::sheet::Sheet;

pub struct Playback;

impl Pane for Playback {
    // Drop once it has a row.
    fn shown(&self) -> bool {
        false
    }

    fn key(&mut self, _key: Key, _cx: &mut Cx) -> bool {
        false
    }

    fn draw(&mut self, _sheet: &mut Sheet, _focused: bool, _cx: &mut Cx) -> Note {
        Note::None
    }
}
