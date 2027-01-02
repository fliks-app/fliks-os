//! One file per page. A new one is a module here, a `Screen` value and its line in `app.slint`.

mod about;
mod actions;
mod add;
mod address;
mod addressing;
mod artist;
mod bluetooth;
mod buttons;
mod cast;
mod choice;
mod code;
mod disc;
mod elsewhere;
mod entry;
mod film;
mod grid;
mod home;
mod host;
mod join;
mod karaoke;
mod learn;
mod list;
mod live;
mod network;
pub mod party;
mod phone;
pub mod player;
mod playing;
mod program;
mod proof;
mod queue_panel;
mod recordings;
mod remote_search;
mod report;
mod search;
mod secret;
mod series;
mod settings;
mod shares;
mod spoken;
mod steps;
mod text;
mod title_state;
mod tv_apps;
mod ways;
mod welcome;
mod who;

use std::any::Any;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use fliks_core::api::{Account, Approval, Client, Error, Result};
use fliks_core::focus::Key;
use fliks_core::keyboard::{Event, Keyboard};
use fliks_core::livetv;
use fliks_core::models::{Kind, Library, Media};
use fliks_core::music::queue::{Queue, Song};
use fliks_core::remote::Asked;
use fliks_screen::mpv::redact;
use fliks_system::audio;
use fliks_system::cec::{Cec, Tuner};
use fliks_system::input;
use fliks_system::remotes::{DeviceId, UserMaps};
use fliks_system::tvs::{GUIDE, Offer, TvApp};
use slint::{ComponentHandle, Timer, TimerMode, Weak};

pub use about::AboutPage;
pub use add::AddPage;
pub use address::AddressPage;
pub use choice::{ChoicePage, choice};
pub use code::CodePage;
pub use entry::EntryPage;
pub use grid::GridPage;
pub use home::HomePage;
pub use host::HostPage;
pub use karaoke::KaraokePage;
pub use live::LivePage;
pub use phone::PhonePage;
pub use playing::PlayingPage;
pub use proof::{ProofPage, proof_for, watch_server};
pub use queue_panel::{Picked, QueuePanel};
pub use remote_search::known as known_remote;
pub use search::SearchPage;
pub use settings::SettingsPage;
pub use shares::SharesPage;
pub use steps::{LanguagePage, NetworkStep};
pub use text::TextPage;
pub use tv_apps::TvAppsPage;
pub use ways::WaysPage;
pub use welcome::WelcomePage;
pub use who::WhoPage;

use crate::app::{self, App, music};
use crate::first_start::Step;
use crate::images::{Images, Spec};
use crate::prefs::Prefs;
use crate::system::System;
use crate::{AppWindow, Failure, Message, Motion, RemoteKey, Screen, Theme, Title, TitleText};

/// Where the top bar leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Home,
    /// A library, by its id.
    Library(i64),
    /// Live TV, when the account has some.
    LiveTv,
    /// The music that plays, while there is some.
    Playing,
    /// The queue's button, while something is queued: it opens its panel.
    Queue,
    /// The watch parties, where the server has them.
    Parties,
    Search,
    Settings,
    Account,
}

/// Between the two presses of a toggle that forgets a place: closer is one trembling press.
const DOUBLE: Duration = Duration::from_millis(700);

/// `was` is the first press, when the last key was one. True once confirmed, else `armed` waits.
pub fn confirmed(armed: &mut Option<Instant>, was: Option<Instant>) -> bool {
    let yes = was.is_some_and(|at| at.elapsed() >= DOUBLE);
    if !yes {
        *armed = was.or_else(|| Some(Instant::now()));
    }
    yes
}

/// The left and right margins of the pages.
pub const MARGIN: f32 = 96.0;

/// A text field on screen, focused or not: what a phone may type in.
pub struct Field<'a> {
    /// `search`, `address`, `name`, `password` or `text`.
    pub kind: &'static str,
    /// Its text never leaves the box.
    pub secret: bool,
    pub keyboard: &'a mut Keyboard,
}

