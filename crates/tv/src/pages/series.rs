use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use fliks_core::api::{Error, User};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{Media, Resume, Season};
use fliks_core::spoiler::{self, Hidden};
use fliks_core::watch_queue::Add;
use fliks_screen::mpv::redact;
use slint::{ComponentHandle, VecModel};

use super::player::Target;
use super::report::{self, Report};
use super::title_state::{self, Asked, TitleButton, TitlePage, TitleState};
use super::{Cmd, Cx, Page, Sought, confirmed};
use crate::cursor::Cursor;
use crate::draw::{self, scroll, slots, sync};
use crate::images::{Fit, Spec};
use crate::sheet::{Sheet, Shown, row};
use crate::{AppWindow, EpisodeRow, Head, Row, Screen, SeriesData, Title};

const SLOTS: usize = 12;
const EPISODES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Zone {
    Buttons,
    /// The name of the season, over its episodes.
    Season,
    Episodes,
}

/// What opens over the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum List {
    Seasons,
    Menu,
    /// What can be marked as watched.
    Marks,
    /// What can be added to the queue.
    Queue,
}

/// A row of a [`List`]; the numbers are places in the show and in the season on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Season(usize),
    Do(TitleButton),
    Show,
    OnSeason,
    OneEpisode(usize),
}

pub struct SeriesPage {
    state: TitleState,
    /// `None` until the server says: nothing is toggled blind.
    watched: Option<Vec<i64>>,
    progress: HashMap<i64, f32>,
    /// The server has said whether there is a place to resume.
    resume_read: bool,
    /// Play was asked before it could be told which episode: the [`Sought::mark`] of then.
    asked: Option<u64>,
    /// One of the two answers that name the episode did not come.
    failed: bool,
    season: usize,
    zone: Zone,
    /// The button in focus, or the last one that was.
    col: usize,
    episodes: Focus,
    list: Option<List>,
    picks: Cursor<Pick>,
    picks_offset: f32,
    /// OK was pressed once on a toggle that would lose a position.
    armed: Option<Instant>,
    /// The focus is the person's: a new next episode does not take it.
    held: bool,
    first: usize,
    pick_rows: Shown,
    episode_rows: Rc<VecModel<EpisodeRow>>,
}

/// Seasons shown: specials only when there is nothing else.
fn trim_seasons(media: &mut Media) {
    media.seasons.sort_by_key(|s| s.season_number);
    if media.seasons.iter().any(|s| s.season_number > 0) {
        media.seasons.retain(|s| s.season_number > 0);
    }
    for season in &mut media.seasons {
        season.episodes.sort_by_key(|e| e.episode_number);
    }
}

impl SeriesPage {
    pub fn new(media: Media) -> Self {
        Self {
            state: TitleState::new(media, &[TitleButton::Play, TitleButton::Like]),
            watched: None,
            progress: HashMap::new(),
            resume_read: false,
            asked: None,
            failed: false,
            season: 0,
            zone: Zone::Buttons,
            col: 0,
            episodes: Focus::new(&[], Vertical::Align),
            list: None,
            picks: Cursor::default(),
            picks_offset: 0.0,
            armed: None,
            held: false,
            first: 0,
            pick_rows: Shown::default(),
            episode_rows: Rc::default(),
        }
    }

    fn episode_count(&self) -> usize {
        self.state.media.seasons.get(self.season).map_or(0, |s| s.episodes.len())
    }

    fn select_season(&mut self, season: usize) {
        if season != self.season {
            self.season = season;
            self.first = 0;
            self.episodes = Focus::new(&vec![1; self.episode_count()], Vertical::Align);
        }
    }

    /// The episode "Play" starts: the one to resume, else the first not watched.
    fn next_episode(&self) -> Option<(usize, usize)> {
        let all = || {
            self.state
                .media
                .seasons
                .iter()
                .enumerate()
                .flat_map(|(s, season)| season.episodes.iter().enumerate().map(move |(e, ep)| (s, e, ep)))
        };
        let resumed = self.state.resume.as_ref().and_then(|r| r.episode_id);
        all()
            .find(|(_, _, ep)| Some(ep.id) == resumed)
            .or_else(|| all().find(|(_, _, ep)| ep.has_file && !self.seen(ep.id)))
            .or_else(|| all().next())
            .map(|(s, e, _)| (s, e))
    }

    fn next_id(&self) -> Option<i64> {
        let (season, episode) = self.next_episode()?;
        Some(self.state.media.seasons.get(season)?.episodes.get(episode)?.id)
    }

