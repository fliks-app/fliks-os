//! The account's queue: its panel, over the pages and the player, and what the title pages add to it.

use std::rc::Rc;

use fliks_core::api::{Client, Error};
use fliks_core::focus::Key;
use fliks_core::models::{Kind, Media};
use fliks_core::watch_queue::{self, Add, Added};
use slint::VecModel;

use super::player::{Queued, Target};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::draw::sync;
use crate::{Message, QueueRow, QueueView, Title, sheet};

const PITCH: f32 = 116.0;
/// A row without the gap under it.
const BODY: f32 = 108.0;
/// Rows on screen at once.
const SEEN: f32 = 6.0;

/// What the panel asks of the app.
pub enum Picked {
    Play(Target),
    /// The title's own page.
    Details(Box<Media>),
    Remove(i64),
    /// The rows as the panel now has them.
    Reorder(Vec<i64>),
    Clear,
    Close,
}

#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Row(i64),
    Clear,
}

/// What OK does on a row: the row itself, then its buttons, numbered as `queue.slint` has them.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Play,
    Details,
    Move,
    Remove,
}

enum Stage {
    List,
    /// A row taken by the arrows, and the order it makes.
    Carry(i64, Vec<i64>),
    /// "Clear the queue?", with Yes in focus or not.
    Sure(bool),
}

/// Over the player there is no page to open.
fn acts(rows: usize, details: bool) -> Vec<Act> {
    let acts = [(Act::Play, true), (Act::Details, details), (Act::Move, rows > 1), (Act::Remove, true)];
    acts.into_iter().filter_map(|(act, there)| there.then_some(act)).collect()
}

pub struct QueuePanel {
    spots: Cursor<Spot>,
    /// Kept from row to row, to remove several in a row.
    act: Act,
    stage: Stage,
    offset: f32,
    shown: Rc<VecModel<QueueRow>>,
}

impl QueuePanel {
    /// Opens with the focus on the row `on`, on the first one without.
    pub fn new(rows: &[(i64, &Queued)], on: Option<i64>) -> Self {
        let mut panel = Self { spots: Cursor::default(), act: Act::Play, stage: Stage::List, offset: 0.0, shown: Rc::default() };
        panel.follow(rows, true);
        on.iter().for_each(|&row| panel.spots.focus(&Spot::Row(row)));
        panel
    }

    /// The row in focus, `None` on "Clear queue".
    pub fn focused(&self) -> Option<i64> {
        match self.spots.current() {
            Some(&Spot::Row(id)) => Some(id),
            _ => None,
        }
    }