/// What a page asks of the app.
pub enum Cmd {
    Open(Box<dyn Page>),
    Back,
    OpenBar,
    /// The session has expired.
    SignIn,
    /// A new account was approved.
    Approved(Approval),
    /// Signs in under the phone page, which stays.
    PhoneApproved(Approval),
    Home,
    ChangeServer,
    Play(player::Target),
    /// A live channel, zapped among those of `filter`.
    Live {
        channel: i64,
        filter: livetv::Filter,
    },
    /// Asks before a recording is lost: the page on top is told with `chosen`.
    AskRecording {
        name: String,
        series: bool,
    },
    /// `Play` of the item at this place of a playlist.
    PlayList(Rc<player::Queue>, usize),
    /// Starts music and shows it; `None` when there is nothing to play.
    Listen(Option<Queue>),
    /// `Listen`, for a press on a song rather than on Play or Shuffle.
    Song(Option<Queue>),
    Music(music::Do),
    /// An episode or a book, from this second, else from where it stopped.
    Read(Song, Option<f64>),
    Karaoke(app::karaoke::Change),
    Party(crate::app::party::Ask),
    /// `Play`, from the start rather than where it was left.
    Restart(player::Target),
    Unavailable,
    ActionFailed,
    Toast(Message),
    /// Part of the page could not be read: it is due again.
    Partial,
    /// The first start's next step.
    Next(Step),
    /// The first start again, for what is still missing.
    Setup,
    /// A server was chosen: pair with it.
    Pair,
    /// Setup from a phone.
    PhoneSetup,
    /// What the entry page on top typed, for the page below.
    Entered(String),
    /// What the choice page on top picked, for the page below.
    Chosen(usize),
    /// Asks before an account leaves this device: `None` is the one in use.
    AskSignOut(Option<Account>),
    /// Someone was chosen.
    Watch(Account),
    /// The output of the sound, or how it is mixed, changed.
    Sound,
    AskReset,
    /// Asks before the box's own server and its library go: the page on top is told with `chosen`.
    AskDeleteServer,
    /// The administrator's password was right, or could not be checked: the page on top is told with `proven`.
    Proven,
    /// The password step of a reset was passed.
    Reset,
    /// The server in use is no more.
    ServerDeleted,
    Standby,
    /// The screen saver, at once.
    Saver,
    /// Opens this app on the TV.
    TvApp(Offer, String),
    AskRestart,
    /// Asks before the TV's channels are read, which puts an app on it, then opens their page.
    AskImportChannels,
    /// Asks before the home page is reset: the page on top is told with `chosen`.
    AskResetHome,
    /// Asks before a proposed title leaves its row: the page on top is told with `chosen`.
    AskDismiss {
        name: String,
    },
    /// Asks before the queue is emptied: the page on top is told with `chosen`.
    /// Opens the queue's panel, on the row of this title.
    ShowQueue(Option<player::Target>),
    /// The queue was changed here: it is read again.
    ReadQueue,
    /// Asks before a title is requested: the page on top is told with `chosen`.
    AskRequest {
        name: String,
        series: bool,
    },
    /// Asks before a title leaves "Continue watching": the page on top is told with `chosen`.
    AskUnresume {
        name: String,
        series: bool,
    },
}

/// The music being looked up; whatever else is asked to play makes its answer late.
#[derive(Default)]
pub struct Sought {
    number: u64,
    page: Option<u64>,
    /// The command of another app that asked for it.
    command: Option<Asked>,
    void: Vec<Asked>,
}

impl Sought {
    pub fn begin(&mut self, page: u64) -> u64 {
        self.forget();
        self.page = Some(page);
        self.number
    }

    pub fn begin_for(&mut self, command: Asked) -> u64 {
        self.forget();
        self.command = Some(command);
        self.number
    }

