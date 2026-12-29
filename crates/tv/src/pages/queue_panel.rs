//! The account's queue: its panel, over the pages and the player, and what the title pages add to it.

use fliks_core::api::{Client, Error};
use fliks_core::focus::Key;
use fliks_core::models::{Kind, Media};
use fliks_core::watch_queue::{self, Add, Added};
use slint::SharedString;

use super::player::{Queued, Target};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, Shown, row};
use crate::{Head, Message, Row, SheetView, Title};

const WIDTH: f32 = 600.0;
/// Rows on screen at once.
const SEEN: usize = 6;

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

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Play,
    Details,
    Move,
    Remove,
}

impl Act {
    fn title(self) -> Title {
        match self {
            Self::Play => Title::QueuePlay,
            Self::Details => Title::QueueDetails,
            Self::Move => Title::QueueMove,
            Self::Remove => Title::QueueRemove,
        }
    }
}

enum Stage {
    List,
    /// What a row offers.
    Acts(i64, Cursor<Act>),
    /// A row taken by the arrows, and the order it makes.
    Carry(i64, Vec<i64>),
    /// "Clear the queue?"
    Sure(Cursor<bool>),
}

fn cursor<T: PartialEq + Clone>(items: Vec<T>) -> Cursor<T> {
    let mut cursor = Cursor::default();
    cursor.set(items, Vec::new());
    cursor
}

/// Over the player there is no page to open.
fn acts(rows: usize, details: bool) -> Vec<Act> {
    let acts = [(Act::Play, true), (Act::Details, details), (Act::Move, rows > 1), (Act::Remove, true)];
    acts.into_iter().filter_map(|(act, there)| there.then_some(act)).collect()
}

pub struct QueuePanel {
    spots: Cursor<Spot>,
    stage: Stage,
    offset: f32,
    shown: Shown,
}

