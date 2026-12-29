//! The queue's panel, over a page or the player.

use fliks_core::focus::Key;
use fliks_core::{spoiler, watch_queue};
use slint::ComponentHandle;

use super::App;
use crate::images::{Fit, Spec};
use crate::pages::player::{Ahead, Queued, Target};
use crate::pages::{Cmd, Picked, QueuePanel, Section, title};
use crate::{AppWindow, QueueData, QueueRow, TitleText, draw};

/// What is on screen: the page on top, and the number of the player over it.
pub(crate) type Surface = (Option<u64>, Option<u64>);

/// What a second OK is compared on: the surface, the panel's focus, and the saver or its notice.
pub(crate) type OkScreen = (Surface, Option<Option<i64>>, bool);

/// The panel lives only over what it was opened on.
fn close_outlived<P>(panel: &mut Option<(Surface, P)>, now: Surface) {
    panel.take_if(|(over, _)| *over != now);
}

/// Over a page the panel takes every key; over the player, the transport keys stay the player's.
fn takes(key: Key, over_player: bool) -> bool {
    !over_player || matches!(key, Key::Up | Key::Down | Key::Left | Key::Right | Key::Ok | Key::Back | Key::Menu)
}

/// The rows the panel lists: all but what plays.
fn waiting(queue: &Ahead, playing: Option<Target>) -> Vec<(i64, &Queued)> {
    let rows = queue.rows.iter().filter(|(_, q)| Some(q.target) != playing);
    rows.map(|(row, q)| (*row, q)).collect()
}

impl App {
    /// The top bar has its button while something is queued.
    pub(super) fn has_queued(&self) -> bool {
        self.cx.queue().is_some_and(|q| !q.rows.is_empty())
    }

    pub(crate) fn queue_shown(&self) -> bool {
        self.queue_panel.is_some()
    }

    fn surface(&self) -> Surface {
        (self.nav.top().map(|e| e.id), self.playing.as_ref().map(|s| s.id))
    }

    pub(crate) fn ok_screen(&self, saver: bool) -> OkScreen {
        (self.surface(), self.queue_panel.as_ref().map(|(_, panel)| panel.focused()), saver)
    }

    /// `on` is the title to have in focus.
    pub(crate) fn open_queue(&mut self, on: Option<Target>) {
        let playing = self.playing.as_ref().map(|s| s.target);
        let Some(queue) = self.cx.queue() else { return };
        let rows = waiting(queue, playing);
        if !rows.is_empty() {
            let panel = QueuePanel::new(&rows, on.and_then(|t| queue.row_of(t)));
            self.queue_panel = Some((self.surface(), panel));
        }
    }

    /// False when the key is not for the panel.
    pub(super) fn queue_key(&mut self, key: Key) -> bool {
        if !takes(key, self.playing.is_some()) {
            return false;
        }
        let playing = self.playing.as_ref().map(|s| s.target);
        let (Some((_, panel)), Some(queue)) = (&mut self.queue_panel, self.cx.queue()) else { return false };
        let list = queue.list;
        match panel.key(key, &waiting(queue, playing), playing.is_none()) {
            None => {}
            Some(Picked::Close) => self.queue_panel = None,
            Some(Picked::Play(target)) => {
                self.bar = None;
                self.play(target);
            }
            Some(Picked::Details(media)) => self.cx.cmds.push(Cmd::Open(title(*media))),
            Some(Picked::Remove(row)) => self.edit_queue(|q| q.without(row), move |c| watch_queue::remove(c, list, row)),
            Some(Picked::Reorder(shown)) => {
                let sent = shown.clone();
                self.edit_queue(move |q| q.arrange(&sent), move |c| watch_queue::reorder(c, &shown));
            }
            Some(Picked::Clear) => self.edit_queue(
                |q| q.rows.clear(),
                |c| match watch_queue::current(c)? {
                    Some(list) => c.call("DELETE", &list, &serde_json::Value::Null),
                    None => Ok(()),
                },
            ),
        }
        true
    }