    pub fn forget(&mut self) {
        self.number += 1;
        self.page = None;
        let command = self.command.take();
        self.give_up(command);
    }

    /// Nothing will come of this command.
    pub fn give_up(&mut self, command: Option<Asked>) {
        self.void.extend(command);
    }

    /// The commands given up since the last call.
    pub fn void(&mut self) -> Vec<Asked> {
        std::mem::take(&mut self.void)
    }

    pub fn any(&self) -> bool {
        self.page.is_some() || self.command.is_some()
    }

    pub fn awaits(&self, number: u64) -> bool {
        self.number == number
    }

    /// What `awaits` takes, to hear later whether anything was forgotten since.
    pub fn mark(&self) -> u64 {
        self.number
    }

    /// False when the answer comes too late.
    pub fn end(&mut self, number: u64) -> bool {
        let awaited = self.awaits(number);
        if awaited {
            self.command = None;
            self.forget();
        }
        awaited
    }

    pub fn by(&self, page: u64) -> bool {
        self.page == Some(page)
    }
}

/// The heart shows what was asked: two presses before an answer send the same request.
fn liked<P>(on: bool, heart: fn(&mut P) -> &mut bool) -> impl FnOnce(&mut P, &mut Cx, Result<()>) {
    move |page, cx, answer| match answer {
        Ok(()) => *heart(page) = on,
        Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
        Err(_) => cx.cmds.push(Cmd::ActionFailed),
    }
}

/// Each page's last `fetch`: an older one that fails late says nothing.
#[derive(Default)]
pub struct Fetches(HashMap<u64, u64>);

impl Fetches {
    fn begin(&mut self, page: u64) -> u64 {
        let last = self.0.entry(page).or_default();
        *last += 1;
        *last
    }

    fn fails(&self, page: u64, fetch: u64) -> bool {
        self.0.get(&page) == Some(&fetch)
    }
}

/// What a page works with.
pub struct Cx {
    /// The page being served.
    pub id: u64,
    pub client: Arc<Client>,
    pub images: Images,
    pub window: Weak<AppWindow>,
    /// Whether the page, not the top bar or a dialog, has focus.
    pub focused: bool,
    pub bar_open: bool,
    /// What was typed on a page left with Back, and which text it was.
    pub draft: Option<(String, String)>,
    /// The arrow is held: what is shown about each card waits for its release.
    pub running: bool,
    /// The libraries the top bar shows, as the home page last read them.
    pub libraries: Vec<Library>,
    /// `None` until the server says the account has live TV.
    pub live: Option<livetv::Status>,
    /// Where the copies of the home page are kept.
    pub home_copy: std::path::PathBuf,
    pub cmds: Vec<Cmd>,
    pub fetches: Fetches,
    /// A phone's sign-in is on its way.
    pub signing_in: bool,
    /// A film or music plays.
    pub plays: bool,
    /// The music that plays; a page changes it with `Cmd::Music`.
    pub music: Option<music::Playing>,
    pub sought: Sought,
    pub sys: Arc<dyn System>,
    /// The account's queue as last read, and the sign-in it was read under.
    pub queue: Option<(u64, Rc<player::Ahead>)>,
    pub saving: home::Saving,
    /// What the TV is told over HDMI.
    pub cec: Cec,
    /// The box's display; `None` in a window.
    pub screen: Option<fliks_screen::Screen>,
    pub prefs: Prefs,
    /// This device's name, for the thread that registers it.
    pub name: Arc<RwLock<String>>,
    pub maps: Arc<RwLock<UserMaps>>,
    /// The page on screen.
    pub top: u64,
    /// The last button a remote sent, and the remotes that sent one.
    pub last: RemoteKey,
    pub heard: Vec<DeviceId>,
    /// Where the sound goes, for films, music and the volume alike.
    pub sound: audio::Sound,
    /// Started by the first phone page.
    pub phone: Option<phone::Worker>,
    /// The watch party this box is in; a page changes it with `Cmd::Party`.
    pub party: crate::app::party::State,
}

