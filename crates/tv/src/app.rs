//! The event loop side: keys, the frame around the pages (top bar, dialog, toast, backdrop)
//! and when a page takes the screen.

mod bar;
mod battery;
mod card;
mod current;
mod first_run;
pub mod karaoke;
pub mod music;
pub mod party;
mod queue;
mod recover;
mod remote;
mod sound;
pub mod standby;
mod tv_app;
pub mod volume;

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fliks_core::api::{self, Account, Approval, Client};
use fliks_core::focus::Key;
use fliks_core::keyboard::Keyboard;
use fliks_core::memory::Memory;
use fliks_core::models::Library;
use fliks_core::playback::Player;
use fliks_core::remote::{Answer, Load, ScreenState, typable};
use fliks_system::bluetooth as bt;
use fliks_system::clock;
use fliks_system::input::{self, Action};
use fliks_system::network as net;
use fliks_system::storage::Storage;
use fliks_system::tvs::{LAST, Offer};
use slint::{ComponentHandle, SharedString, Timer, TimerMode, VecModel};
use volume::Volume;

use crate::first_start::Step;
use crate::home_copy;
use crate::images::{Images, Spec};
use crate::nav::{LastOk, Nav};
use crate::pages::party::{PartyPage, View};
use crate::pages::{
    Blank, Cmd, CodePage, Cx, GridPage, HomePage, LivePage, NetworkStep, Page, PhonePage, QueuePanel, SearchPage, Section, SettingsPage,
    Sought, TvAppsPage, WhoPage, player, proof_for, remote_key,
};
use crate::prefs::Prefs;
use crate::system::{System, hear};
use crate::typing::Typing;
use crate::video::Video;
use crate::{AppWindow, Ask, Failure, Message, RemoteKey, Screen, StageState, Transition, Ui};

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// Changes the state, then draws it.
pub fn with(change: impl FnOnce(&mut App)) {
    APP.with_borrow_mut(|app| {
        if let Some(app) = app {
            change(app);
            app.update();
        }
    });
}

/// mpv has something to say.
fn woken() {
    APP.with_borrow_mut(|app| {
        if let Some(app) = app
            && app.video.drain()
        {
            app.player_tick();
            app.music_tick();
            app.update();
        }
    });
}

/// Tells the system image this version works; without it an update is rolled back.
fn mark_healthy(screen: Option<fliks_screen::Screen>) {
    // A TV that took no picture yet: an update with a broken display must not be kept.
    if screen.as_ref().is_some_and(|s| s.plugged() && !s.accepted()) {
        Timer::single_shot(Duration::from_secs(1), move || mark_healthy(screen));
        return;
    }
    let dir = std::env::var_os("RUNTIME_DIRECTORY").map_or_else(|| "/run/fliks".into(), std::path::PathBuf::from);
    if let Err(e) = std::fs::write(dir.join("healthy"), "") {
        eprintln!("not marked healthy, {}: {e}", dir.display());
    }
}

/// A copy from the card proves nothing: the server has to answer, or to have had its time.
pub(crate) fn proves(root: Option<&dyn Page>, waited: bool) -> bool {
    waited || !root.is_some_and(Page::on_card_copy)
}

/// Releases what is playing before the process goes away.
pub fn shutdown() {
    if let Some(mut app) = APP.take() {
        app.end_playback();
    }
}

pub fn start(
    window: &AppWindow,
    screen: Option<fliks_screen::Screen>,
    client: Arc<Client>,
    sys: Arc<dyn System>,
    prefs: Prefs,
) -> Result<(), String> {
    let able = sys.abilities();
    i_slint_renderer_femtovg::set_spare_textures(able.spare_texture_bytes);
    let images = Images::new(client.clone(), &able, || with(|a| a.cx.images.deliver()));
    let maps = Arc::new(RwLock::new(prefs.maps()));
    let (events, drives_keys) = sys.input(maps.clone());
    std::thread::spawn(move || {
        for event in events {
            let _ = slint::invoke_from_event_loop(move || with(|a| a.input(event)));
        }
    });
    let name = Arc::new(RwLock::new(prefs.name().to_string()));
    let (driven, shown, asked) = (client.clone(), name.clone(), sys.clone());
    std::thread::spawn(move || {
        let state = || crate::told::state(asked.as_ref());
        fliks_core::remote::listen(&driven, &shown, state, |event| {
            let _ = slint::invoke_from_event_loop(move || with(|a| a.remote(event)));
        });
    });
    crate::pages::watch_server(sys.clone(), client.clone());
    let (screens, shown) = std::sync::mpsc::channel();
    let telling = client.clone();
    std::thread::spawn(move || fliks_core::remote::say(&telling, shown));
    let saved = client.clone();
    std::thread::spawn(move || {
        // The network comes after the app, and a server may get https later.
        for wait in [10, 30, 60].into_iter().chain(std::iter::repeat(600)) {
            std::thread::sleep(Duration::from_secs(wait));
            if let Some((old, new)) = saved.secure() {
                let _ = slint::invoke_from_event_loop(move || {
                    with(|a| {
                        if let Err(e) = a.memory.moved(&old, &new) {
                            eprintln!("cannot keep the choices: {e}");
                        }
                        a.cx.prefs.moved(&old, &new);
                        a.cx.save_prefs();
                    });
                });
            }
        }
    });
    let (cec, heard) = fliks_system::cec::start(sys.cec());
    let cx = Cx {
        id: 0,
        client,
        images,
        window: window.as_weak(),
        focused: true,
        bar_open: false,
        draft: None,
        running: false,
        libraries: Vec::new(),
        live: None,
        home_copy: home_copy::dir(),
        cmds: Vec::new(),
        fetches: Default::default(),
        signing_in: false,
        plays: false,
        music: None,
        sought: Sought::default(),
        queue: None,
        saving: Default::default(),
        sys,
        cec,
        screen: screen.clone(),
        prefs,
        name,
        maps,
        top: 0,
        last: RemoteKey::None,
        heard: Vec::new(),
        sound: Default::default(),
        phone: None,
        party: Default::default(),
    };
    cx.apply_look();
    let volume = Volume::new();
    let standby = standby::Standby::start(heard);
    let mut app = App {
        nav: Nav::default(),
        cx,
        bar: None,
        tab_timer: Timer::default(),
        clock: Timer::default(),
        freshener: Timer::default(),
        offer_until: None,
        pressed: Instant::now(),
        last_ok: Default::default(),
        confirm: None,
        queue_panel: None,
        toast: (Message::RemoteConnected, false),
        toast_timer: Timer::default(),
        back_held: Default::default(),
        volume,
        answer: None,
        screens,
        popup: false,
        popup_timer: Timer::default(),
        video: Video::new(window, screen, able.demuxer, || drop(slint::invoke_from_event_loop(woken)))?,
        memory: Memory::open(crate::config_dir().join("choices.json")),
        playing: None,
        players: 0,
        queue_reads: 0,
        closing: Vec::new(),
        approval: None,
        visit: Rc::new(VecModel::default()),
        backdrop: Backdrop::default(),
        drives_keys,
        typist: Typing::default(),
        // From the clock: a number used before a restart does not come back.
        asked: (None, SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())),
        greeted: HashSet::new(),
        advancing: false,
        started: Instant::now(),
        booting: false,
        proven: false,
        standby,
        tv_screen: Default::default(),
        battery: Default::default(),
        card_asked: None,
        current: Default::default(),
        zone: String::new(),
        no_network: false,
    };
    app.video.set_volume(app.volume.level());
    let sound = app.watch_sound();
    if let Some(screen) = &app.cx.screen {
        screen.prefer(app.cx.prefs.settings.resolution, app.cx.prefs.match_rate(), app.cx.prefs.settings.hdr);
        screen.on_display(move |display| {
            with(|a| a.tv_changed(display));
            // It may be on the other port now.
            let _ = sound.send(display.hdmi.filter(|_| display.plugged));
        });
    }
    window.global::<Ui>().set_backdrop_below(app.cx.screen.as_ref().is_some_and(fliks_screen::Screen::layered));
    app.behind(None);
    window.global::<Ui>().set_visit(app.visit.clone().into());
    app.start_clock();
    app.freshener.start(TimerMode::Repeated, Duration::from_secs(30), || {
        // Drawn again only when a page was read.
        APP.with_borrow_mut(|app| {
            if let Some(app) = app
                && app.freshen()
            {
                app.update();
            }
        });
    });
    window.global::<StageState>().on_left(|| {
        with(|a| {
            if a.nav.leaving() {
                a.swap();
            }
        });
    });
    if app.cx.client.signed_in() {
        // Only here: coming back from standby stays where it was.
        if asks_who(app.cx.client.accounts().len()) {
            app.reset(Box::new(WhoPage::new(true)));
            app.probe_parties();
        } else {
            app.go_home();
        }
    } else if app.cx.client.server().is_some() {
        app.go_sign_in();
    } else {
        app.reset(Box::new(Blank));
        app.advance(None);
    }
    if app.cx.sys.storage().damaged() {
        app.confirm = Some(Question::new(Ask::Erase));
    } else if app.cx.sys.storage().dead() {
        app.confirm = Some(Question::new(Ask::Replace));
    } else if app.cx.sys.storage().take_reset_failure() {
        app.confirm = Some(Question::new(Ask::ResetAgain));
    }
    // Its day is counted on the clock, not yet set at power-on.
    app.offer_until = app.take_input().then(|| Instant::now() + OFFER_WAIT);
    if app.cx.client.server().is_some() && !app.cx.prefs.settings.tv_remote {
        app.watch_remote();
    }
    app.update();
    APP.set(Some(app));
    Ok(())
}