    /// Takes one answer in. The focus goes to the next episode when that one changes, unless it is held.
    fn apply(&mut self, change: impl FnOnce(&mut Self)) {
        let before = self.next_id();
        let season = self.state.media.seasons.get(self.season);
        let number = season.map(|s| s.season_number);
        let episode = season.and_then(|s| s.episodes.get(self.episodes.row())).map(|e| e.id);
        change(self);
        self.lay();
        if !self.held && before != self.next_id() {
            let (season, episode) = self.next_episode().unwrap_or_default();
            self.seat(season, episode);
        } else {
            let season = self.state.media.seasons.iter().position(|s| Some(s.season_number) == number).unwrap_or(0);
            let found = self.state.media.seasons.get(season).and_then(|s| s.episodes.iter().position(|e| Some(e.id) == episode));
            self.seat(season, found.unwrap_or(self.episodes.row()));
        }
        if self.zone == Zone::Episodes && self.episode_count() == 0 || self.zone == Zone::Season && !self.several() {
            self.zone = Zone::Buttons;
        }
    }

    fn several(&self) -> bool {
        self.state.media.seasons.len() > 1
    }

    fn resumed(&mut self, resume: Option<Resume>) {
        self.resume_read = true;
        self.apply(|page| page.state.resume = resume);
    }

    fn unread(&mut self, what: &str, error: Error, cx: &mut Cx) {
        if matches!(error, Error::SignedOut) {
            return cx.cmds.push(Cmd::SignIn);
        }
        eprintln!("{what} not read: {}", redact(&format!("{error:?}")));
        self.failed = true;
        if self.asked.take().is_some() {
            cx.cmds.push(Cmd::ActionFailed);
        }
        cx.cmds.push(Cmd::Partial);
    }

    /// The episode Play starts now; `None` keeps the ask until the server has said which.
    fn ask_play(&mut self, sought: &Sought) -> Option<(usize, usize)> {
        self.asked = Some(sought.mark());
        self.due_play(sought)
    }

    fn due_play(&mut self, sought: &Sought) -> Option<(usize, usize)> {
        if !self.state.loaded || self.watched.is_none() || !self.resume_read {
            return None;
        }
        // Standby forgets what was asked: nothing starts while the box sleeps.
        sought.awaits(self.asked.take()?).then(|| self.next_episode())?
    }

    fn answered(&mut self, cx: &mut Cx) {
        if cx.id == cx.top
            && let Some(at) = self.due_play(&cx.sought)
        {
            self.play(at, cx);
        }
    }

    fn seat(&mut self, season: usize, episode: usize) {
        self.season = season;
        self.episodes = Focus::new(&vec![1; self.episode_count()], Vertical::Align);
        self.episodes.set(episode, 0);
        self.first = scroll(self.first, self.episodes.row(), EPISODES);
    }

    fn resumes(&self) -> bool {
        let next = self.next_id();
        self.state.resume.as_ref().is_some_and(|r| r.position_seconds > 0.0 && r.episode_id == next)
    }

    fn seen(&self, id: i64) -> bool {
        self.watched.as_ref().is_some_and(|w| w.contains(&id))
    }

    /// What this episode's row must not show.
    fn hidden(&self, user: Option<&User>, id: i64) -> Hidden {
        spoiler::hidden(user, self.seen(id))
    }

    /// Whether marking the show has something to do: the server leaves the specials alone.
    fn markable(&self) -> bool {
        self.watched.is_some() && self.has_episodes()
    }