impl Cx {
    /// One read for an account that left says nothing.
    pub fn queue(&self) -> Option<&Rc<player::Ahead>> {
        let (turn, queue) = self.queue.as_ref()?;
        (*turn == self.client.turn()).then_some(queue)
    }

    /// The queue and the row of `target`, when it is queued.
    pub fn queued(&self, target: player::Target) -> Option<(i64, i64)> {
        let queue = self.queue()?;
        Some((queue.list, queue.row_of(target)?))
    }

    /// Where a page scrolls its row in focus to: lower while the open top bar needs the top.
    pub fn high(&self) -> f32 {
        if self.bar_open { 178.0 } else { 56.0 }
    }

    /// How this TV shows its own channels, once tried and kept.
    pub fn channels(&self) -> Option<Tuner> {
        let tv = self.screen.as_ref().and_then(fliks_screen::Screen::tv);
        self.prefs.settings.channels.filter(|c| c.of(tv)).map(|c| c.way)
    }

    /// What of the TV the home page shows.
    pub fn tv_tiles(&self, offer: Offer) -> Vec<TvApp> {
        let settings = &self.prefs.settings;
        if offer == Offer::Channels && settings.fire_tv.tv.is_none() && self.channels().is_some() {
            return vec![TvApp { id: GUIDE.into(), title: "TV".into(), ..TvApp::default() }];
        }
        settings.shown(offer).clone()
    }

    pub fn song(&self) -> Option<&Song> {
        self.music.as_ref().map(|m| m.music.song())
    }

    /// Starts the music `work` finds, unless something else was asked to play by then.
    pub fn listen<P: Page>(&mut self, shuffle: bool, work: impl FnOnce(&Client) -> Result<Vec<Song>> + Send + 'static) {
        let number = self.sought.begin(self.id);
        self.spawn(work, move |_: &mut P, cx, songs| match songs {
            _ if !cx.sought.end(number) => {}
            Ok(songs) => cx.cmds.push(Cmd::Listen(if shuffle { Queue::mixed(songs) } else { Queue::new(songs, 0) })),
            Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
            Err(_) => cx.cmds.push(Cmd::ActionFailed),
        });
    }

    /// A title in the box's language, for what Rust writes itself.
    pub fn title_text(&self, title: Title) -> String {
        let text = |w: AppWindow| w.global::<TitleText>().invoke_of(title, "".into()).to_string();
        self.window.upgrade().map(text).unwrap_or_default()
    }

    /// The size the pages have: 1920x1080, or longer on one side.
    pub fn size(&self) -> (f32, f32) {
        self.window.upgrade().map_or((1920.0, 1080.0), |w| {
            let size = w.window().size().to_logical(w.window().scale_factor());
            (size.width.max(1920.0), size.height.max(1080.0))
        })
    }
}

pub fn remote_key(key: Key) -> RemoteKey {
    match key {
        Key::Up => RemoteKey::Up,
        Key::Down => RemoteKey::Down,
        Key::Left => RemoteKey::Left,
        Key::Right => RemoteKey::Right,
        Key::Ok => RemoteKey::Ok,
        Key::Back => RemoteKey::Back,
        Key::Home => RemoteKey::Home,
        Key::Menu => RemoteKey::Menu,
        Key::PlayPause | Key::Play | Key::Pause => RemoteKey::Play,
        Key::Rewind => RemoteKey::Rewind,
        Key::Forward => RemoteKey::Forward,
        Key::VolumeUp => RemoteKey::VolumeUp,
        Key::VolumeDown => RemoteKey::VolumeDown,
        Key::Mute => RemoteKey::Mute,
        Key::Power => RemoteKey::Power,
        Key::Stop | Key::Channels => RemoteKey::None,
    }
}

pub trait Page: Any {
    fn screen(&self) -> Screen;

