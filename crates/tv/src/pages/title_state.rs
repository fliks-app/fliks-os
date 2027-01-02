//! What a film's and a show's page both hold, read and do.

use fliks_core::api::{Client, Result};
use fliks_core::models::{ContinueItem, Likes, List, Media, Resume};
use fliks_core::party::Item;
use fliks_core::watch_queue::Add;

use super::cast::Cast;
use super::party::{PartyPage, View};
use super::player::Target;
use super::queue_panel;
use super::report::{self, Report};
use super::{Cmd, Cx, Page};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleButton {
    Play,
    Like,
    Watched,
    Restart,
    /// Adds to the account's queue.
    Queue,
    Unresume,
    Cast,
    Report,
    /// Opens the list of the others.
    Menu,
    /// Watch it with others.
    Party,
}

/// Those shown, from the left.
pub struct Buttons(Vec<TitleButton>);

impl Buttons {
    pub fn new(first: &[TitleButton]) -> Self {
        Self(first.to_vec())
    }

    /// Takes the new ones and says where the focus of `col` goes: to the first when its button went.
    pub fn lay(&mut self, shown: Vec<TitleButton>, col: usize) -> usize {
        let on = self.0.get(col).copied();
        self.0 = shown;
        self.0.iter().position(|&b| Some(b) == on).unwrap_or(0)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn get(&self, col: usize) -> Option<TitleButton> {
        self.0.get(col).copied()
    }

    /// Where `button` is, -1 when it is not shown.
    pub fn at(&self, button: TitleButton) -> i32 {
        self.0.iter().position(|&b| b == button).map_or(-1, |at| at as i32)
    }
}

/// What a page opened from the buttons answers to.
pub enum Asked {
    /// The dialog before the title leaves "Continue watching".
    Unresume,
    Report(Report),
}

pub struct TitleState {
    pub media: Media,
    /// The title's own answer is in: before it, `media` is what the list knew.
    pub loaded: bool,
    /// Loads asked before that answer.
    asks: u32,
    /// `None` until the server says: a blind toggle could undo the wrong thing.
    pub liked: Option<bool>,
    pub resume: Option<Resume>,
    /// In "Continue watching".
    pub started: bool,
    /// The server takes problem reports.
    pub reportable: bool,
    /// The server has a queue.
    pub queue: bool,
    /// It has watch parties.
    pub party: bool,
    pub cast: Cast,
    pub buttons: Buttons,
    pub asked: Option<Asked>,
}

impl TitleState {
    pub fn new(media: Media, buttons: &[TitleButton]) -> Self {
        Self {
            media,
            loaded: false,
            asks: 0,
            liked: None,
            resume: None,
            started: false,
            reportable: false,
            queue: false,
            party: false,
            cast: Cast::default(),
            buttons: Buttons::new(buttons),
            asked: None,
        }
    }

    /// What is known later, in its order.
    pub fn later(&self, restart: bool, has_file: bool) -> Vec<TitleButton> {
        let later = [
            (TitleButton::Restart, restart),
            (TitleButton::Queue, self.queue && has_file),
            (TitleButton::Party, self.party && has_file),
            (TitleButton::Unresume, self.started),
            (TitleButton::Cast, !self.cast.is_empty()),
            (TitleButton::Report, self.reportable && has_file),
        ];
        later.into_iter().filter_map(|(button, shown)| shown.then_some(button)).collect()
    }

    /// A load before the title's answer; true for the first, which takes the parts with it.
    fn first_ask(&mut self) -> bool {
        self.asks += 1;
        self.asks == 1
    }

    /// At the title's answer: parts asked with a title the server did not give may be lost too.
    fn parts_lost(&self) -> bool {
        !self.loaded && self.asks > 1
    }
}

pub trait TitlePage: Page {
    fn state(&mut self) -> &mut TitleState;

    fn lay(&mut self);

    /// The title's own answer.
    fn set_media(&mut self, media: Media, cx: &mut Cx);