    /// Every episode there is to see has been.
    fn all_watched<'a>(&self, mut seasons: impl Iterator<Item = &'a Season>) -> bool {
        seasons.all(|s| s.episodes.iter().filter(|e| e.has_file).all(|e| self.seen(e.id)))
    }

    /// Whether the show, specials aside, has a file to play.
    fn has_episodes(&self) -> bool {
        let seasons = self.state.media.seasons.iter().filter(|s| s.season_number > 0);
        seasons.flat_map(|s| &s.episodes).any(|e| e.has_file)
    }

    fn picks(&self, list: List) -> Vec<Pick> {
        match list {
            List::Seasons => (0..self.state.media.seasons.len()).map(Pick::Season).collect(),
            List::Menu => {
                let has_file = self.state.media.seasons.iter().flat_map(|s| &s.episodes).any(|e| e.has_file);
                let marks = (self.watched.is_some() && self.episode_count() > 0).then_some(TitleButton::Watched);
                marks.into_iter().chain(self.state.later(self.resumes(), has_file)).map(Pick::Do).collect()
            }
            List::Marks | List::Queue => {
                let season = self.state.media.seasons.get(self.season).filter(|s| s.id > 0 && s.episodes.iter().any(|e| e.has_file));
                let show = if list == List::Queue { self.has_episodes() } else { self.markable() }.then_some(Pick::Show);
                let file = |&at: &usize| list == List::Marks || self.state.media.seasons[self.season].episodes[at].has_file;
                let episodes = (0..self.episode_count()).filter(file).map(Pick::OneEpisode);
                show.into_iter().chain(season.map(|_| Pick::OnSeason)).chain(episodes).collect()
            }
        }
    }

    fn open(&mut self, list: List) {
        self.list = Some(list);
        self.picks = Cursor::default();
        self.picks.set(self.picks(list), Vec::new());
        self.picks_offset = 0.0;
        match list {
            List::Seasons => self.picks.focus(&Pick::Season(self.season)),
            List::Menu => {}
            List::Marks | List::Queue => self.picks.focus(&Pick::OneEpisode(self.episodes.row())),
        }
    }

    fn list_key(&mut self, list: List, key: Key, armed: Option<Instant>, cx: &mut Cx) {
        match key {
            Key::Back | Key::Left if matches!(list, List::Marks | List::Queue) => self.open(List::Menu),
            Key::Back | Key::Left | Key::Menu => self.list = None,
            Key::Ok => match self.picks.current().copied() {
                Some(Pick::Season(season)) => {
                    self.list = None;
                    self.select_season(season);
                    self.enter();
                }
                Some(Pick::Do(TitleButton::Watched)) => self.open(List::Marks),
                Some(Pick::Do(TitleButton::Queue)) => self.open(List::Queue),
                Some(pick @ (Pick::Show | Pick::OnSeason | Pick::OneEpisode(_))) if list == List::Queue => {
                    self.list = None;
                    if let Some(what) = self.addable(pick) {
                        title_state::enqueue(self, cx, what);
                    }
                }
                Some(Pick::Do(button)) => {
                    self.list = None;
                    self.press(button, cx);
                }
                Some(Pick::Show) => self.toggle_show(armed, cx),
                Some(Pick::OnSeason) => self.toggle_season(armed, cx),
                Some(Pick::OneEpisode(at)) => self.toggle_episode(at, armed, cx),
                None => {}
            },
            _ => {
                self.picks.press(key);
            }
        }
    }

    /// What a row of the queue's list adds.
    fn addable(&self, pick: Pick) -> Option<Add> {
        let season = self.state.media.seasons.get(self.season);
        match pick {
            Pick::Do(_) | Pick::Season(_) => None,
            Pick::Show => Some(Add::Media(self.state.media.id)),
            Pick::OnSeason => season.map(|s| Add::Season(s.id)),
            Pick::OneEpisode(at) => season?.episodes.get(at).map(|e| Add::Episode(e.id)),
        }
    }

    /// The focus goes to the right: to the episodes, or to the name of a season without any.
    fn enter(&mut self) {
        if self.episode_count() > 0 {
            self.zone = Zone::Episodes;
        } else if self.several() {
            self.zone = Zone::Season;
        }
    }

    fn buttons_key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Ok => {
                if let Some(button) = self.state.buttons.get(self.col) {
                    self.press(button, cx);
                }
            }
            Key::Left => self.col = self.col.saturating_sub(1),
            Key::Right if self.col + 1 < self.state.buttons.len() => self.col += 1,
            Key::Right => self.enter(),
            _ => {}
        }
    }

    fn season_key(&mut self, key: Key) {
        match key {
            Key::Ok => self.open(List::Seasons),
            Key::Left => self.zone = Zone::Buttons,
            Key::Down => self.enter(),
            _ => {}
        }
    }

    fn episode_key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Ok => self.play((self.season, self.episodes.row()), cx),
            Key::Left => self.zone = Zone::Buttons,
            Key::Up if self.episodes.row() == 0 && self.several() => self.zone = Zone::Season,
            Key::Rewind | Key::Forward => drop(self.episodes.jump(key, EPISODES)),
            _ => drop(self.episodes.press(key)),
        }
        self.first = scroll(self.first, self.episodes.row(), EPISODES);
    }

    fn toggle_episode(&mut self, at: usize, armed: Option<Instant>, cx: &mut Cx) {
        let episode = self.state.media.seasons.get(self.season).and_then(|s| s.episodes.get(at));
        let Some(id) = episode.map(|e| e.id) else { return };
        let started = !self.seen(id) && self.progress.get(&id).is_some_and(|&p| p > 0.0);
        if started && !confirmed(&mut self.armed, armed) {
            return;
        }
        let path = format!("/api/playback/media/{}/toggle-watched", self.state.media.id);
        self.toggle(path, serde_json::json!({"episodeId": id}), cx, move |page| page.toggled(id));
    }

    /// Shown at once, so that reading it again keeps the focus where it is.
    fn toggled(&mut self, id: i64) {
        if let Some(watched) = &mut self.watched {
            match watched.iter().position(|&w| w == id) {
                Some(at) => drop(watched.swap_remove(at)),
                None => watched.push(id),
            }
        }
        self.progress.remove(&id);
        if self.state.resume.as_ref().is_some_and(|r| r.episode_id == Some(id)) {
            self.state.resume = None;
        }
    }

    fn toggle_show(&mut self, armed: Option<Instant>, cx: &mut Cx) {
        if !confirmed(&mut self.armed, armed) {
            return;
        }
        let watched = !self.all_watched(self.state.media.seasons.iter());
        let ids = self.state.media.seasons.iter().flat_map(|s| &s.episodes).map(|e| e.id).collect();
        let path = format!("/api/playback/media/{}/toggle-series-watched", self.state.media.id);
        self.toggle(path, serde_json::json!({"watched": watched}), cx, move |page| page.marked(ids, watched));
    }

    fn toggle_season(&mut self, armed: Option<Instant>, cx: &mut Cx) {
        if !confirmed(&mut self.armed, armed) {
            return;
        }
        let Some(season) = self.state.media.seasons.get(self.season) else { return };
        let watched = !self.all_watched(std::iter::once(season));
        let ids = season.episodes.iter().map(|e| e.id).collect();
        let path = format!("/api/playback/media/{}/seasons/{}/toggle-watched", self.state.media.id, season.id);
        self.toggle(path, serde_json::json!({"watched": watched}), cx, move |page| page.marked(ids, watched));
    }

    /// Several at once, shown before they are read again.
    fn marked(&mut self, ids: Vec<i64>, watched: bool) {
        self.progress.retain(|id, _| !ids.contains(id));
        if self.state.resume.as_ref().and_then(|r| r.episode_id).is_some_and(|id| ids.contains(&id)) {
            self.state.resume = None;
        }
        if let Some(seen) = &mut self.watched {
            seen.retain(|id| !ids.contains(id));
            if watched {
                seen.extend(ids);
            }
        }
    }

    fn toggle(&self, path: String, body: serde_json::Value, cx: &mut Cx, done: impl FnOnce(&mut Self) + Send + 'static) {
        cx.change("POST", path, body, move |page: &mut Self, cx, answer| match answer {
            Ok(()) => {
                page.held = true;
                page.apply(done);
                page.load(cx);
            }
            Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
            Err(_) => cx.cmds.push(Cmd::ActionFailed),
        });
    }

    fn play(&self, (season, episode): (usize, usize), cx: &mut Cx) {
        let Some(episode) = self.state.media.seasons.get(season).and_then(|s| s.episodes.get(episode)) else { return };
        cx.cmds.push(if episode.has_file {
            Cmd::Play(Target { media: self.state.media.id, episode: Some(episode.id) })
        } else {
            Cmd::Unavailable
        });
    }

    fn play_next(&mut self, cx: &mut Cx) {
        if let Some(at) = self.ask_play(&cx.sought) {
            self.play(at, cx);
        } else if std::mem::take(&mut self.failed) {
            title_state::load(self, cx);
        }
    }

    fn press(&mut self, button: TitleButton, cx: &mut Cx) {
        let id = self.state.media.id;
        match button {
            TitleButton::Play => self.play_next(cx),
            TitleButton::Menu => self.open(List::Menu),
            TitleButton::Restart => {
                cx.cmds.extend(self.next_id().map(|episode| Cmd::Restart(Target { media: id, episode: Some(episode) })));
            }
            TitleButton::Unresume => title_state::ask_unresume(self, cx, true),
            TitleButton::Cast => self.state.cast.open(cx),
            TitleButton::Like => title_state::like(self, cx),
            TitleButton::Report => self.report(cx),
            TitleButton::Watched => self.open(List::Marks),
            TitleButton::Queue => self.open(List::Queue),
            TitleButton::Party => self.watch_together(cx),
        }
    }

    /// With others, from the episode the list is on, else the next one.
    fn watch_together(&mut self, cx: &mut Cx) {
        let season = self.state.media.seasons.get(self.season);
        let listed = season.and_then(|s| s.episodes.get(self.episodes.row())).filter(|_| self.zone == Zone::Episodes);
        let next = self.next_episode().map(|(s, e)| &self.state.media.seasons[s].episodes[e]);
        let Some(episode) = listed.or(next).filter(|e| e.has_file) else { return cx.cmds.push(Cmd::Unavailable) };
        let name = format!("{} · E{}", self.state.media.title, episode.episode_number);
        let id = episode.id;
        title_state::watch_together(self, cx, Some(id), name);
    }

    /// About the episode the list is on, or the show where it has none: the sheet names it.
    fn report(&mut self, cx: &mut Cx) {
        let season = self.state.media.seasons.get(self.season);
        let episode = season.and_then(|s| Some((s.season_number, s.episodes.get(self.episodes.row())?)));
        let report = Report { media: self.state.media.id, item: episode.map(|(_, e)| e.id), file: None };
        let title = &self.state.media.title;
        let name = episode.map_or_else(|| title.clone(), |(number, e)| format!("{title} · S{number} E{}", e.episode_number));
        self.state.asked = Some(Asked::Report(report));
        report::open(cx, name);
    }

    fn pick_row(&self, pick: Pick, user: Option<&User>) -> Row {
        let seasons = &self.state.media.seasons;
        let named = |season: &Season| match season.season_number {
            0 => Row { title: Title::Specials, ..row() },
            number => Row { title: Title::Season, text: number.to_string().into(), ..row() },
        };
        match pick {
            Pick::Season(at) => {
                let season = &seasons[at];
                let seen = season.episodes.iter().filter(|e| self.seen(e.id)).count();
                Row { value_text: format!("{seen}/{}", season.episodes.len()).into(), check: at == self.season, ..named(season) }
            }
            Pick::Do(TitleButton::Watched) => Row { title: Title::MarkWatched, chevron: true, ..row() },
            Pick::Do(TitleButton::Queue) => Row { title: Title::QueueAdd, chevron: true, ..row() },
            Pick::Do(TitleButton::Restart) => {
                let next = self.next_episode().map_or(0, |(s, e)| seasons[s].episodes[e].episode_number);
                Row { title: Title::RestartEpisode, text: next.to_string().into(), ..row() }
            }
            Pick::Do(TitleButton::Unresume) => Row { title: Title::Unresume, ..row() },
            Pick::Do(TitleButton::Cast) => Row { title: Title::Cast, ..row() },
            Pick::Do(TitleButton::Party) => Row { title: Title::WatchTogether, chevron: true, ..row() },
            Pick::Do(_) => Row { title: Title::Problem, ..row() },
            Pick::Show => Row { title: Title::WholeShow, check: self.all_watched(seasons.iter()), ..row() },
            Pick::OnSeason => {
                let season = &seasons[self.season];
                Row { check: self.all_watched(std::iter::once(season)), ..named(season) }
            }
            Pick::OneEpisode(at) => {
                let episode = &seasons[self.season].episodes[at];
                let number = episode.episode_number;
                let title = episode.title.as_deref().filter(|t| !t.is_empty() && !self.hidden(user, episode.id).title);
                let named = match title {
                    Some(title) => Row { text: format!("{number}. {title}").into(), ..row() },
                    None => Row { title: Title::Episode, text: number.to_string().into(), ..row() },
                };
                Row { check: self.seen(episode.id), ..named }
            }
        }
    }

    fn draw_picks(&mut self, data: &SeriesData, cx: &Cx, user: Option<&User>) {
        data.set_picking(self.list.is_some());
        // The rows of a list stay while it fades.
        let Some(list) = self.list else { return };
        self.picks.set(self.picks(list), Vec::new());
        let mut rows: Vec<Row> = self.picks.list().iter().map(|&pick| self.pick_row(pick, user)).collect();
        let focus = self.picks.current().and_then(|on| self.picks.list().iter().position(|p| p == on));
        if let Some(row) = focus.and_then(|at| rows.get_mut(at)).filter(|_| self.armed.is_some()) {
            row.title = Title::OkConfirm;
        }
        // In the queue's list a tick says "queued", and OK on it removes.
        let media = self.state.media.id;
        for (row, &pick) in rows.iter_mut().zip(self.picks.list()).filter(|_| list == List::Queue) {
            let episode = match self.addable(pick) {
                Some(Add::Episode(id)) => Some(Target { media, episode: Some(id) }),
                _ => None,
            };
            row.check = episode.is_some_and(|target| cx.queued(target).is_some());
        }
        let mut sheet = Sheet::new(if list == List::Seasons { 480.0 } else { 640.0 });
        match list {
            List::Marks => sheet.header(Head::Watched),
            List::Queue => sheet.header(Head::Queue),
            List::Seasons | List::Menu => {}
        }
        sheet.list(rows, focus, 7, &mut self.picks_offset);
        data.set_picks_seasons(list == List::Seasons);
        data.set_picks(self.pick_rows.show(sheet));
    }
}