    /// False while the page only shows that it is loading.
    fn ready(&self) -> bool {
        true
    }

    /// What is on screen came from the card: the server has not answered yet.
    fn on_card_copy(&self) -> bool {
        false
    }

    /// Set on the root pages: the top bar goes with them.
    fn section(&self) -> Option<Section> {
        None
    }

    /// Asks for the page's data; again after a failure.
    fn load(&mut self, _cx: &mut Cx) {}

    fn key(&mut self, key: Key, cx: &mut Cx);

    /// The file playing `target` would read, when the page holds it already.
    fn likely_file(&self, _target: player::Target) -> Option<i64> {
        None
    }

    /// Whether the play button starts something here: it does so before it resumes a paused music.
    fn plays(&self) -> bool {
        false
    }

    /// Whether nothing is scrolled under the top bar.
    fn at_top(&self) -> bool {
        true
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx);

    /// The picture behind the page.
    fn picture(&self, _size: (f32, f32)) -> Option<Spec> {
        None
    }

    /// Back on top; `changed` when a page above altered something.
    fn returned(&mut self, _changed: bool, _cx: &mut Cx) {}

    /// The text entry that has focus, if any.
    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        None
    }

    fn text_event(&mut self, _event: Event, _cx: &mut Cx) {}

    /// The text field shown, if a phone may type in it.
    fn field(&mut self) -> Option<Field<'_>> {
        None
    }

    /// What an entry page opened from here typed.
    fn entered(&mut self, _text: String, _cx: &mut Cx) {}

    /// The option a `ChoicePage` opened from here picked.
    fn chosen(&mut self, _index: usize, _cx: &mut Cx) {}

    /// What a `ProofPage` opened from here allows.
    fn proven(&mut self, _cx: &mut Cx) {}

    /// The Menu button on a page with the top bar; false leaves it to the bar.
    fn menu(&mut self, _cx: &mut Cx) -> bool {
        false
    }

    /// A remote's button, before it navigates; true when the page took it.
    fn input(&mut self, _event: &input::Event, _cx: &mut Cx) -> bool {
        false
    }

    /// For the dev script.
    #[cfg_attr(not(feature = "dev"), allow(dead_code))]
    fn code(&self) -> Option<&str> {
        None
    }
}

