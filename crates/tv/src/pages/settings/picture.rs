use fliks_core::focus::Key;
use fliks_screen::Choice;
use fliks_screen::modes::Mode;

use super::Pane;
use crate::cursor::Cursor;
use crate::pages::choice::{ChoicePage, choice};
use crate::pages::{Cmd, Cx};
use crate::sheet::{Sheet, row};
use crate::{Btn, Head, Note, Row, Sub, Title};

/// A mode as it is stored: width, height, hundredths of a hertz.
type Key3 = (u32, u32, u32);

#[derive(Clone, PartialEq)]
enum Item {
    Resolution,
    Rate,
}

/// The mode shown until it is kept.
struct Trial {
    chosen: Option<Choice>,
    /// What was stored before, put back unless the new one is kept.
    before: Option<Choice>,
    keep: bool,
}

pub struct Picture {
    cursor: Cursor<Item>,
    /// The modes of the open `ChoicePage`, after "Automatic".
    offered: Vec<Key3>,
    trial: Option<Trial>,
}

impl Default for Picture {
    fn default() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(vec![Item::Resolution, Item::Rate], Vec::new());
        Self { cursor, offered: Vec::new(), trial: None }
    }
}

/// The stored mode, when it was chosen on the screen `tv`.
fn here(chosen: Option<Choice>, tv: Option<u64>) -> Option<Key3> {
    chosen.filter(|c| Some(c.0) == tv).map(|c| c.1)
}

fn size((width, height, _): Key3) -> String {
    format!("{width} × {height}")
}

fn hertz((_, _, rate): Key3) -> String {
    format!("{}", f64::from(rate) / 100.0)
}

/// The modes worth picking for the menus: the largest and fastest first.
fn offered(modes: &[Mode]) -> Vec<Key3> {
    let mut keys: Vec<Key3> = modes.iter().filter(|m| m.refresh > 29.0).map(Mode::key).collect();
    keys.sort_by_key(|&(w, h, r)| std::cmp::Reverse((w * h, w, r)));
    keys.dedup();
    keys
}

/// Each size the screen takes, with its rates.
fn accepts(modes: &[Mode]) -> Vec<(String, String)> {
    let mut keys: Vec<Key3> = modes.iter().map(Mode::key).collect();
    keys.sort_by_key(|&(w, h, r)| (std::cmp::Reverse((w * h, w)), r));
    keys.dedup();
    keys.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1))
        .map(|same| (size(same[0]), format!("{} Hz", same.iter().map(|&k| hertz(k)).collect::<Vec<_>>().join(" · "))))
        .collect()
}

fn options(offered: &[Key3], chosen: Option<Key3>) -> Vec<Row> {
    let automatic = !chosen.is_some_and(|c| offered.contains(&c));
    let mut rows = vec![Row { title: Title::Automatic, check: automatic, ..row() }];
    rows.extend(offered.iter().map(|&key| {
        let text = format!("{} · {} Hz", size(key), hertz(key)).into();
        Row { text, check: chosen == Some(key), ..row() }
    }));
    rows
}

impl Pane for Picture {
    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        let Some(screen) = cx.screen.clone() else { return false };
        if let Some(trial) = self.trial.as_mut().filter(|_| screen.trial_left().is_some()) {
            match key {
                Key::Left => trial.keep = false,
                Key::Right => trial.keep = true,
                Key::Ok => {
                    let kept = trial.keep && screen.keep();
                    if !trial.keep {
                        screen.revert();
                    }
                    cx.prefs.settings.resolution = if kept { trial.chosen } else { trial.before };
                    cx.save_prefs();
                    self.trial = None;
                }
                _ => {}
            }
            return true;
        }
        if key != Key::Ok {
            return self.cursor.press(key);
        }
        match self.cursor.current() {
            Some(Item::Resolution) => {
                self.offered = offered(&screen.modes().0);
                let rows = options(&self.offered, here(cx.prefs.settings.resolution, screen.tv()));
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::Resolution, rows))));
            }
            Some(Item::Rate) => {
                let on = !cx.prefs.match_rate();
                cx.prefs.settings.match_rate = Some(on);
                screen.prefer(cx.prefs.settings.resolution, on);
                cx.save_prefs();
            }
            None => {}
        }
        true
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        let Some(screen) = &cx.screen else { return };
        let mode = index.checked_sub(1).and_then(|i| self.offered.get(i).copied());
        let chosen = mode.zip(screen.tv()).map(|(mode, tv)| (tv, mode));
        // Nothing stored during the trial: a restart in the middle of it is automatic.
        let before = std::mem::take(&mut cx.prefs.settings.resolution);
        screen.try_mode(chosen);
        cx.save_prefs();
        self.trial = Some(Trial { chosen, before, keep: false });
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let Some(screen) = cx.screen.clone() else { return Note::None };
        let (modes, current) = screen.modes();
        let left = screen.trial_left();
        // Ran out, or the screen refused it.
        if left.is_none()
            && let Some(trial) = self.trial.take()
        {
            cx.prefs.settings.resolution = trial.before;
            cx.save_prefs();
        }
        let chosen = self.trial.as_ref().map_or(cx.prefs.settings.resolution, |t| t.chosen);
        let chosen = here(chosen, screen.tv());
        let resolution = choice(Title::Resolution, &options(&offered(&modes), chosen));
        let rate = Row { title: Title::MatchRate, switch: true, on: cx.prefs.match_rate(), ..row() };
        let current = current.key();
        let focus = self.cursor.current().filter(|_| focused && self.trial.is_none());
        sheet.list(vec![resolution, rate], focus.map(|i| usize::from(*i == Item::Rate)), 2, &mut 0.0);
        if let (Some(trial), Some(left)) = (&self.trial, left) {
            sheet.gap();
            sheet.card(Row { title: Title::KeepPicture, sub: Sub::GoingBack, text: left.to_string().into(), ..row() }, None);
            let button = if trial.keep { Btn::Yes } else { Btn::No };
            sheet.buttons(&[Btn::No, Btn::Yes], focused.then_some(button));
            return Note::None;
        }
        let now = format!("{} · {} Hz", size(current), hertz(current)).into();
        sheet.card(Row { title: Title::CurrentPicture, detail: now, ..row() }, None);
        sheet.card(Row { title: Title::BlackScreen, ..row() }, None);
        sheet.gap();
        sheet.header(Head::Accepts);
        // The four largest fit on the pane; the choice above lists them all.
        for (i, (text, rates)) in accepts(&modes).into_iter().take(4).enumerate() {
            sheet.card(Row { text: text.into(), detail: rates.into(), ..row() }, Some(i % 2));
        }
        Note::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screen_is_listed_largest_first() {
        let mode = |width, height, refresh| Mode { width, height, refresh };
        let modes = [mode(1280, 720, 60.0), mode(1920, 1080, 23.976), mode(1920, 1080, 60.0), mode(1920, 1080, 60.0)];
        assert_eq!(offered(&modes), [(1920, 1080, 6000), (1280, 720, 6000)]);
        assert_eq!(accepts(&modes)[0], ("1920 × 1080".into(), "23.98 · 60 Hz".into()));
    }
}