    /// The rows as listed: a carried one is where it was taken to.
    fn listed<'a>(&self, rows: &[(i64, &'a Queued)]) -> Vec<(i64, &'a Queued)> {
        let mut rows = rows.to_vec();
        if let Stage::Carry(_, order) = &self.stage {
            rows.sort_by_key(|(id, _)| order.iter().position(|o| o == id).unwrap_or(order.len()));
        }
        rows
    }

    /// The queue can change under the open panel.
    fn follow(&mut self, rows: &[(i64, &Queued)], details: bool) {
        let has = |id: i64| rows.iter().any(|r| r.0 == id);
        match &mut self.stage {
            Stage::Carry(id, order) if has(*id) => order.retain(|&o| has(o)),
            Stage::Carry(..) => self.stage = Stage::List,
            Stage::List | Stage::Sure(_) => {}
        }
        if !acts(rows.len(), details).contains(&self.act) {
            self.act = Act::Play;
        }
        let spots = self.listed(rows).iter().map(|r| Spot::Row(r.0)).chain([Spot::Clear]).collect();
        self.spots.set_back(spots);
    }

    pub fn key(&mut self, key: Key, rows: &[(i64, &Queued)], details: bool) -> Option<Picked> {
        self.follow(rows, details);
        match &mut self.stage {
            Stage::List => match key {
                Key::Ok => match *self.spots.current()? {
                    Spot::Clear => self.stage = Stage::Sure(false),
                    Spot::Row(id) => {
                        let queued = rows.iter().find(|r| r.0 == id)?.1;
                        match self.act {
                            Act::Play => return Some(Picked::Play(queued.target)),
                            Act::Details => {
                                let kind = if queued.episode.is_some() { Kind::Series } else { Kind::Movie };
                                let media = Media { id: queued.target.media, kind, title: queued.name.clone(), ..Media::default() };
                                return Some(Picked::Details(Box::new(media)));
                            }
                            Act::Move => self.stage = Stage::Carry(id, rows.iter().map(|r| r.0).collect()),
                            Act::Remove => return Some(Picked::Remove(id)),
                        }
                    }
                },
                // Whatever button is armed, on a row.
                Key::PlayPause => {
                    let queued = rows.iter().find(|r| Some(r.0) == self.focused())?.1;
                    return Some(Picked::Play(queued.target));
                }
                Key::Left | Key::Right => {
                    let offered = acts(rows.len(), details);
                    let at = offered.iter().position(|&a| a == self.act).unwrap_or(0);
                    let to = if key == Key::Left { at.saturating_sub(1) } else { (at + 1).min(offered.len() - 1) };
                    self.act = offered[to];
                }
                Key::Back | Key::Menu => return Some(Picked::Close),
                _ => {
                    self.spots.press(key);
                }
            },
            Stage::Carry(id, order) => match key {
                Key::Up | Key::Down => {
                    let at = order.iter().position(|o| o == id)?;
                    let to = if key == Key::Up { at.saturating_sub(1) } else { (at + 1).min(order.len() - 1) };
                    order.swap(at, to);
                }
                Key::Ok => {
                    let order = std::mem::take(order);
                    self.stage = Stage::List;
                    return Some(Picked::Reorder(order));
                }
                Key::Back | Key::Menu => self.stage = Stage::List,
                _ => {}
            },
            Stage::Sure(yes) => match key {
                Key::Left => *yes = false,
                Key::Right => *yes = true,
                Key::Ok => {
                    let yes = *yes;
                    self.stage = Stage::List;
                    return yes.then_some(Picked::Clear);
                }
                Key::Back | Key::Menu => self.stage = Stage::List,
                _ => {}
            },
        }
        None
    }

    /// `look` says what a row shows; `near` while its picture is worth asking for.
    pub fn draw(&mut self, rows: &[(i64, &Queued)], details: bool, mut look: impl FnMut(&Queued, bool) -> QueueRow) -> QueueView {
        self.follow(rows, details);
        let listed = self.listed(rows);
        let (carried, sure) = match self.stage {
            Stage::Carry(id, _) => (Some(id), None),
            Stage::Sure(yes) => (None, Some(yes)),
            Stage::List => (None, None),
        };
        let focus = match (carried, self.spots.current()) {
            (Some(id), _) | (None, Some(&Spot::Row(id))) => listed.iter().position(|r| r.0 == id),
            _ => None,
        };
        let extent = (listed.len() as f32 * PITCH - (PITCH - BODY)).max(0.0);
        let height = extent.min(SEEN * PITCH - (PITCH - BODY));
        // On "Clear queue", the list shows its end.
        let top = focus.map_or(extent, |at| at as f32 * PITCH);
        sheet::follow(&mut self.offset, top, top + BODY, extent, height);
        let offset = self.offset;
        let lines = listed.iter().enumerate().map(|(at, (id, queued))| {
            let y = at as f32 * PITCH;
            let near = y + PITCH >= offset && y <= offset + height;
            QueueRow {
                y,
                focused: focus == Some(at),
                act: self.act as i32,
                details,
                movable: rows.len() > 1,
                carried: carried == Some(*id),
                ..look(queued, near)
            }
        });
        sync(&self.shown, lines.collect());
        QueueView {
            rows: self.shown.clone().into(),
            height,
            offset,
            extent,
            clear_focused: carried.is_none() && focus.is_none(),
            sure: sure.is_some(),
            yes: sure == Some(true),
        }
    }
}