impl Cx {
    /// Runs `work` on a thread, then hands its answer to the page that asked, if it still exists.
    pub fn run<P: Page, T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut P, &mut Cx, T) + Send + 'static,
    ) {
        let id = self.id;
        std::thread::spawn(move || {
            let answer = work();
            let _ = slint::invoke_from_event_loop(move || app::with(|app| app.answer(id, done, answer)));
        });
    }

    /// Hands each value of `from` to the page, as it comes.
    pub fn forward<P: Page, T: Send + 'static>(&self, from: Receiver<T>, each: impl Fn(&mut P, &mut Cx, T) + Clone + Send + 'static) {
        let id = self.id;
        std::thread::spawn(move || {
            for value in from {
                let each = each.clone();
                let _ = slint::invoke_from_event_loop(move || app::with(|app| app.answer(id, each, value)));
            }
        });
    }

    /// `run` for a request to the server.
    pub fn spawn<P: Page, T: Send + 'static>(
        &self,
        work: impl FnOnce(&Client) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut P, &mut Cx, Result<T>) + Send + 'static,
    ) {
        let client = self.client.clone();
        self.run(move || work(&client), done);
    }

    pub fn apply_look(&self) {
        let calm = self.sys.abilities().calm || self.prefs.settings.reduce_motion;
        let still = self.sys.abilities().calm;
        self.window.upgrade().iter().for_each(|w| {
            w.global::<Motion>().set_calm(calm);
            w.global::<Motion>().set_still(still);
            w.global::<Theme>().set_contrast(self.prefs.settings.contrast);
        });
        self.screen.iter().for_each(|s| s.set_calm(calm));
    }

    pub fn save_prefs(&mut self) {
        if let Ok(mut name) = self.name.write() {
            *name = self.prefs.name().into();
        }
        if self.prefs.save().is_err() {
            self.cmds.push(Cmd::ActionFailed);
        }
    }

    /// A page's data: shown as a failure when it cannot be had.
    pub fn fetch<P: Page, T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&Client) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut P, &mut Cx, T) + Send + 'static,
    ) {
        let (id, client) = (self.id, self.client.clone());
        let fetch = self.fetches.begin(id);
        std::thread::spawn(move || {
            let answer = work(&client);
            let _ = slint::invoke_from_event_loop(move || app::with(|app| app.data(id, fetch, done, answer)));
        });
    }

    /// What a page does without: one part of it, or what it shows read again. A failure changes nothing
    /// on screen.
    pub fn extra<P: Page, T: Send + 'static>(
        &self,
        work: impl FnOnce(&Client) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut P, &mut Cx, T) + Send + 'static,
    ) {
        self.spawn(work, move |page: &mut P, cx, answer| match answer {
            Ok(data) => done(page, cx, data),
            Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
            Err(e) => {
                eprintln!("page part not read: {}", redact(&format!("{e:?}")));
                if e.passes() {
                    cx.cmds.push(Cmd::Partial);
                }
            }
        });
    }

    /// Something the user asked to change.
    pub fn act<P: Page>(&self, method: &'static str, path: String, body: serde_json::Value, done: fn(&mut P, &mut Cx)) {
        self.change(method, path, body, move |page: &mut P, cx, answer| match answer {
            Ok(()) => done(page, cx),
            Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
            Err(_) => cx.cmds.push(Cmd::ActionFailed),
        });
    }

    /// Likes a title, or no longer.
    pub fn like<P: Page>(&self, id: i64, on: bool, heart: fn(&mut P) -> &mut bool) {
        let method = if on { "POST" } else { "DELETE" };
        self.change(method, "/api/likes".into(), serde_json::json!({"mediaId": id}), liked(on, heart));
    }

    /// `spawn` for a change on the server: the other pages learn of it even if this one is closed.
    pub fn change<P: Page>(
        &self,
        method: &'static str,
        path: String,
        body: serde_json::Value,
        done: impl FnOnce(&mut P, &mut Cx, Result<()>) + Send + 'static,
    ) {
        self.changing(move |c| c.call(method, &path, &body), done);
    }

    /// `change` for more than one request.
    pub fn changing<P: Page, T: Send + 'static>(
        &self,
        work: impl FnOnce(&Client) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut P, &mut Cx, Result<T>) + Send + 'static,
    ) {
        let (id, client) = (self.id, self.client.clone());
        std::thread::spawn(move || {
            let answer = work(&client);
            let _ = slint::invoke_from_event_loop(move || {
                app::with(|app| {
                    if answer.is_ok() {
                        app.changed(id);
                    }
                    app.answer(id, done, answer);
                });
            });
        });
    }

    /// Calls back into the page after a delay, or each time it elapses.
    pub fn after<P: Page>(&self, timer: &Timer, mode: TimerMode, delay: Duration, run: fn(&mut P, &mut Cx)) {
        let id = self.id;
        timer.start(mode, delay, move || app::with(|app| app.on_page(id, run)));
    }
}

/// The page of a title.
pub fn title(media: Media) -> Box<dyn Page> {
    match media.kind {
        Kind::Series => Box::new(series::SeriesPage::new(media)),
        Kind::Album => Box::new(disc::DiscPage::album(media)),
        Kind::Book | Kind::Podcast => Box::new(spoken::SpokenPage::new(media)),
        _ => Box::new(film::FilmPage::new(media)),
    }
}

/// Nothing but a wait, while signing out.
pub struct Blank;

impl Page for Blank {
    fn ready(&self) -> bool {
        false
    }