impl QueuePanel {
    /// Opens with the focus on the row `on`, on the first one without.
    pub fn new(rows: &[(i64, &Queued)], on: Option<i64>) -> Self {
        let mut panel = Self { spots: Cursor::default(), stage: Stage::List, offset: 0.0, shown: Shown::default() };
        panel.follow(rows, true);
        on.iter().for_each(|&row| panel.spots.focus(&Spot::Row(row)));
        panel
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
            Stage::Acts(id, offered) if has(*id) => offered.set(acts(rows.len(), details), Vec::new()),
            Stage::Carry(id, order) if has(*id) => order.retain(|&o| has(o)),
            Stage::Acts(..) | Stage::Carry(..) => self.stage = Stage::List,
            Stage::List | Stage::Sure(_) => {}
        }
        let spots = self.listed(rows).iter().map(|r| Spot::Row(r.0)).chain([Spot::Clear]).collect();
        self.spots.set_back(spots);
    }

    pub fn key(&mut self, key: Key, rows: &[(i64, &Queued)], details: bool) -> Option<Picked> {
        self.follow(rows, details);
        match &mut self.stage {
            Stage::List => match key {
                Key::Ok => match *self.spots.current()? {
                    Spot::Row(id) => self.stage = Stage::Acts(id, cursor(acts(rows.len(), details))),
                    Spot::Clear => self.stage = Stage::Sure(cursor(vec![false, true])),
                },
                Key::Back | Key::Menu => return Some(Picked::Close),
                _ => {
                    self.spots.press(key);
                }
            },
            Stage::Acts(id, offered) => match key {
                Key::Ok => {
                    let (id, act) = (*id, *offered.current()?);
                    self.stage = Stage::List;
                    let queued = rows.iter().find(|r| r.0 == id)?.1;
                    return match act {
                        Act::Play => Some(Picked::Play(queued.target)),
                        Act::Details => {
                            let kind = if queued.episode.is_some() { Kind::Series } else { Kind::Movie };
                            let media = Media { id: queued.target.media, kind, title: queued.name.clone(), ..Media::default() };
                            Some(Picked::Details(Box::new(media)))
                        }
                        Act::Move => {
                            self.stage = Stage::Carry(id, rows.iter().map(|r| r.0).collect());
                            None
                        }
                        Act::Remove => Some(Picked::Remove(id)),
                    };
                }
                Key::Back | Key::Left | Key::Menu => self.stage = Stage::List,
                _ => {
                    offered.press(key);
                }
            },
            Stage::Carry(id, order) => match key {
                Key::Up | Key::Down => {
                    let at = order.iter().position(|o| o == id)?;
                    let to = if key == Key::Up { at.checked_sub(1) } else { Some(at + 1).filter(|&to| to < order.len()) };
                    to.into_iter().for_each(|to| order.swap(at, to));
                }
                Key::Ok => {
                    let order = std::mem::take(order);
                    self.stage = Stage::List;
                    return Some(Picked::Reorder(order));
                }
                Key::Back => self.stage = Stage::List,
                _ => {}
            },
            Stage::Sure(answer) => match key {
                Key::Ok => {
                    let yes = *answer.current()?;
                    self.stage = Stage::List;
                    return yes.then_some(Picked::Clear);
                }
                Key::Back => self.stage = Stage::List,
                _ => {
                    answer.press(key);
                }
            },
        }
        None
    }

    /// `head` names the panel and `name` one of its rows.
    pub fn draw(
        &mut self,
        rows: &[(i64, &Queued)],
        details: bool,
        head: SharedString,
        name: impl Fn(&Queued) -> SharedString,
    ) -> SheetView {
        self.follow(rows, details);
        let named = |text: SharedString| Row { head: Head::Named, text, ..row() };
        let at = |on: Option<usize>, lines: Vec<Row>, head: Row| (on, lines, head);
        let (focus, lines, head) = match &self.stage {
            Stage::List | Stage::Carry(..) => {
                let carried = match self.stage {
                    Stage::Carry(id, _) => Some(id),
                    _ => None,
                };
                let line = |(id, queued): (i64, &Queued)| {
                    let value = if carried == Some(id) { Title::QueueCarried } else { Title::None };
                    Row { text: name(queued), value, chevron: carried.is_none(), ..row() }
                };
                let mut lines: Vec<Row> = self.listed(rows).into_iter().map(line).collect();
                lines.extend(carried.is_none().then(|| Row { title: Title::QueueClear, ..row() }));
                at(self.spots.current().and_then(|on| self.spots.list().iter().position(|s| s == on)), lines, named(head))
            }
            Stage::Acts(id, offered) => {
                let title = rows.iter().find(|r| r.0 == *id).map(|r| name(r.1)).unwrap_or_default();
                let lines = offered.list().iter().map(|act| Row { title: act.title(), ..row() }).collect();
                at(offered.current().and_then(|on| offered.list().iter().position(|a| a == on)), lines, named(title))
            }
            Stage::Sure(answer) => {
                let lines = answer.list().iter().map(|&yes| Row { title: if yes { Title::Yes } else { Title::No }, ..row() });
                let question = Row { head: Head::ClearQueue, ..row() };
                at(answer.current().map(|&yes| usize::from(yes)), lines.collect(), question)
            }
        };
        let mut sheet = Sheet::new(WIDTH);
        sheet.head(head);
        sheet.list(lines, focus, SEEN, &mut self.offset);
        self.shown.show(sheet)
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
        Queued { target: Target { media, episode: None }, name: media.to_string(), episode: None }
    }

    fn keys(panel: &mut QueuePanel, rows: &[(i64, &Queued)], keys: &[Key]) -> Option<Picked> {
        keys.iter().fold(None, |_, &key| panel.key(key, rows, false))
    }

    #[test]
    fn a_row_is_played_carried_or_removed_and_clearing_asks_first() {
        let (a, b, c) = (queued(1), queued(2), queued(3));
        let rows = [(10, &a), (20, &b), (30, &c)];
        let mut panel = QueuePanel::new(&rows, Some(20));
        assert!(matches!(keys(&mut panel, &rows, &[Key::Ok, Key::Ok]), Some(Picked::Play(t)) if t.media == 2));
        // Over the player: Play, Move, Remove.
        assert!(keys(&mut panel, &rows, &[Key::Ok, Key::Down, Key::Ok, Key::Up]).is_none(), "carried");
        assert!(matches!(keys(&mut panel, &rows, &[Key::Ok]), Some(Picked::Reorder(o)) if o == [20, 10, 30]));
        assert!(matches!(keys(&mut panel, &rows, &[Key::Ok, Key::Down, Key::Down, Key::Ok]), Some(Picked::Remove(20))));
        assert!(keys(&mut panel, &rows, &[Key::Down, Key::Down, Key::Ok, Key::Ok]).is_none(), "No is in focus");
        assert!(matches!(keys(&mut panel, &rows, &[Key::Ok, Key::Down, Key::Ok]), Some(Picked::Clear)));
        assert!(matches!(keys(&mut panel, &rows, &[Key::Back]), Some(Picked::Close)));
    }

    #[test]
    fn a_carried_row_gone_from_the_queue_is_let_go() {
        let (a, b) = (queued(1), queued(2));
        let rows = [(10, &a), (20, &b)];
        let mut panel = QueuePanel::new(&rows, None);
        keys(&mut panel, &rows, &[Key::Ok, Key::Down, Key::Ok, Key::Down]);
        assert!(keys(&mut panel, &rows[1..], &[Key::Ok]).is_none());
        assert!(matches!(panel.stage, Stage::Acts(20, _)));
    }
}