/// Asks for the reset done at the next start and has the server forget the box, if it answers.
fn factory_reset(client: &Client, storage: &Storage, restart: impl FnOnce() -> bool) -> bool {
    let sign_out = || client.sign_out_all(Duration::from_secs(5));
    // A damaged card keeps everything while the box runs from memory: only formatting erases it.
    if storage.damaged() {
        sign_out();
        // The box restarts by itself.
        return storage.erase().is_ok();
    }
    // The request first: a power cut during the sign-outs still ends in a box as new.
    if storage.reset().is_err() {
        return false;
    }
    sign_out();
    let restarted = restart();
    if !restarted {
        // Left there, it would erase the box at some later start, unasked.
        storage.cancel_reset();
    }
    restarted
}

/// Whether a start asks who is watching: a box with one account opens home.
fn asks_who(accounts: usize) -> bool {
    accounts > 1
}

/// What the two backdrop layers hold.
#[derive(Default)]
struct Backdrop {
    spec: Option<Spec>,
    b_front: bool,
}

/// What the dialog asks, and about whom.
struct Question {
    ask: Ask,
    /// `None`: the one in use, from the settings.
    account: Option<Account>,
    /// The title asked about, empty when none is.
    title: String,
    /// Whether the answer that has focus is yes.
    yes: bool,
}

impl Question {
    fn new(ask: Ask) -> Self {
        Self { ask, account: None, title: String::new(), yes: false }
    }

    /// What the dialog names: the account's user, else the title.
    fn name(&self) -> &str {
        self.account.as_ref().and_then(|a| a.user.as_ref()).map_or(&self.title, |u| &u.name)
    }
}