    fn screen(&self) -> Screen {
        Screen::Loading
    }

    fn key(&mut self, _key: Key, _cx: &mut Cx) {}

    fn render(&mut self, _window: &AppWindow, _cx: &mut Cx) {}
}

/// The app's side of `spawn`, `fetch` and `after`.
impl App {
    pub fn on_page<P: Page>(&mut self, id: u64, run: impl FnOnce(&mut P, &mut Cx)) {
        let Some(entry) = self.nav.get_mut(id) else { return };
        let page: &mut dyn Any = entry.page.as_mut();
        if let Some(page) = page.downcast_mut::<P>() {
            self.cx.id = id;
            run(page, &mut self.cx);
        }
    }

    pub fn answer<P: Page, T>(&mut self, id: u64, done: impl FnOnce(&mut P, &mut Cx, T), answer: T) {
        self.on_page(id, |page, cx| done(page, cx, answer));
    }

    pub fn data<P: Page, T>(&mut self, id: u64, fetch: u64, done: impl FnOnce(&mut P, &mut Cx, T), answer: Result<T>) {
        match answer {
            Ok(data) => {
                if let Some(entry) = self.nav.get_mut(id) {
                    entry.tries = 0;
                    // Loaded again by itself.
                    if entry.failure == Failure::Unreachable {
                        entry.set_failure(Failure::None);
                    }
                }
                self.on_page(id, |page, cx| done(page, cx, data));
            }
            Err(e) => {
                let (shows, waited) = (self.shows_failures(), self.waited());
                let Some(entry) = self.nav.get_mut(id) else { return };
                if matches!(e, Error::SignedOut) {
                    return self.cx.cmds.push(Cmd::SignIn);
                }
                if !self.cx.fetches.fails(id, fetch) {
                    return;
                }
                if entry.failure == Failure::None {
                    eprintln!("page load failed: {}", redact(&format!("{e:?}")));
                }
                if !e.passes() {
                    // Only a page above another: a root has nowhere to go back to.
                    let gone = matches!(e, Error::Status(404)) && self.nav.is_above_root(id);
                    if let Some(entry) = self.nav.get_mut(id) {
                        entry.set_failure(if gone { Failure::Gone } else { Failure::Other });
                    }
                    return;
                }
                // A server that answers is not asked again as fast, and one that says "too often" even less.
                let delay = match e {
                    Error::Offline(_) => app::RETRY,
                    Error::Status(429) => app::RETRY * 30,
                    _ => app::RETRY * 5,
                };
                // A copy from the card stays on screen, and the server is awaited as behind the logo.
                let copy = entry.page.on_card_copy();
                let shown = if copy { waited } else { shows };
                let delay = next_try(delay, &mut entry.tries, shown);
                // The network comes a few seconds after the app: the boot logo waits for it.
                if shown {
                    let first = if copy {
                        entry.tries == 1
                    } else {
                        let first = entry.failure == Failure::None;
                        entry.set_failure(Failure::Unreachable);
                        first
                    };
                    self.check_network(id, first);
                }
                self.retry_later(id, delay);
            }
        }
    }
}

/// A silence the boot logo waits through does not slow the next tries.
fn next_try(base: Duration, tries: &mut u32, shown: bool) -> Duration {
    let delay = slowed(base, *tries);
    *tries += u32::from(shown);
    delay
}

/// Twice as long after each silence, up to a minute or the wait already asked for.
fn slowed(delay: Duration, tries: u32) -> Duration {
    (delay * (1 << tries.min(5))).min(delay.max(Duration::from_secs(60)))
}

