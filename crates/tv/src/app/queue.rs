//! The queue's panel, over a page or the player.

use fliks_core::focus::Key;
use fliks_core::{spoiler, watch_queue};
use slint::ComponentHandle;

use super::App;
use crate::images::{Fit, Spec};
use crate::pages::player::{Ahead, Queued, Target};
use crate::pages::{Cmd, Picked, QueuePanel, Section, title};
use crate::{AppWindow, QueueData, QueueRow, TitleText, draw};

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

    /// `on` is the title to have in focus.
    pub(crate) fn open_queue(&mut self, on: Option<Target>) {
        let playing = self.playing.as_ref().map(|s| s.target);
        let Some(queue) = self.cx.queue() else { return };
        let rows = waiting(queue, playing);
        if !rows.is_empty() {
            self.queue_panel = Some(QueuePanel::new(&rows, on.and_then(|t| queue.row_of(t))));
        }
    }

    /// False when the key is not for the panel.
    pub(super) fn queue_key(&mut self, key: Key) -> bool {
        if !matches!(key, Key::Up | Key::Down | Key::Left | Key::Right | Key::Ok | Key::Back | Key::Menu) {
            return false;
        }
        let playing = self.playing.as_ref().map(|s| s.target);
        let (Some(panel), Some(queue)) = (&mut self.queue_panel, self.cx.queue()) else { return false };
        let list = queue.list;
        match panel.key(key, &waiting(queue, playing), playing.is_none()) {
            None => {}
            Some(Picked::Close) => self.queue_panel = None,
            Some(Picked::Play(target)) => {
                (self.queue_panel, self.bar) = (None, None);
                self.play(target);
            }
            Some(Picked::Details(media)) => {
                (self.queue_panel, self.bar) = (None, None);
                self.cx.cmds.push(Cmd::Open(title(*media)));
            }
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
        let user = self.cx.client.user();
        let queue = self.cx.queue().cloned();
        let images = &mut self.cx.images;
        if let (Some(panel), Some(queue)) = (&mut self.queue_panel, &queue) {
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