    /// What only this kind of page reads under its title.
    fn parts(&mut self, cx: &mut Cx);
}

/// The title and what is under it, asked together: only the title can fail the page.
pub fn load<P: TitlePage>(page: &mut P, cx: &mut Cx) {
    let id = page.state().media.id;
    let media = move |c: &Client| c.get::<Media>(&format!("/api/media/{id}"));
    let done = |page: &mut P, cx: &mut Cx, media| {
        let again = page.state().parts_lost();
        page.set_media(media, cx);
        if again {
            parts(page, cx);
        }
    };
    if page.state().loaded {
        cx.extra(media, done);
        return parts(page, cx);
    }
    let first = page.state().first_ask();
    cx.fetch(media, done);
    if first {
        parts(page, cx);
    }
}

fn parts<P: TitlePage>(page: &mut P, cx: &mut Cx) {
    let id = page.state().media.id;
    page.state().queue = cx.client.has_queue();
    page.state().party = cx.party.available;
    ask_liked::<P>(cx, id);
    cx.extra(
        move |c| in_row(c, id),
        |page: &mut P, _, found| {
            page.state().started = found;
            page.lay();
        },
    );
    // It does not change while the page is open.
    if page.state().cast.is_empty() {
        cx.extra(
            move |c| Cast::read(c, id),
            |page: &mut P, _, found| {
                page.state().cast = found;
                page.lay();
            },
        );
    }
    // An older server, or a refusal: no button and no word. A server that is away says neither.
    cx.spawn(report::offered, |page: &mut P, _, found| {
        if found.as_ref().is_err_and(|e| e.passes()) {
            return;
        }
        page.state().reportable = found.is_ok();
        page.lay();
    });
    page.parts(cx);
}

fn ask_liked<P: TitlePage>(cx: &mut Cx, id: i64) {
    cx.extra(move |c| c.get::<Likes>(&format!("/api/likes/state/{id}")), |page: &mut P, _, found| page.state().liked = Some(found.media));
}

/// OK on the heart.
pub fn like<P: TitlePage>(page: &mut P, cx: &mut Cx) {
    let id = page.state().media.id;
    let Some(liked) = page.state().liked else {
        cx.cmds.push(Cmd::ActionFailed);
        return ask_liked::<P>(cx, id);
    };
    cx.like(id, !liked, |page: &mut P| page.state().liked.get_or_insert_default());
}

/// OK on the queue button, or on a row of its list: a title already queued leaves the queue.
pub fn enqueue<P: TitlePage>(page: &mut P, cx: &mut Cx, what: Add) {
    let media = page.state().media.id;
    let target = match what {
        Add::Media(id) => Some(Target { media: id, episode: None }),
        Add::Episode(id) => Some(Target { media, episode: Some(id) }),
        Add::Season(_) | Add::Collection(_) => None,
    };
    if let Some(at) = target.and_then(|t| cx.queued(t)) {
        return queue_panel::remove(cx, Some(at), |_: &mut P, _| {});
    }
    queue_panel::add(cx, what, |page: &mut P, cx| {
        page.state().queue = cx.client.has_queue();
        page.lay();
    });
}

/// The choices of a watch party for this title, or one of its episodes.
pub fn watch_together<P: TitlePage>(page: &mut P, cx: &mut Cx, episode: Option<i64>, name: String) {
    let item = Item { media_id: page.state().media.id, episode_id: episode, title: name, ..Item::default() };
    cx.cmds.push(Cmd::Open(Box::new(PartyPage::new(View::Offer(Box::new(item))))));
}

/// OK on "Remove from Continue watching".
pub fn ask_unresume<P: TitlePage>(page: &mut P, cx: &mut Cx, series: bool) {
    page.state().asked = Some(Asked::Unresume);
    cx.cmds.push(Cmd::AskUnresume { name: page.state().media.title.clone(), series });
}

/// The answer of a page opened from the buttons.
pub fn chosen<P: TitlePage>(page: &mut P, index: usize, cx: &mut Cx) {
    let id = page.state().media.id;
    match page.state().asked.take() {
        Some(Asked::Unresume) => unresume(cx, id, |page: &mut P, _| {
            page.state().started = false;
            page.lay();
        }),
        Some(Asked::Report(report)) => report::send::<P>(cx, &report, index),
        None => page.state().cast.chosen(index, cx),
    }
}

/// Whether the title is in the home page's "Continue watching".
fn in_row(c: &Client, id: i64) -> Result<bool> {
    Ok(c.get::<List<ContinueItem>>("/api/playback/continue-watching")?.0.iter().any(|i| i.media_id == id))
}

/// Takes the title out of "Continue watching", a show with all its episodes.
pub fn unresume<P: Page>(cx: &Cx, id: i64, done: fn(&mut P, &mut Cx)) {
    cx.act("DELETE", format!("/api/playback/hide/{id}"), serde_json::Value::Null, done);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_asked_again_once_after_a_title_that_was_refused() {
        let mut state = TitleState::new(Media::default(), &[]);
        assert!(state.first_ask() && !state.parts_lost(), "answered at once");
        assert!(!state.first_ask() && state.parts_lost(), "refused, then given");
        state.loaded = true;
        assert!(!state.parts_lost());
    }
}