pub struct App {
    pub nav: Nav<Box<dyn Page>>,
    pub cx: Cx,
    /// The section with focus in the top bar.
    bar: Option<Section>,
    tab_timer: Timer,
    clock: Timer,
    freshener: Timer,
    /// Until when the question of the power-on may still come.
    offer_until: Option<Instant>,
    /// When the last key came.
    pressed: Instant,
    last_ok: LastOk<queue::OkScreen>,
    confirm: Option<Question>,
    queue_panel: Option<(queue::Surface, QueuePanel)>,
    /// Which message, and whether it is up.
    pub toast: (Message, bool),
    toast_timer: Timer,
    /// The Back being held, and its wait.
    back_held: (Option<recover::Button>, Timer),
    pub volume: Volume,
    /// What a playback button did to the music is on screen.
    popup: bool,
    popup_timer: Timer,
    /// To the last command of another app.
    pub answer: Option<Answer>,
    /// To the thread that tells the server what the screen does.
    screens: Sender<ScreenState>,
    pub video: Video,
    pub memory: Memory,
    pub playing: Option<player::Session>,
    /// Numbers the players, so a late answer finds only its own.
    pub players: u64,
    /// Numbers the reads of the queue, so only the latest is kept.
    queue_reads: u64,
    /// Sessions being released.
    pub closing: Vec<JoinHandle<()>>,
    /// An account approved during a playback, for when that one is over.
    pub approval: Option<Approval>,
    visit: Rc<VecModel<i32>>,
    backdrop: Backdrop,
    /// The remote is read from its input devices, not from the window.
    drives_keys: bool,
    typist: Typing,
    /// The page and kind of the text field on screen, and its number: asked again, it is another field.
    asked: (Option<(u64, &'static str)>, u64),
    /// The addresses of the remotes already announced.
    greeted: HashSet<String>,
    /// The next step of the first start is being looked for.
    advancing: bool,
    started: Instant,
    /// The first real page is ready: the boot logo is on its way out.
    booting: bool,
    /// This start has been, or is about to be, marked healthy.
    proven: bool,
    standby: standby::Standby,
    tv_screen: tv_app::TvScreen,
    battery: battery::Battery,
    /// Said once: a card that cannot be written.
    card_asked: Option<Instant>,
    current: current::Watch,
    /// The time zone last applied.
    zone: String,
    /// As last looked, when a page could not be reached.
    pub no_network: bool,
}

/// Keys closer than this come from a held arrow: the kernel repeats a TV remote's every 125 ms.
const HELD: Duration = Duration::from_millis(200);
/// A page older than this is read again, on coming back to it or while the remote rests.
const STALE: Duration = Duration::from_secs(10 * 60);
const RESTING: Duration = Duration::from_secs(60);
/// Between two tries of a page whose server cannot be reached.
pub const RETRY: Duration = Duration::from_secs(2);
/// Then this long again before the Wi-Fi list opens by itself.
const ROUTER_WAIT: Duration = Duration::from_secs(60);
/// How long the boot logo waits for the network before the failure shows.
const NETWORK_WAIT: Duration = Duration::from_secs(20);
/// Past this, a question out of the blue is no longer the one of the power-on.
const OFFER_WAIT: Duration = Duration::from_secs(2 * 60);

impl App {
    fn signed_in(&self) -> bool {
        self.nav.root().is_some_and(|e| e.page.section().is_some())
    }

    // ---- going places ----

    /// Gives the top page its turn to load.
    fn load(&mut self) {
        let Some(entry) = self.nav.top_to_load() else { return };
        self.cx.id = entry.id;
        self.cx.top = entry.id;
        entry.page.load(&mut self.cx);
    }

    /// Loads the top page again after a failure.
    fn try_again(&mut self) {
        if let Some(entry) = self.nav.top_mut() {
            entry.set_failure(Failure::None);
        }
        self.cx.images.retry_failed();
        self.load();
    }

    fn reset(&mut self, page: Box<dyn Page>) {
        self.bar = None;
        self.cx.libraries.clear();
        self.cx.live = None;
        self.dismiss();
        self.party_leave(true);
        self.close_player();
        self.end_music();
        self.drop_copies();
        self.nav.reset(page);
        self.load();
    }

    /// Closes the dialog; the damaged storage keeps asking.
    fn dismiss(&mut self) {
        self.confirm = self.confirm.take().filter(|q| q.ask == Ask::Erase);
    }

    /// Nobody is signed in: one of the accounts kept here, or else a new one.
    pub fn go_sign_in(&mut self) {
        if self.cx.client.accounts().is_empty() {
            self.reset(Box::new(CodePage::default()));
        } else {
            self.reset(Box::new(WhoPage::new(false)));
        }
    }

    fn go_home(&mut self) {
        // They may be those of another server.
        self.cx.images.clear();
        self.cx.images.forget_files();
        self.cx.images.retry_failed();
        self.reset(Box::new(HomePage::new()));
        self.cx.party.available = false;
        self.probe_parties();
    }

    fn open(&mut self, page: Box<dyn Page>, kind: Transition) {
        push_over(&mut self.nav, &mut self.bar, page, kind);
        self.load();
    }

    /// Runs `then` once the server has released what was closed, at once without anything.
    pub fn after_closing(&mut self, then: impl FnOnce(&mut App) + Send + 'static) {
        let later = |then| drop(slint::invoke_from_event_loop(move || with(then)));
        if let Some(then) = unless_closing(&mut self.closing, then, later) {
            then(self);
        }
    }

    /// Tells the page now on top that it is back.
    fn returned(&mut self) {
        if let Some(entry) = self.nav.top_mut() {
            self.cx.id = entry.id;
            self.cx.top = entry.id;
            let old = stale(entry.read);
            if old {
                entry.read = Some(Instant::now());
            }
            entry.page.returned(old, &mut self.cx);
        }
    }

    /// The server took a change asked by page `by`, which may be closed by now.
    pub fn changed(&mut self, by: u64) {
        self.nav.due_again(by);
        if self.playing.is_none() && self.nav.top().is_some_and(|e| e.id != by) {
            self.returned();
        }
    }

    fn freshen(&mut self) -> bool {
        let busy = self.playing.is_some() || self.confirm.is_some() || self.standby.asleep || !self.signed_in();
        let due = self.nav.top().is_some_and(|e| due(busy, self.pressed.elapsed(), e.failure, e.read));
        if due {
            self.returned();
        }
        due
    }

    fn back(&mut self) {
        let kind = self.nav.top().map_or(Transition::Back, |e| self.turn(e.page.as_ref(), Transition::Close, Transition::Back));
        if self.nav.back(kind) {
            self.returned();
        } else if self.signed_in() {
            self.open_bar();
        }
    }

    /// A page with its own picture has its own transition.
    fn turn(&self, page: &dyn Page, title: Transition, other: Transition) -> Transition {
        if page.picture(self.cx.size()).is_some() { title } else { other }
    }

    fn unwind(&mut self) {
        if self.nav.unwind() {
            self.returned();
        }
    }

    fn section(&mut self, section: Section) {
        let Some(from) = self.nav.root().and_then(|e| e.page.section()) else { return };
        if from == section {
            return self.unwind();
        }
        let sections = self.sections();
        let place = |s| sections.iter().position(|&x| x == s);
        let kind = if place(section) > place(from) { Transition::SectionRight } else { Transition::SectionLeft };
        let made = self.nav.switch(
            kind,
            |page| page.section() == Some(section),
            || match section {
                Section::Library(id) => Box::new(GridPage::new(
                    self.cx.libraries.iter().find(|l| l.id == id).cloned().unwrap_or(Library { id, ..Library::default() }),
                )),
                Section::LiveTv => Box::new(LivePage::new()),
                Section::Search => Box::new(SearchPage::new()),
                Section::Settings => Box::new(SettingsPage::default()),
                Section::Account => Box::new(WhoPage::new(true)),
                Section::Parties => Box::new(PartyPage::new(View::List)),
                // The queue's button opens its panel: it is no section to go to.
                Section::Home | Section::Playing | Section::Queue => Box::new(HomePage::new()),
            },
        );
        if made {
            self.load();
        } else if self.nav.top().is_some_and(|e| e.failure != Failure::None) {
            self.try_again();
        } else {
            self.returned();
        }
    }

    /// Tells the page on top what was picked over it.
    fn chosen(&mut self, index: usize) {
        if let Some(entry) = self.nav.top_mut() {
            self.cx.id = entry.id;
            entry.page.chosen(index, &mut self.cx);
        }
    }

    /// The dialog's yes.
    fn answered(&mut self, question: Question) {
        let asked = match question.ask {
            Ask::SignOut => return self.sign_out(question.account),
            Ask::Reset => return self.factory_reset(),
            // A box that hosts a server asks its administrator's password first.
            Ask::ResetServer | Ask::ResetAgain => {
                return self.cx.cmds.push(proof_for(self.cx.prefs.settings.without_password, Cmd::Reset));
            }
            Ask::Restart | Ask::Card => return self.restart(),
            Ask::Replace => return,
            Ask::ImportChannels => return self.cx.cmds.push(Cmd::Open(Box::new(TvAppsPage::channels()))),
            Ask::Update => {
                if self.cx.sys.updates().install_now().is_ok() {
                    return self.show_toast(Message::Updating);
                }
                return self.show_toast(Message::Failed);
            }
            Ask::Unresume
            | Ask::UnresumeShow
            | Ask::DeleteServer
            | Ask::RequestFilm
            | Ask::RequestShow
            | Ask::Dismiss
            | Ask::ResetHome
            | Ask::Recording
            | Ask::Series => {
                return self.chosen(0);
            }
            // The box erases and restarts by itself.
            Ask::Erase => self.cx.sys.storage().erase(),
        };
        if asked.is_err() {
            self.show_toast(Message::Failed);
        }
    }

    /// The question of the power-on, once the network has set the clock.
    fn watch_offer(&mut self, now: Instant) {
        let Some(until) = self.offer_until else { return };
        if clock::synced() {
            self.offer_until = None;
            self.offer_update();
            self.update();
        } else if now > until {
            self.offer_until = None;
        }
    }

    /// The version that has waited some days, asked once a day, at power-on or after a film.
    pub(crate) fn offer_update(&mut self) {
        // "Who is watching" has an account too.
        if self.confirm.is_some() || self.playing.is_some() || self.standby.asleep || !self.cx.client.signed_in() {
            return;
        }
        let (updates, now) = (self.cx.sys.updates(), SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()));
        let Some(version) = updates.due_offer(now) else { return };
        if let Err(e) = updates.offered(&version, now) {
            eprintln!("update not offered: {e}");
            return;
        }
        self.confirm = Some(Question::new(Ask::Update));
    }

    /// A box that holds a server loses it too: the question says so.
    fn ask_reset(&mut self) {
        let ask = if self.cx.sys.holds_server() { Ask::ResetServer } else { Ask::Reset };
        self.confirm = Some(Question::new(ask));
    }

    fn factory_reset(&mut self) {
        let (client, sys) = (self.cx.client.clone(), self.cx.sys.clone());
        std::thread::spawn(move || {
            if !factory_reset(&client, &sys.storage(), || sys.restart()) {
                let _ = slint::invoke_from_event_loop(|| with(|a| a.show_toast(Message::Failed)));
            }
        });
    }

    /// `work` changes the account in use, once what it played is over: everything starts again.
    fn change_account(&mut self, work: impl FnOnce(&Client) -> api::Result<()> + Send + 'static, then: fn(&mut App)) {
        self.adopt_choices();
        self.reset(Box::new(Blank));
        let (client, closing) = (self.cx.client.clone(), std::mem::take(&mut self.closing));
        after_release(closing, move || {
            let failed = work(&client).is_err();
            let _ = slint::invoke_from_event_loop(move || {
                with(|a| {
                    if failed {
                        a.show_toast(Message::Failed);
                    }
                    if a.cx.client.signed_in() { then(a) } else { a.go_sign_in() }
                });
            });
        });
    }

    pub fn approved(&mut self, approval: Approval) {
        if self.playing.is_some() {
            self.approval = Some(approval);
        } else {
            self.change_account(|c| c.sign_in(approval), |a| a.advance(Some(Step::SignIn)));
        }
    }

    /// Like `approved`, but the phone page stays to say "Done".
    fn phone_approved(&mut self, approval: Approval) {
        if self.playing.is_some() {
            return self.approved(approval);
        }
        self.adopt_choices();
        self.end_music();
        self.cx.signing_in = true;
        let (client, closing) = (self.cx.client.clone(), std::mem::take(&mut self.closing));
        after_release(closing, move || {
            let failed = client.sign_in(approval).is_err();
            let _ = slint::invoke_from_event_loop(move || {
                with(|a| {
                    a.cx.signing_in = false;
                    if failed {
                        a.show_toast(Message::Failed);
                    }
                });
            });
        });
    }

    pub fn expired(&mut self) {
        self.show_toast(Message::SessionExpired);
        self.go_sign_in();
    }

    fn watch(&mut self, account: Account) {
        if account.current {
            // The start may have found no server to ask.
            self.probe_parties();
            return self.section(Section::Home);
        }
        self.change_account(move |c| c.switch_to(&account), App::go_home);
    }

    fn sign_out(&mut self, account: Option<Account>) {
        let Some(account) = account.filter(|a| !a.current) else {
            return self.change_account(|c| c.sign_out(None), App::go_home);
        };
        let client = self.cx.client.clone();
        std::thread::spawn(move || {
            let failed = client.sign_out(Some(&account)).is_err();
            let _ = slint::invoke_from_event_loop(move || {
                with(|a| {
                    if failed {
                        a.show_toast(Message::Failed);
                    }
                    a.drop_copies();
                    if a.cx.client.accounts().is_empty() { a.go_sign_in() } else { a.returned() }
                });
            });
        });
    }

    /// Makes room under a film. Only a board short of memory drops the page.
    pub fn release_pictures(&mut self) {
        // The film needs the graphics memory: no texture is kept for later.
        i_slint_renderer_femtovg::set_spare_textures(0);
        if self.cx.sys.abilities().keep_page {
            return;
        }
        // The backdrop stays: it closes over the film.
        self.cx.images.clear();
        self.visit.set_vec(Vec::new());
    }

    /// Undoes `release_pictures`.
    pub fn restore(&mut self) {
        let Some(window) = self.cx.window.upgrade() else { return };
        i_slint_renderer_femtovg::set_spare_textures(self.cx.sys.abilities().spare_texture_bytes);
        if self.cx.sys.abilities().keep_page {
            return;
        }
        window.global::<StageState>().set_fresh(false);
        self.visit.set_vec(vec![self.nav.top().map_or(0, |e| e.id as i32)]);
    }

    /// Shows the page under the boot logo, once that logo has been on screen.
    fn boot(&mut self) {
        self.booting = true;
        Timer::single_shot(Duration::from_millis(300), || {
            with(|a| {
                let Some(window) = a.cx.window.upgrade() else { return };
                window.global::<Ui>().set_booted(true);
            });
        });
    }

    /// Whether what goes wrong is shown: the server has answered once, or had its time to.
    pub fn shows_failures(&self) -> bool {
        self.proven || self.waited()
    }

    /// The network and the server had their time to answer since the start.
    pub fn waited(&self) -> bool {
        self.started.elapsed() >= NETWORK_WAIT
    }

    /// Tells the system image this version works, once its logo has faded and the page is on screen.
    fn prove(&mut self) {
        self.proven = true;
        Timer::single_shot(Duration::from_millis(900), || {
            with(|a| {
                if a.video.on_box() {
                    mark_healthy(a.cx.screen.clone());
                }
            });
        });
    }

    /// Removes the home page copies of accounts signed out or removed.
    fn drop_copies(&self) {
        home_copy::keep(&self.cx.home_copy, &self.cx.client.accounts());
    }

    /// Something says the server may be back: the page on screen forgets its long delay.
    pub(super) fn ask_again(&mut self, delay: Duration) {
        let failed = |e: &crate::nav::Entry<Box<dyn Page>>| e.failure == Failure::Unreachable;
        let top = self.nav.top_mut().filter(|e| failed(e) || e.page.on_card_copy()).map(|e| {
            e.tries = 0;
            e.id
        });
        if let Some(id) = top {
            self.retry_later(id, delay);
        }
    }

    /// An unreachable page loads again by itself once it is the one on screen.
    pub fn retry_later(&mut self, id: u64, delay: Duration) {
        let Some(entry) = self.nav.get_mut(id) else { return };
        entry.retry.start(TimerMode::SingleShot, delay, move || {
            with(|a| {
                // Nothing is asked in standby, but the boot goes on: it is what keeps an update.
                if a.standby.asleep && a.booting || a.playing.is_some() || a.nav.top().is_none_or(|e| e.id != id) {
                    return a.retry_later(id, delay.max(RETRY));
                }
                a.cx.images.retry_failed();
                a.load();
            });
        });
    }

    /// With no network at all, the Wi-Fi list is offered once, after a router's time to start.
    pub fn check_network(&mut self, id: u64, first: bool) {
        let sys = self.cx.sys.clone();
        std::thread::spawn(move || {
            let network = sys.network().ok();
            let cabled = network.as_ref().is_some_and(on_cable);
            let none = !cabled && network.is_some_and(|n| n.active.is_none());
            let _ = slint::invoke_from_event_loop(move || {
                with(|a| a.no_network = none);
                if none && first {
                    Timer::single_shot(ROUTER_WAIT, move || with(|a| a.offer_wifi(id)));
                }
            });
        });
    }

    /// Opens the list when no network that was joined before is around.
    fn offer_wifi(&mut self, id: u64) {
        let sys = self.cx.sys.clone();
        std::thread::spawn(move || {
            let offline = sys.network().is_ok_and(|n| n.active.is_none() && !on_cable(&n));
            if !offline || sys.nearby().is_ok_and(|all| all.iter().any(|n| n.known && !n.away)) {
                return;
            }
            let _ = slint::invoke_from_event_loop(move || {
                with(|a| {
                    if a.playing.is_none() && a.confirm.is_none() && a.nav.top().is_some_and(|e| e.id == id) {
                        a.open(Box::new(NetworkStep::lost()), Transition::Forward);
                    }
                });
            });
        });
    }

    fn show_toast(&mut self, toast: Message) {
        self.toast = (toast, true);
        // All but "Remote connected" ask the viewer to do something, which takes longer to read.
        let shown = Duration::from_millis(if toast == Message::RemoteConnected { 2500 } else { 6000 });
        self.toast_timer.start(TimerMode::SingleShot, shown, || with(|a| a.toast.1 = false));
    }

    fn run_commands(&mut self) {
        while !self.cx.cmds.is_empty() {
            for cmd in std::mem::take(&mut self.cx.cmds) {
                match cmd {
                    Cmd::Open(page) => {
                        let kind = self.turn(page.as_ref(), Transition::Open, Transition::Forward);
                        self.open(page, kind);
                    }
                    Cmd::Back => self.back(),
                    Cmd::OpenBar => self.open_bar(),
                    Cmd::SignIn => self.expired(),
                    Cmd::Approved(approval) => self.approved(approval),
                    Cmd::PhoneApproved(approval) => self.phone_approved(approval),
                    Cmd::Home => self.go_home(),
                    Cmd::ChangeServer => self.change_server(),
                    Cmd::Play(target) => self.play(target),
                    Cmd::Listen(queue) => self.listen(queue, false),
                    Cmd::Song(queue) => self.listen(queue, true),
                    Cmd::Music(act) => self.act(act),
                    Cmd::Read(song, at) => self.read(song, at),
                    Cmd::Karaoke(change) => self.karaoke(change),
                    Cmd::Party(ask) => self.party_ask(ask),
                    Cmd::Restart(target) => self.launch(target, None, Load { at: Some(0.0), ..Load::default() }, None),
                    Cmd::PlayList(queue, at) => self.play_list(queue, at),
                    Cmd::TvApp(Offer::Channels, id) => self.open_channel(id),
                    Cmd::TvApp(offer, id) => self.open_tv_app(offer, id),
                    Cmd::Unavailable => self.show_toast(Message::Unavailable),
                    Cmd::ActionFailed => self.show_toast(Message::Failed),
                    Cmd::Toast(message) => self.show_toast(message),
                    Cmd::Partial => {
                        if let Some(entry) = self.nav.get_mut(self.cx.id) {
                            entry.read = None;
                        }
                    }
                    Cmd::Next(step) => self.advance(Some(step)),
                    Cmd::Setup => self.advance(None),
                    Cmd::Watch(account) => self.watch(account),
                    Cmd::Pair => {
                        // Above the accounts, so that Back leads to them.
                        if !self.cx.client.accounts().is_empty() {
                            self.go_sign_in();
                        } else if self.nav.root().is_some_and(|e| e.page.screen() == Screen::Code) {
                            // That one asked the old server.
                            self.reset(Box::new(CodePage::default()));
                            continue;
                        }
                        self.open(Box::new(CodePage::default()), Transition::Forward);
                    }
                    Cmd::PhoneSetup => {
                        let page = PhonePage::new(Step::Choose, &mut self.cx);
                        self.open(Box::new(page), Transition::Forward);
                    }
                    Cmd::Entered(text) => {
                        self.back();
                        if let Some(entry) = self.nav.top_mut() {
                            self.cx.id = entry.id;
                            entry.page.entered(text, &mut self.cx);
                        }
                    }
                    Cmd::AskSignOut(account) => self.confirm = Some(Question { account, ..Question::new(Ask::SignOut) }),
                    Cmd::Chosen(index) => {
                        self.back();
                        self.chosen(index);
                    }
                    Cmd::AskReset => self.ask_reset(),
                    Cmd::Reset => self.factory_reset(),
                    Cmd::Proven => {
                        if let Some(entry) = self.nav.top_mut() {
                            self.cx.id = entry.id;
                            entry.page.proven(&mut self.cx);
                        }
                    }
                    Cmd::AskDeleteServer => self.confirm = Some(Question::new(Ask::DeleteServer)),
                    Cmd::ServerDeleted if self.cx.client.accounts().is_empty() => {
                        self.reset(Box::new(Blank));
                        self.advance(None);
                    }
                    Cmd::ServerDeleted => self.go_sign_in(),
                    Cmd::Sound => self.apply_sound(),
                    Cmd::Standby => self.sleep_by_choice(),
                    Cmd::Saver => self.start_saver(Instant::now()),
                    Cmd::AskRestart => self.confirm = Some(Question::new(Ask::Restart)),
                    Cmd::AskImportChannels => self.confirm = Some(Question::new(Ask::ImportChannels)),
                    Cmd::AskResetHome => self.confirm = Some(Question::new(Ask::ResetHome)),
                    Cmd::ShowQueue(on) => self.open_queue(on),
                    Cmd::ReadQueue => self.read_queue(),
                    Cmd::AskDismiss { name } => self.confirm = Some(Question { title: name, ..Question::new(Ask::Dismiss) }),
                    Cmd::AskRecording { name, series } => {
                        let ask = if series { Ask::Series } else { Ask::Recording };
                        self.confirm = Some(Question { title: name, ..Question::new(ask) });
                    }
                    Cmd::Live { channel, filter } => self.watch_live(channel, filter),
                    Cmd::AskRequest { name, series } => {
                        let ask = if series { Ask::RequestShow } else { Ask::RequestFilm };
                        self.confirm = Some(Question { title: name, ..Question::new(ask) });
                    }
                    Cmd::AskUnresume { name, series } => {
                        let ask = if series { Ask::UnresumeShow } else { Ask::Unresume };
                        self.confirm = Some(Question { title: name, ..Question::new(ask) });
                    }
                }
            }
        }
    }

    // ---- input ----

    fn typing(&mut self) -> bool {
        !covered(self.bar.is_some(), self.confirm.is_some(), self.playing.is_some())
            && self.nav.top_mut().is_some_and(|e| e.failure == Failure::None && e.page.keyboard().is_some())
    }

    /// A key of a real keyboard, as Slint names it.
    pub fn typed(&mut self, text: &str) {
        use slint::platform::Key as K;
        let Some(c) = text.chars().next() else { return };
        let is = |k: K| SharedString::from(k).starts_with(c);
        let typing = self.typing();
        let key = match () {
            _ if is(K::UpArrow) => Key::Up,
            _ if is(K::DownArrow) => Key::Down,
            _ if is(K::LeftArrow) => Key::Left,
            _ if is(K::RightArrow) => Key::Right,
            _ if is(K::Return) && self.enter() => return,
            _ if is(K::Return) => Key::Ok,
            _ if is(K::Escape) => Key::Back,
            _ if is(K::Backspace) && typing => return self.edit(None),
            _ if is(K::Backspace) => Key::Back,
            _ if is(K::Home) => Key::Home,
            _ if is(K::F1) => Key::Menu,
            _ if is(K::F2) => Key::Rewind,
            _ if is(K::F3) => Key::Forward,
            _ if typing => return self.char(c),
            _ if c == ' ' => Key::PlayPause,
            _ => return,
        };
        // The same press already comes from the input device.
        if !self.drives_keys {
            self.key(key);
        }
    }

    /// Says that a Bluetooth remote is ready: once, as they come and go to save their battery.
    fn greet(&mut self, device: input::Device) {
        if device.address.is_empty() || !device.navigates || !self.greeted.insert(device.address.clone()) || self.playing.is_some() {
            return;
        }
        let sys = self.cx.sys.clone();
        std::thread::spawn(move || {
            let remote = |d: &bt::Device| d.kind == bt::Kind::Remote && d.address.eq_ignore_ascii_case(&device.address);
            if sys.bluetooth().is_ok_and(|state| state.devices.iter().any(remote)) {
                let _ = slint::invoke_from_event_loop(|| with(|a| a.show_toast(Message::RemoteConnected)));
            }
        });
    }

    /// A button of a remote or keyboard, read from its input device.
    pub fn input(&mut self, event: input::Event) {
        if let input::Event::Added(device) = event {
            return self.greet(device);
        }
        // The film goes on where it was, and not where a button nobody holds took the cursor.
        if event == input::Event::Lost
            && let Some(session) = &mut self.playing
        {
            session.forget_cursor();
        }
        let input::Event::Button { device, code, key, action, headset, cec } = event else { return };
        self.typist.note(device, code, action);
        // A keyboard's Backspace deletes while typing.
        let back = key == Some(Key::Back) && !(code == 14 && self.typing());
        self.hold_back((device, code), back, action);
        if cec {
            self.tv_shows_box();
            // Ours, come back through the cable while the app opens.
            if self.on_tv_app() {
                return;
            }
        } else if !self.on_tv_app() {
            self.take_tv(key, action);
        }
        if self.stirs(device, code, key, action, headset) {
            return;
        }
        if hear(&mut self.cx.heard, device, headset) {
            self.note_tv_remote(device);
        }
        if action == Action::Press {
            self.cx.last = key.map_or(RemoteKey::None, remote_key);
        }
        if let Some(entry) = self.nav.top_mut() {
            self.cx.id = entry.id;
            if entry.page.input(&event, &mut self.cx) {
                return;
            }
        }
        let typing = self.typing();
        // A PC's window gives the characters itself; the box only has the codes.
        if typing && self.drives_keys && action != Action::Release && self.keyboard_types(device, code, key, action) {
            return;
        }
        let keyboard = self.nav.top_mut().filter(|_| typing).and_then(|e| e.page.keyboard());
        let playing = self.playing.is_some() || self.cx.music.is_some();
        let acts = |key| action == Action::Press || action == Action::Repeat && repeats(key, keyboard.as_deref(), playing);
        if let Some(key) = key.filter(|&key| self.drives_keys && acts(key)) {
            self.key(key);
        }
    }

    /// Whether this key of a keyboard did its work in the text.
    fn keyboard_types(&mut self, device: fliks_system::remotes::DeviceId, code: u16, key: Option<Key>, action: Action) -> bool {
        match code {
            14 => self.edit(None),
            28 | 96 => {
                self.typist.forget_accent();
                // A remote's OK often comes as Enter: it stays the OK of the focused key.
                return action == Action::Press && self.typist.is_keyboard(device) && self.enter();
            }
            // A button that does something, taught or known, stays one: only Space types too.
            _ if key.is_some() && code != 57 => return false,
            _ => {
                let page = self.nav.top().map_or(0, |e| e.id);
                let typed = self.typist.press(device, code, self.cx.prefs.french(), page);
                typed.chars().for_each(|c| self.char(c));
                return !typed.is_empty() || code == 57;
            }
        }
        true
    }

    /// Enter after typing sends the text; before, it presses the key that has the focus.
    fn enter(&mut self) -> bool {
        if !self.nav.top().is_some_and(|e| self.typist.sends(e.id)) || !self.typing() {
            return false;
        }
        let Some(entry) = self.nav.top_mut() else { return false };
        let Some(event) = entry.page.keyboard().map(|k| k.enter()) else { return false };
        self.cx.id = entry.id;
        entry.page.text_event(event, &mut self.cx);
        true
    }

    pub fn char(&mut self, c: char) {
        if typable(c) {
            self.edit(Some(c));
        }
    }

    /// Types a character into the focused text, or deletes one.
    fn edit(&mut self, c: Option<char>) {
        if !self.typing() {
            return;
        }
        self.used();
        let Some(entry) = self.nav.top_mut() else { return };
        let Some(keyboard) = entry.page.keyboard() else { return };
        self.typist.wrote(entry.id);
        if c.is_none() {
            self.typist.forget_accent();
        }
        let event = match c {
            Some(c) => keyboard.type_char(c),
            None => keyboard.delete(),
        };
        self.cx.id = entry.id;
        entry.page.text_event(event, &mut self.cx);
    }

    pub fn key(&mut self, key: Key) {
        self.typist.forget_accent();
        if matches!(key, Key::Up | Key::Down | Key::Left | Key::Right) {
            self.typist.moved();
        }
        self.cx.running = self.pressed.elapsed() < HELD;
        self.pressed = Instant::now();
        if self.tv_app_key(key) {
            return;
        }
        // Before `wake`, which would spend it on the screen saver or the sleep notice.
        if key == Key::Power && !self.asleep() {
            self.used();
            return self.sleep_by_choice();
        }
        if self.wake_on(Some(key)) {
            return;
        }
        // A double press would start the film of a page not seen yet, or the one just stopped.
        let screen = self.ok_screen(false);
        if self.last_ok.doubles(key, screen, Instant::now()) {
            return;
        }
        if self.volume_key(key) || self.separate_key(key) {
            return;
        }
        if key == Key::Channels {
            return self.open_channel(LAST.into());
        }
        // Play and Pause are one button to the pages; a player is only told what changes it.
        let paused = self.playing.as_ref().map(|s| s.ended() || self.video.position().paused);
        let Some(key) = transport(key, paused) else { return };
        if key == Key::Home {
            self.queue_panel = None;
        }
        if self.playing.is_some() && self.party_panel_key(key) {
            return;
        }
        // A dialog over a page comes first; none shows over the player.
        if (self.playing.is_some() || self.confirm.is_none()) && self.queue_key(key) {
            return;
        }
        if self.playing.is_some() {
            if key == Key::Stop {
                return self.close_player();
            }
            return self.player_key(key);
        }
        if self.music_key(key) {
            return;
        }
        if let Some(question) = &mut self.confirm {
            match key {
                Key::Left => question.yes = false,
                Key::Right => question.yes = true,
                Key::Back => self.confirm = None,
                Key::Ok => {
                    let question = self.confirm.take();
                    if let Some(question) = question.filter(|q| q.yes) {
                        self.answered(question);
                    }
                }
                _ => {}
            }
            return;
        }
        let signed_in = self.signed_in();
        if key == Key::Home {
            if signed_in {
                self.bar = None;
                self.section(Section::Home);
            }
            return;
        }
        if let Some(at) = self.bar {
            return self.bar_key(at, key);
        }
        if key == Key::Menu && self.nav.top().is_some_and(|e| e.page.section().is_some()) {
            let taken = self.nav.top_mut().filter(|e| e.failure == Failure::None).is_some_and(|e| {
                self.cx.id = e.id;
                e.page.menu(&mut self.cx)
            });
            return if !taken {
                self.open_bar()
            };
        }
        let Some(entry) = self.nav.top_mut() else { return };
        self.cx.id = entry.id;
        if entry.failure == Failure::None {
            return entry.page.key(key, &mut self.cx);
        }
        let failure = entry.failure;
        let focus = entry.failure_focus(self.no_network);
        let last = match failure {
            Failure::Gone => 0,
            Failure::Other => 1,
            _ => 2,
        };
        match key {
            // A title's page has no bar: the focus would be nowhere.
            Key::Up if entry.page.section().is_some() => self.open_bar(),
            Key::Left => entry.failure_focus = Some(focus.saturating_sub(1)),
            Key::Right => entry.failure_focus = Some((focus + 1).min(last)),
            Key::Back => self.back(),
            Key::Ok if failure == Failure::Gone || failure == Failure::Other && focus == 1 => self.back(),
            Key::Ok if focus == 0 => self.try_again(),
            Key::Ok if focus == 1 => self.open(Box::new(NetworkStep::new(false)), Transition::Forward),
            Key::Ok => self.change_server(),
            _ => {}
        }
    }

    /// The code on screen, for the dev script.
    #[cfg(feature = "dev")]
    pub fn code(&self) -> Option<&str> {
        self.nav.top()?.page.code()
    }

    // ---- drawing ----

    fn update(&mut self) {
        if self.zone != self.cx.prefs.time_zone() {
            self.zone = self.cx.prefs.time_zone().into();
            self.cx.sys.set_time_zone(&self.zone);
        }
        self.run_commands();
        self.refuse_void();
        self.say_screen();
        self.cx.top = self.nav.top().map_or(0, |e| e.id);
        let Some(window) = self.cx.window.upgrade() else { return };
        let ui = window.global::<Ui>();
        let stage = window.global::<StageState>();
        ui.set_confirm(self.confirm.as_ref().map_or(-1, |q| i32::from(q.yes)));
        // Kept while the question fades out.
        if let Some(question) = &self.confirm {
            ui.set_ask(question.ask);
            ui.set_confirm_remove(question.account.is_some());
            ui.set_confirm_name(question.name().into());
        }
        ui.set_toast(self.toast.0);
        ui.set_toast_shown(self.toast.1);
        self.volume.render(&ui);
        self.render_music(&window);
        self.render_party(&window);
        stage.set_kind(self.nav.kind());
        self.render_queue(&window);
        // The pages are neither drawn nor asked for pictures under the player.
        let player = self.render_player();
        self.render_standby();
        if player {
            return;
        }
        // While the page on screen leaves, it is left as it was.
        if self.nav.leaving() {
            stage.set_leaving(true);
            self.show_bar(&ui);
            return self.show_picture(&ui);
        }
        if self.nav.is_empty_screen() {
            return self.swap();
        }
        stage.set_leaving(false);
        self.render(&window);
    }

    /// The old page is gone: the top one takes the screen.
    fn swap(&mut self) {
        let Some(window) = self.cx.window.upgrade() else { return };
        let fresh = self.nav.show_top();
        let stage = window.global::<StageState>();
        stage.set_fresh(fresh);
        stage.set_leaving(false);
        self.render(&window);
        let id = self.nav.top().map_or(0, |e| e.id as i32);
        self.visit.set_vec(vec![id]);
    }

    fn render(&mut self, window: &AppWindow) {
        let ui = window.global::<Ui>();
        let Some(entry) = self.nav.top_mut() else { return };
        self.cx.id = entry.id;
        // The card asked about keeps its ring: it says which one.
        let about_a_card = |q: &Question| matches!(q.ask, Ask::Unresume | Ask::UnresumeShow | Ask::Dismiss);
        self.cx.focused = self.bar.is_none() && self.queue_panel.is_none() && self.confirm.as_ref().is_none_or(about_a_card);
        self.cx.bar_open = self.bar.is_some();
        entry.page.render(window, &mut self.cx);
        ui.set_screen(entry.page.screen());
        ui.set_failure(entry.failure);
        ui.set_no_network(entry.failure == Failure::Unreachable && self.no_network);
        ui.set_failure_focus(entry.failure_focus(self.no_network) as i32);
        let ready = entry.failure != Failure::None || entry.page.ready();
        self.show_bar(&ui);
        self.show_picture(&ui);
        if ready && !self.booting {
            self.boot();
        }
        if self.booting && !self.proven && proves(self.nav.root().map(|e| e.page.as_ref()), self.waited()) {
            self.prove();
        }
    }

    /// What the display shows behind the pages, a picture or the plain background; false when the UI draws it.
    fn behind(&self, picture: Option<slint::Image>) -> bool {
        let Some(screen) = self.cx.screen.as_ref().filter(|s| s.layered()) else { return false };
        screen.set_backdrop(picture.and_then(|p| p.to_rgba8()).unwrap_or_else(crate::images::plain));
        true
    }

    /// What goes behind the page: it changes as soon as another page is on its way.
    fn show_picture(&mut self, ui: &Ui) {
        let size = self.cx.size();
        let want = self.nav.top().filter(|e| e.failure == Failure::None).and_then(|e| e.page.picture(size));
        self.show_backdrop(ui, want);
    }

    /// The previous picture stays until the next one is ready, then they cross-fade.
    fn show_backdrop(&mut self, ui: &Ui, want: Option<Spec>) {
        let Some(spec) = want else {
            if self.backdrop.spec.take().is_some() {
                self.behind(None);
            }
            return ui.set_backdrop_shown(false);
        };
        if self.backdrop.spec.as_ref() == Some(&spec) {
            return;
        }
        let Some(image) = self.cx.images.get(spec.clone()) else { return };
        if self.behind(Some(image.clone())) {
            self.backdrop.spec = Some(spec);
            return;
        }
        // Coming from no picture, only the lower layer fades in.
        self.backdrop.b_front = self.backdrop.spec.is_some() && !self.backdrop.b_front;
        if self.backdrop.b_front {
            ui.set_backdrop_b(image);
        } else {
            ui.set_backdrop_a(image);
        }
        ui.set_backdrop_b_front(self.backdrop.b_front);
        ui.set_backdrop_shown(true);
        self.backdrop.spec = Some(spec);
    }
}

/// A cable is in and no Wi-Fi carries the box: choosing a network would not help.
fn on_cable(network: &net::State) -> bool {
    network.ethernet.as_ref().is_some_and(|e| e.plugged) && network.active != Some(net::Link::Wifi)
}

/// A silent server holds a release for long: past this, the account changes anyway.
const RELEASE_WAIT: Duration = Duration::from_secs(5);

/// Runs `work` on a thread of its own, once what played is released.
fn after_release(closing: Vec<JoinHandle<()>>, work: impl FnOnce() + Send + 'static) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let asked = Instant::now();
        while asked.elapsed() < RELEASE_WAIT && !closing.iter().all(JoinHandle::is_finished) {
            std::thread::sleep(Duration::from_millis(20));
        }
        work();
    })
}