#[cfg(test)]
impl Cx {
    /// A page's surroundings with no window, no server and the fake box.
    pub fn test() -> Self {
        let fake = crate::system::Fake::new("", Default::default());
        let dir = fake.folder().join("app");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let client = Arc::new(Client::open(dir.join("session.json")).expect("session"));
        let sys: Arc<dyn System> = Arc::new(fake);
        Self {
            id: 1,
            images: Images::new(client.clone(), &sys.abilities(), || {}),
            client,
            window: Weak::default(),
            focused: true,
            bar_open: false,
            draft: None,
            running: false,
            libraries: Vec::new(),
            live: None,
            home_copy: dir.join("home"),
            cmds: Vec::new(),
            fetches: Default::default(),
            signing_in: false,
            plays: false,
            music: None,
            sought: Sought::default(),
            queue: None,
            saving: Default::default(),
            cec: fliks_system::cec::start(sys.cec()).0,
            sys,
            screen: None,
            prefs: Prefs::open(dir, "Test"),
            name: Default::default(),
            maps: Default::default(),
            top: 1,
            last: RemoteKey::None,
            heard: Vec::new(),
            sound: Default::default(),
            phone: None,
            party: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_fetch_that_fails_late_does_not_cover_a_newer_one() {
        let mut fetches = Fetches::default();
        let (old, new, other) = (fetches.begin(1), fetches.begin(1), fetches.begin(2));
        assert!(!fetches.fails(1, old));
        assert!(fetches.fails(1, new) && fetches.fails(2, other));
    }

    #[test]
    fn two_answers_to_the_same_like_leave_the_heart_on() {
        let (mut cx, mut heart) = (Cx::test(), false);
        for _ in 0..2 {
            liked(true, |heart: &mut bool| heart)(&mut heart, &mut cx, Ok(()));
        }
        assert!(heart);
    }

    #[test]
    fn a_silent_server_is_asked_less_and_less() {
        let (short, long) = (Duration::from_secs(2), Duration::from_secs(300));
        assert_eq!(slowed(short, 0), short);
        assert_eq!(slowed(short, 3), short * 8);
        assert_eq!(slowed(short, 40), Duration::from_secs(60));
        assert_eq!(slowed(long, 3), long);
        let mut tries = 0;
        assert_eq!([next_try(short, &mut tries, false), next_try(short, &mut tries, false)], [short; 2], "under the logo");
        assert_eq!([next_try(short, &mut tries, true), next_try(short, &mut tries, true)], [short, short * 2]);
    }

    #[test]
    fn only_the_last_look_up_starts_and_not_after_another_play() {
        let mut sought = Sought::default();
        let (first, second) = (sought.begin(4), sought.begin(5));
        assert!(!sought.end(first) && sought.by(5));
        assert!(sought.end(second) && !sought.by(5));
        let late = sought.begin(4);
        sought.forget();
        assert!(!sought.end(late) && !sought.by(4));
    }

    #[test]
    fn a_command_given_up_is_told_once_and_a_served_one_never() {
        let asked = |id: &str| Asked { id: id.into(), turn: 0 };
        let mut sought = Sought::default();
        let first = sought.begin_for(asked("c1"));
        let second = sought.begin_for(asked("c2"));
        assert!(!sought.awaits(first) && sought.any());
        assert_eq!((sought.void(), sought.void()), (vec![asked("c1")], vec![]));
        assert!(sought.end(second) && !sought.any() && sought.void().is_empty());
        let dropped = sought.begin_for(asked("c0"));
        sought.forget();
        assert!(!sought.end(dropped), "forgotten at standby, its answer is thrown away");
        assert_eq!(sought.void(), [asked("c0")]);
        sought.begin_for(asked("c3"));
        sought.begin(4);
        assert_eq!(sought.void(), [asked("c3")], "a page asked for something else");
    }

    #[test]
    fn a_double_press_does_not_confirm() {
        let mut armed = None;
        assert!(!confirmed(&mut armed, None));
        let first = armed.take();
        assert!(!confirmed(&mut armed, first));
        assert_eq!(armed, first, "the wait runs from the first press");
        assert!(confirmed(&mut armed, Instant::now().checked_sub(DOUBLE)));
    }
}