    pub(super) fn render_queue(&mut self, window: &AppWindow) {
        let data = window.global::<QueueData>();
        let playing = self.playing.as_ref().map(|s| s.target);
        // The button focused in the bar is gone with the last title.
        if self.bar == Some(Section::Queue) && !self.has_queued() {
            self.open_bar();
        }
        let surface = self.surface();
        close_outlived(&mut self.queue_panel, surface);
        let user = self.cx.client.user();
        let queue = self.cx.queue().cloned();
        let images = &mut self.cx.images;
        if let (Some((_, panel)), Some(queue)) = (&mut self.queue_panel, &queue) {
            let rows = waiting(queue, playing);
            if !rows.is_empty() {
                let text = window.global::<TitleText>();
                let view = panel.draw(&rows, playing.is_none(), |q, near| {
                    let hidden = spoiler::hidden(user.as_ref(), q.look.watched);
                    let (line, still) = match &q.episode {
                        Some((season, episode, name)) => {
                            let name = name.as_deref().filter(|_| !hidden.title).unwrap_or_default();
                            (text.invoke_numbered(*season, *episode, name.into()), q.look.still.as_ref().filter(|_| !hidden.still))
                        }
                        None => (q.look.year.map(|y| y.to_string()).unwrap_or_default().into(), None),
                    };
                    let spec = still.or(q.look.art.as_ref()).filter(|_| near).map(|u| Spec::new(u, 304, 171, Fit::Cover(12)));
                    let (art, has_art) = draw::ready(images, spec);
                    QueueRow { title: q.name.as_str().into(), line, art, has_art, progress: q.look.progress, ..QueueRow::default() }
                });
                data.set_view(view);
                return data.set_open(true);
            }
        }
        // Emptied, or of another account.
        self.queue_panel = None;
        data.set_open(false);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::QueueRow;
    use crate::nav::LastOk;

    fn queued(media: i64) -> Queued {
        Queued { target: Target { media, episode: None }, name: media.to_string(), episode: None, look: Default::default() }
    }

    #[test]
    fn a_bounced_ok_after_opening_the_panel_or_removing_a_title_is_dropped() {
        let (a, b) = (queued(1), queued(2));
        let rows = [(10, &a), (20, &b)];
        let screen = |panel: Option<&QueuePanel>| -> OkScreen { ((Some(1), None), panel.map(QueuePanel::focused), false) };
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut last = LastOk::default();
        assert!(!last.doubles(Key::Ok, screen(None), at(0)));
        let mut panel = QueuePanel::new(&rows, None);
        assert!(last.doubles(Key::Ok, screen(Some(&panel)), at(100)), "it would play the first row");

        panel.key(Key::Right, &rows, false);
        panel.key(Key::Right, &rows, false);
        assert!(!last.doubles(Key::Ok, screen(Some(&panel)), at(1000)));
        assert!(panel.key(Key::Ok, &rows, false).is_some(), "removed");
        panel.draw(&rows[1..], false, |_, _| QueueRow::default());
        assert!(last.doubles(Key::Ok, screen(Some(&panel)), at(1100)), "it would remove the next one too");
    }

    #[test]
    fn the_panel_goes_with_what_it_was_opened_over() {
        let page = Some(1);
        let goes = |over, now| {
            let mut panel = Some((over, ()));
            close_outlived(&mut panel, now);
            panel.is_none()
        };
        assert!(!goes((page, None), (page, None)));
        assert!(goes((page, None), (page, Some(1))), "a title sent from a phone");
        assert!(goes((page, Some(1)), (page, Some(2))), "another one, over the player");
        assert!(goes((page, Some(1)), (page, None)), "the player closing");
        assert!(goes((page, None), (Some(2), None)), "a page opened under it");
    }

    #[test]
    fn over_a_page_the_panel_takes_every_key() {
        for key in [Key::PlayPause, Key::Rewind, Key::Forward, Key::Stop] {
            assert!(takes(key, false) && !takes(key, true));
        }
        assert!(takes(Key::Ok, true));
    }
}