/// Hands `work` back when nothing is still being released, else gives it to `later` once that is done.
fn unless_closing<W: Send + 'static>(closing: &mut Vec<JoinHandle<()>>, work: W, later: impl FnOnce(W) + Send + 'static) -> Option<W> {
    closing.retain(|h| !h.is_finished());
    if closing.is_empty() {
        return Some(work);
    }
    let held = std::mem::take(closing);
    closing.push(after_release(held, move || later(work)));
    None
}

/// The new page has the keys: a bar left open would take them.
fn push_over<P>(nav: &mut Nav<P>, bar: &mut Option<Section>, page: P, kind: Transition) {
    *bar = None;
    nav.push(page, kind);
}

/// The key to act on; `paused` is the player's state, `None` without one.
fn transport(key: Key, paused: Option<bool>) -> Option<Key> {
    match key {
        Key::Play if paused == Some(false) => None,
        Key::Pause if paused == Some(true) => None,
        Key::Play | Key::Pause => Some(Key::PlayPause),
        key => Some(key),
    }
}

fn stale(read: Option<Instant>) -> bool {
    read.is_none_or(|at| at.elapsed() >= STALE)
}

fn due(busy: bool, idle: Duration, failure: Failure, read: Option<Instant>) -> bool {
    !busy && idle >= RESTING && failure == Failure::None && stale(read)
}