/// Adds to the queue and says how it went.
pub fn add<P: Page>(cx: &Cx, what: Add, after: fn(&mut P, &mut Cx)) {
    let name = cx.title_text(Title::Queue);
    cx.changing(
        move |c| watch_queue::add(c, &name, what),
        move |page: &mut P, cx, added| {
            cx.cmds.push(match added {
                Ok(Added::Yes) => Cmd::Toast(Message::Queued),
                Ok(Added::Already) => Cmd::Toast(Message::AlreadyQueued),
                Err(Error::SignedOut) => Cmd::SignIn,
                Ok(Added::NoQueue) => Cmd::Toast(Message::QueueUnsupported),
                Err(_) => Cmd::ActionFailed,
            });
            cx.cmds.push(Cmd::ReadQueue);
            after(page, cx);
        },
    );
}

/// Takes the row `at` (list, row) out; `None` when the queue read holds it no longer.
pub fn remove<P: Page>(cx: &mut Cx, at: Option<(i64, i64)>, after: fn(&mut P, &mut Cx)) {
    let work = move |c: &Client| at.map_or(Ok(()), |(list, row)| watch_queue::remove(c, list, row));
    cx.changing(work, move |page: &mut P, cx, done| {
        match done {
            Ok(()) => cx.cmds.extend(at.map(|_| Cmd::Toast(Message::Unqueued))),
            Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
            Err(_) => cx.cmds.push(Cmd::ActionFailed),
        }
        cx.cmds.push(Cmd::ReadQueue);
        after(page, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queued(media: i64) -> Queued {
        Queued { target: Target { media, episode: None }, name: media.to_string(), episode: None, look: Default::default() }
    }

    fn keys(panel: &mut QueuePanel, rows: &[(i64, &Queued)], keys: &[Key]) -> Option<Picked> {
        keys.iter().fold(None, |_, &key| panel.key(key, rows, false))
    }

    #[test]
    fn a_row_is_played_carried_or_removed_and_clearing_asks_first() {
        let (a, b, c) = (queued(1), queued(2), queued(3));
        let rows = [(10, &a), (20, &b), (30, &c)];
        let mut panel = QueuePanel::new(&rows, Some(20));
        assert!(matches!(keys(&mut panel, &rows, &[Key::Ok]), Some(Picked::Play(t)) if t.media == 2));
        // Over the player a row's buttons are Move and Remove.
        assert!(keys(&mut panel, &rows, &[Key::Right, Key::Ok, Key::Up]).is_none(), "carried");
        assert!(matches!(keys(&mut panel, &rows, &[Key::Ok]), Some(Picked::Reorder(o)) if o == [20, 10, 30]));
        assert!(matches!(keys(&mut panel, &rows, &[Key::Right, Key::Right, Key::Ok]), Some(Picked::Remove(20))));
        assert!(keys(&mut panel, &rows, &[Key::Down, Key::Down, Key::Ok, Key::Ok]).is_none(), "No is in focus");
        assert!(matches!(keys(&mut panel, &rows, &[Key::Ok, Key::Right, Key::Ok]), Some(Picked::Clear)));
        assert!(matches!(keys(&mut panel, &rows, &[Key::Back]), Some(Picked::Close)));
    }

    #[test]
    fn play_pause_plays_the_row_in_focus_whatever_is_armed() {
        let (a, b) = (queued(1), queued(2));
        let rows = [(10, &a), (20, &b)];
        let mut panel = QueuePanel::new(&rows, Some(20));
        assert!(matches!(keys(&mut panel, &rows, &[Key::Right, Key::PlayPause]), Some(Picked::Play(t)) if t.media == 2));
        assert!(keys(&mut panel, &rows, &[Key::Down, Key::PlayPause]).is_none(), "not on Clear");
    }

    #[test]
    fn a_carried_row_gone_from_the_queue_is_let_go() {
        let (a, b) = (queued(1), queued(2));
        let rows = [(10, &a), (20, &b)];
        let mut panel = QueuePanel::new(&rows, None);
        keys(&mut panel, &rows, &[Key::Right, Key::Ok, Key::Down]);
        // A lone row cannot be moved: OK is back to playing it.
        assert!(matches!(keys(&mut panel, &rows[1..], &[Key::Ok]), Some(Picked::Play(t)) if t.media == 2));
    }
}