impl TitlePage for SeriesPage {
    fn state(&mut self) -> &mut TitleState {
        &mut self.state
    }

    fn lay(&mut self) {
        // No Play without an episode to start; it keeps its place, and the focus, until they are known.
        let shown = [
            (TitleButton::Play, !self.state.loaded || self.next_episode().is_some()),
            (TitleButton::Like, true),
            (TitleButton::Menu, !self.picks(List::Menu).is_empty()),
        ];
        let shown = shown.into_iter().filter_map(|(button, shown)| shown.then_some(button)).collect();
        self.col = self.state.buttons.lay(shown, self.col);
    }

    fn set_media(&mut self, mut media: Media, cx: &mut Cx) {
        trim_seasons(&mut media);
        self.apply(|page| {
            page.state.media = media;
            page.state.loaded = true;
        });
        // Play was pressed while only the parts were in.
        self.answered(cx);
    }

    fn parts(&mut self, cx: &mut Cx) {
        let id = self.state.media.id;
        cx.spawn(
            move |c| c.get::<Vec<i64>>(&format!("/api/playback/media/{id}/watched-episodes")),
            |page: &mut Self, cx, found| match found {
                Ok(ids) => {
                    page.apply(|page| page.watched = Some(ids));
                    page.answered(cx);
                }
                Err(e) => page.unread("watched episodes", e, cx),
            },
        );
        cx.extra(
            move |c| c.get::<HashMap<i64, f32>>(&format!("/api/playback/media/{id}/episode-progress")),
            |page: &mut Self, _, found| page.progress = found,
        );
        cx.spawn(
            move |c| c.get::<Option<Resume>>(&format!("/api/playback/media/{id}")),
            |page: &mut Self, cx, found| match found {
                Ok(found) => {
                    page.resumed(found);
                    page.answered(cx);
                }
                Err(e) => page.unread("resume place", e, cx),
            },
        );
    }
}