/// Whether holding the button does it again: moving, deleting and the volume.
fn repeats(key: Key, keyboard: Option<&Keyboard>, playing: bool) -> bool {
    match key {
        Key::Up | Key::Down | Key::Left | Key::Right | Key::VolumeUp | Key::VolumeDown => true,
        // In a text they delete and move; in a list they jump.
        Key::Rewind => keyboard.is_some() || !playing,
        Key::Forward => keyboard.is_none() && !playing,
        Key::Ok => keyboard.is_some_and(Keyboard::on_delete),
        _ => false,
    }
}

/// Something is over the page: a real keyboard does not type into it.
fn covered(bar: bool, dialog: bool, player: bool) -> bool {
    bar || dialog || player
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn nothing_is_typed_behind_the_player() {
        assert!(covered(false, false, true) && !covered(false, false, false));
    }

    #[test]
    fn only_two_accounts_or_more_are_asked_who_watches() {
        assert!(!asks_who(0) && !asks_who(1) && asks_who(2));
    }

    #[test]
    fn a_live_cable_is_not_told_to_choose_a_network() {
        let ethernet = |plugged| Some(net::Ethernet { plugged, connected: plugged, ip: Default::default() });
        let state = |plugged, active| net::State { ethernet: ethernet(plugged), wifi: None, active };
        assert!(on_cable(&state(true, None)) && on_cable(&state(true, Some(net::Link::Ethernet))));
        assert!(!on_cable(&state(false, None)) && !on_cable(&state(true, Some(net::Link::Wifi))));
    }

    #[test]
    fn a_question_names_nothing_left_from_another() {
        let film = Question { title: "Sintel".into(), ..Question::new(Ask::Unresume) };
        assert_eq!(film.name(), "Sintel");
        let account = fliks_core::api::Account { server: "s".into(), user: None, current: false };
        assert_eq!(Question { account: Some(account), ..Question::new(Ask::SignOut) }.name(), "");
    }

    #[test]
    fn a_page_opened_takes_the_keys_from_the_bar() {
        let (mut nav, mut bar) = (Nav::default(), Some(Section::Home));
        push_over(&mut nav, &mut bar, (), Transition::Forward);
        assert!(bar.is_none() && nav.top().is_some());
    }

    #[test]
    fn nothing_starts_before_what_was_closed_is_released() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (done, started) = std::sync::mpsc::channel();
        let mut closing = vec![std::thread::spawn(move || held.recv().unwrap())];
        assert!(unless_closing(&mut closing, (), move |()| done.send(()).unwrap()).is_none());
        assert!(started.recv_timeout(Duration::from_millis(50)).is_err());
        release.send(()).unwrap();
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(unless_closing(&mut Vec::new(), 1, |_| unreachable!()), Some(1), "at once with nothing left");
    }

    #[test]
    fn play_never_pauses() {
        assert_eq!(transport(Key::Play, Some(false)), None);
        assert_eq!(transport(Key::Play, Some(true)), Some(Key::PlayPause));
        assert_eq!(transport(Key::Pause, Some(true)), None);
        assert_eq!(transport(Key::Pause, Some(false)), Some(Key::PlayPause));
        assert_eq!(transport(Key::Stop, Some(false)), Some(Key::Stop));
    }

    #[test]
    fn a_held_arrow_of_a_tv_remote_is_held() {
        assert!(HELD > Duration::from_millis(125));
    }

    #[test]
    fn a_sign_in_waits_for_what_played_to_be_released() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (done, signed) = std::sync::mpsc::channel();
        let closing = std::thread::spawn(move || held.recv().unwrap());
        after_release(vec![closing], move || done.send(()).unwrap());
        assert!(signed.recv_timeout(Duration::from_millis(50)).is_err());
        release.send(()).unwrap();
        signed.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn ok_does_not_repeat() {
        let keyboard = Keyboard::new("", 0, true);
        assert!(!repeats(Key::Ok, None, false) && !repeats(Key::Ok, Some(&keyboard), false) && !repeats(Key::Back, None, false));
        assert!(repeats(Key::Down, None, true) && repeats(Key::Rewind, Some(&keyboard), false));
        assert!(repeats(Key::Forward, None, false) && !repeats(Key::Forward, None, true));
    }

    #[test]
    fn a_page_is_read_again_only_while_the_remote_rests() {
        let old = Instant::now().checked_sub(STALE);
        assert!(due(false, RESTING, Failure::None, None) && (old.is_none() || due(false, RESTING, Failure::None, old)));
        assert!(!due(true, RESTING, Failure::None, None) && !due(false, Duration::ZERO, Failure::None, None));
        assert!(!due(false, RESTING, Failure::Other, None) && !due(false, RESTING, Failure::None, Some(Instant::now())));
    }

    #[test]
    fn a_reset_is_asked_before_anything_is_signed_out() {
        let dir = std::env::temp_dir().join(format!("fliks-reset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Storage { data: dir.clone(), state: dir.join("state") };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let signed_in = |server: &str| {
            let file = dir.join("session.json");
            let tokens = r#"{"accessToken":"a","refreshToken":"r"}"#;
            std::fs::write(&file, format!(r#"{{"device_id":"d","server":"{server}","tokens":{tokens}}}"#)).unwrap();
            Client::open(file).unwrap()
        };
        // Whether the request was there when the server heard of the sign-out.
        let asked = dir.join("reset");
        let heard = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            let there = asked.exists();
            let _ = stream.read(&mut [0; 1024]);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
            there
        });
        assert!(factory_reset(&signed_in(&server), &storage, || true));
        assert!(heard.join().unwrap(), "a cut would leave a box signed out and not reset");

        // A restart refused takes the request back.
        assert!(!factory_reset(&signed_in("http://127.0.0.1:1"), &storage, || false));
        assert!(!dir.join("reset").exists());

        std::fs::write(&storage.state, "state=damaged\n").unwrap();
        assert!(factory_reset(&signed_in("http://127.0.0.1:1"), &storage, || panic!("the erasing restarts it")));
        assert!(dir.join("erase").exists() && !dir.join("reset").exists(), "a reset in memory erases nothing");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