impl Page for SeriesPage {
    fn screen(&self) -> Screen {
        Screen::Series
    }

    fn load(&mut self, cx: &mut Cx) {
        title_state::load(self, cx);
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.held = false;
            self.load(cx);
        }
    }

    fn plays(&self) -> bool {
        self.next_episode().is_some()
    }

    fn likely_file(&self, target: Target) -> Option<i64> {
        self.state.media.only_file(target.episode).filter(|_| target.media == self.state.media.id)
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let armed = self.armed.take();
        self.held |= self.state.loaded;
        self.state.asked = None;
        // Moving on takes back a Play still waiting.
        self.asked = None;
        if let Some(list) = self.list {
            return self.list_key(list, key, armed, cx);
        }
        match (key, self.zone) {
            (Key::Back, _) => cx.cmds.push(Cmd::Back),
            (Key::PlayPause, _) => self.play_next(cx),
            (Key::Menu, _) if self.state.buttons.at(TitleButton::Menu) >= 0 => self.open(List::Menu),
            (_, Zone::Buttons) => self.buttons_key(key, cx),
            (_, Zone::Season) => self.season_key(key),
            (_, Zone::Episodes) => self.episode_key(key, cx),
        }
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        title_state::chosen(self, index, cx);
    }

    fn picture(&self, size: (f32, f32)) -> Option<Spec> {
        draw::behind(&self.state.media, size)
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<SeriesData>();
        let on = |zone| cx.focused && self.list.is_none() && self.zone == zone;
        data.set_meta(draw::meta(&mut cx.images, &self.state.media, false, false));
        data.set_loaded(self.state.loaded);
        data.set_empty(self.episode_count() == 0);
        data.set_button(if on(Zone::Buttons) { self.col as i32 } else { -1 });
        data.set_season_focused(on(Zone::Season));
        data.set_season_count(self.state.media.seasons.len() as i32);
        let episodes = self.state.media.seasons.get(self.season).map_or(&[][..], |s| &s.episodes);
        data.set_season(self.state.media.seasons.get(self.season).map_or(0, |s| s.season_number));
        data.set_season_episodes(episodes.len() as i32);
        data.set_season_watched(episodes.iter().filter(|e| self.seen(e.id)).count() as i32);
        // A fast scroll is still up to three rows behind.
        let start = self.first.saturating_sub(3);
        let user = cx.client.user();
        let rows = slots(start, episodes.len(), SLOTS).into_iter().map(|index| {
            let Some((i, episode)) = index.and_then(|i| Some((i, episodes.get(i)?))) else { return EpisodeRow::default() };
            let watched = self.seen(episode.id);
            let hidden = self.hidden(user.as_ref(), episode.id);
            // Not asked for at all: a picture half drawn is a spoiler too.
            let still = episode.still_url.as_deref().filter(|_| !hidden.still).map(|u| Spec::new(u, 304, 171, Fit::Cover(12)));
            EpisodeRow {
                number: episode.episode_number,
                title: episode.title.as_deref().filter(|_| !hidden.title).unwrap_or_default().into(),
                overview: episode.overview.as_deref().filter(|_| !hidden.overview).unwrap_or_default().into(),
                image: draw::ready(&mut cx.images, still).0,
                minutes: episode.runtime.unwrap_or(0),
                progress: if watched { 0.0 } else { self.progress.get(&episode.id).map_or(0.0, |p| p / 100.0) },
                watched,
                available: episode.has_file,
                focused: on(Zone::Episodes) && i == self.episodes.row(),
                index: i as i32,
                shown: true,
            }
        });
        sync(&self.episode_rows, rows.collect());
        data.set_episodes(self.episode_rows.clone().into());
        data.set_first(self.first as i32);
        data.set_liked(self.state.liked == Some(true));
        data.set_playable(self.state.buttons.at(TitleButton::Play) >= 0);
        data.set_like_button(self.state.buttons.at(TitleButton::Like));
        data.set_menu_button(self.state.buttons.at(TitleButton::Menu));
        if let Some((season, episode)) = self.next_episode() {
            let season = &self.state.media.seasons[season];
            let episode = &season.episodes[episode];
            data.set_next_season(if self.several() { season.season_number } else { 0 });
            data.set_next_episode(episode.episode_number);
            let title = episode.title.as_deref().filter(|_| !self.hidden(user.as_ref(), episode.id).title);
            data.set_next_title(title.unwrap_or_default().into());
        }
        data.set_resumes(self.resumes());
        if let Some(resume) = &self.state.resume {
            let length = resume.duration_seconds;
            data.set_resume_progress(if length > 0.0 { (resume.position_seconds / length) as f32 } else { 0.0 });
            data.set_resume_minutes(draw::minutes(length - resume.position_seconds));
        }
        self.draw_picks(&data, cx, user.as_ref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media() -> Media {
        let seasons = serde_json::json!([
            {"id": 11, "seasonNumber": 1, "episodes": [{"id": 1, "episodeNumber": 1, "hasFile": true}]},
            {"id": 12, "seasonNumber": 2, "episodes": [{"id": 2, "episodeNumber": 1, "hasFile": true}, {"id": 3, "episodeNumber": 2, "hasFile": true}]},
        ]);
        serde_json::from_value(serde_json::json!({"id": 7, "title": "Show", "type": "series", "seasons": seasons})).unwrap()
    }

    fn read(watched: Vec<i64>) -> SeriesPage {
        let mut page = SeriesPage::new(Media::default());
        page.set_media(media(), &mut Cx::test());
        page.apply(|page| page.watched = Some(watched));
        page
    }

    #[test]
    fn the_queue_takes_the_show_a_season_or_an_episode_with_a_file() {
        let mut page = read(Vec::new());
        page.seat(1, 0);
        page.state.media.seasons[1].episodes[1].has_file = false;
        let picks = page.picks(List::Queue);
        assert_eq!(picks, [Pick::Show, Pick::OnSeason, Pick::OneEpisode(0)]);
        let added: Vec<Add> = picks.into_iter().filter_map(|pick| page.addable(pick)).collect();
        assert_eq!(added, [Add::Media(7), Add::Season(12), Add::Episode(2)]);
    }

    #[test]
    fn an_episode_is_hidden_until_it_is_known_to_be_seen() {
        let asks = serde_json::from_value::<User>(serde_json::json!({"id": 1, "username": "a", "hideSpoilers": true})).unwrap();
        let mut page = SeriesPage::new(Media::default());
        page.set_media(media(), &mut Cx::test());
        assert!(page.hidden(Some(&asks), 1).title, "not known yet");
        let page = read(vec![1]);
        assert_eq!(page.hidden(Some(&asks), 1), Hidden::default());
        assert!(page.hidden(Some(&asks), 2).still);
        assert_eq!(page.hidden(Some(&User::default()), 2), Hidden::default());
    }

    #[test]
    fn the_focus_goes_to_the_next_episode_until_it_is_held() {
        let mut page = read(vec![1]);
        assert_eq!((page.season, page.episodes.row()), (1, 0));
        page.apply(|page| page.watched = Some(vec![1, 2]));
        assert_eq!((page.season, page.episodes.row()), (1, 1));
        page.held = true;
        page.apply(|page| page.toggled(1));
        assert_eq!((page.season, page.episodes.row()), (1, 1), "stays on the episode");
    }

    #[test]
    fn a_season_with_no_episode_reports_the_show() {
        let empty = serde_json::json!({"id": 7, "title": "Show", "type": "series", "seasons": [{"seasonNumber": 1, "episodes": []}]});
        let (mut page, cx) = (SeriesPage::new(Media::default()), &mut Cx::test());
        page.set_media(serde_json::from_value(empty).unwrap(), cx);
        page.report(cx);
        assert!(matches!(page.state.asked, Some(Asked::Report(Report { media: 7, item: None, .. }))));
    }

    #[test]
    fn a_season_marked_at_once_leaves_the_others_and_the_list_open() {
        let mut page = read(vec![1]);
        page.progress.insert(2, 40.0);
        page.open(List::Marks);
        let marks = [Pick::Show, Pick::OnSeason, Pick::OneEpisode(0), Pick::OneEpisode(1)];
        assert_eq!(page.picks.list(), marks);
        assert_eq!(page.picks.current(), Some(&Pick::OneEpisode(0)), "the episode the page was on");
        page.held = true;
        page.apply(|page| page.marked(vec![2, 3], true));
        assert!(page.all_watched(page.state.media.seasons.iter()) && page.progress.is_empty());
        page.apply(|page| page.marked(vec![2, 3], false));
        assert_eq!((page.watched.as_deref(), page.list), (Some(&[1][..]), Some(List::Marks)));
    }

    #[test]
    fn the_keys_go_from_the_buttons_to_the_episodes_and_the_season() {
        let (mut page, mut cx) = (read(vec![]), Cx::test());
        let mut press = |page: &mut SeriesPage, keys: &[Key]| keys.iter().for_each(|&key| page.key(key, &mut cx));
        press(&mut page, &[Key::Right, Key::Right, Key::Right]);
        assert_eq!(page.zone, Zone::Episodes, "past the last button");
        press(&mut page, &[Key::Up, Key::Ok, Key::Down, Key::Ok]);
        assert_eq!((page.season, page.zone, page.list), (1, Zone::Episodes, None));
        press(&mut page, &[Key::Left, Key::Ok, Key::Ok]);
        assert_eq!(page.list, Some(List::Marks), "the menu, then its first row");
        press(&mut page, &[Key::Back, Key::Back]);
        assert_eq!((page.list, page.zone, page.col), (None, Zone::Buttons, 2));
    }

    #[test]
    fn play_before_the_place_is_known_waits_for_it() {
        let mut page = SeriesPage::new(Media::default());
        page.set_media(media(), &mut Cx::test());
        let mut sought = Sought::default();
        assert_eq!(page.ask_play(&sought), None);
        page.apply(|page| page.watched = Some(vec![1]));
        assert_eq!(page.due_play(&sought), None, "the resume place is still out");
        page.resumed(Some(serde_json::from_value(serde_json::json!({"episodeId": 3, "positionSeconds": 60.0})).unwrap()));
        assert_eq!(page.due_play(&sought), Some((1, 1)));
        assert_eq!(page.due_play(&sought), None, "once");

        page.resume_read = false;
        assert_eq!(page.ask_play(&sought), None);
        sought.forget();
        page.resume_read = true;
        assert_eq!(page.due_play(&sought), None, "standby came first");
    }

    #[test]
    fn like_with_no_answer_yet_is_not_sent_blind_on_either_page() {
        let mut cx = Cx::test();
        let mut series = SeriesPage::new(Media::default());
        title_state::like(&mut series, &mut cx);
        let mut film = super::super::film::FilmPage::new(Media::default());
        title_state::like(&mut film, &mut cx);
        assert!(matches!(cx.cmds[..], [Cmd::ActionFailed, Cmd::ActionFailed]));
    }

    #[test]
    fn play_pressed_before_the_title_waits_for_it() {
        let mut page = SeriesPage::new(Media::default());
        let sought = Sought::default();
        assert_eq!(page.ask_play(&sought), None);
        page.apply(|page| page.watched = Some(vec![1]));
        page.resumed(None);
        assert_eq!(page.due_play(&sought), None, "no episode yet");
        assert!(page.asked.is_some(), "kept");
    }

    #[test]
    fn nothing_is_marked_before_the_watched_ones_are_known() {
        let mut page = SeriesPage::new(Media::default());
        page.set_media(media(), &mut Cx::test());
        assert!(!page.markable());
    }

    #[test]
    fn a_series_without_episodes_has_no_play() {
        let mut page = SeriesPage::new(Media::default());
        page.set_media(serde_json::from_value(serde_json::json!({"id": 7, "title": "Show", "type": "series"})).unwrap(), &mut Cx::test());
        assert_eq!((page.state.buttons.at(TitleButton::Play), page.state.buttons.at(TitleButton::Like)), (-1, 0));
        assert_eq!((page.zone, page.col), (Zone::Buttons, 0));
    }

    #[test]
    fn the_focus_waits_on_play_for_the_episodes() {
        let mut page = SeriesPage::new(Media::default());
        page.resumed(None);
        page.set_media(media(), &mut Cx::test());
        assert_eq!(page.state.buttons.get(page.col), Some(TitleButton::Play));
    }

    #[test]
    fn a_show_in_continue_watching_can_leave_it() {
        let mut page = read(vec![]);
        let leaves = |page: &SeriesPage| page.picks(List::Menu).contains(&Pick::Do(TitleButton::Unresume));
        assert!(!leaves(&page));
        page.state.started = true;
        assert!(leaves(&page));
    }
}
