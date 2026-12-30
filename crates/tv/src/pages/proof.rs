//! An administrator's password, before what destroys the home's library.

use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use fliks_core::api::{Account, Client, Error};
use fliks_core::focus::Key;
use fliks_core::keyboard::{Event, Keyboard};
use fliks_system::hosting::{self, Own};
use fliks_system::updates::State;
use slint::{SharedString, Timer, TimerMode, VecModel};

use super::entry::{self, EntryHead};
use super::host::START;
use super::list::{Head, ListView};
use super::secret::Secret;
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::system::System;
use crate::{AppWindow, Note, Row, Screen, Title, draw};

const AGAIN: Duration = Duration::from_secs(3);
const WATCH: Duration = Duration::from_secs(30);

/// Since when this box has seen its server silent, whichever page was open.
static SILENT: Mutex<Option<Instant>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Looking,
    /// A server that is on does not answer yet.
    Waiting,
    Broken,
    /// The box cannot tell what it holds.
    Unknown,
    /// Installed but off: nothing can check a password.
    Off,
    NoAccount,
    /// Which of the administrators it knows.
    Pick,
    Name,
    Password,
    Checking,
}

#[derive(Debug, PartialEq)]
enum Server {
    /// No server, or no account yet: there is no password.
    Nothing,
    Off,
    Unknown,
    Silent,
    Updating,
    Answers,
}

/// What the box's own server can be asked now.
fn server(own: Option<&Own>, holds: bool, installing: bool, awaits: impl FnOnce() -> Result<bool, Error>) -> Server {
    match own {
        None if holds => Server::Unknown,
        None => Server::Nothing,
        Some(own) if !own.installed => Server::Nothing,
        Some(own) if !own.on => Server::Off,
        Some(_) => match awaits() {
            Ok(true) => Server::Nothing,
            Ok(false) => Server::Answers,
            Err(_) if installing => Server::Updating,
            Err(_) => Server::Silent,
        },
    }
}

/// A storage service that does not answer tells nothing of the server.
fn note(since: &mut Option<Instant>, found: &Server) {
    match found {
        Server::Silent => drop(since.get_or_insert_with(Instant::now)),
        Server::Unknown => {}
        _ => *since = None,
    }
}

fn probe(sys: &dyn System, client: &Client) -> (Server, Vec<String>, Option<Instant>) {
    let installing = sys.server_updates().read().state == State::Installing;
    let own = sys.own_server();
    let found = server(own.as_ref(), sys.holds_server(), installing, || client.awaits_admin(hosting::URL));
    let mut since = SILENT.lock().unwrap_or_else(PoisonError::into_inner);
    note(&mut since, &found);
    (found, admins(client.accounts()), *since)
}

/// Looks now and then with no page open: a server silent since the morning is broken when someone comes.
pub fn watch_server(sys: Arc<dyn System>, client: Arc<Client>) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(WATCH);
            // Looking starts the storage service, which a box that hosts nothing does not run.
            if sys.holds_server() {
                probe(sys.as_ref(), &client);
            } else {
                *SILENT.lock().unwrap_or_else(PoisonError::into_inner) = None;
            }
        }
    });
}

/// The administrators of the box's own server it already knows, the one signed in first. The server is never asked.
fn admins(accounts: Vec<Account>) -> Vec<String> {
    let mut own: Vec<_> = accounts.into_iter().filter(|a| a.server == hosting::URL).collect();
    own.sort_by_key(|a| !a.current);
    own.into_iter().filter_map(|a| a.user).filter(|u| u.admin).map(|u| u.name).collect()
}

/// Notes the first failure, and says whether it has lasted longer than a start may: a broken server must be removable.
fn broken(since: &mut Option<Instant>) -> bool {
    since.get_or_insert_with(Instant::now).elapsed() >= START
}

/// `then`, after an administrator's password unless its question was turned off.
pub fn proof_for(without_password: bool, then: Cmd) -> Cmd {
    if without_password { then } else { Cmd::Open(Box::new(ProofPage::new(then))) }
}

pub struct ProofPage {
    /// What the password allows, done once the page is gone.
    then: Option<Cmd>,
    /// Only a password the server checked passes: nothing is let through for a server that cannot answer.
    strict: bool,
    step: Step,
    admins: Vec<String>,
    name: String,
    keyboard: Keyboard,
    secret: Secret,
    /// Focus is on the button beside: "Other account", or "Continue" on a broken server.
    on_other: bool,
    /// Since when the server that is on has not answered.
    silent: Option<Instant>,
    /// Since the first password it could not check.
    failing: Option<Instant>,
    retry: Timer,
    note: Note,
    chars: Rc<VecModel<SharedString>>,
    cursor: Cursor<usize>,
    offset: f32,
    view: ListView,
}

/// The note for a password the server refused; `None` when it did not answer at all.
fn refusal(answer: &Result<bool, Error>) -> Option<Note> {
    match answer {
        Ok(true) => Some(Note::None),
        Ok(false) => Some(Note::NotAdmin),
        Err(Error::Status(400 | 401 | 403)) => Some(Note::ShareDenied),
        Err(Error::Status(429)) => Some(Note::TooMany),
        Err(_) => None,
    }
}

impl ProofPage {
    pub fn new(then: Cmd) -> Self {
        Self {
            then: Some(then),
            strict: false,
            step: Step::Looking,
            admins: Vec::new(),
            name: String::new(),
            keyboard: Keyboard::new("", 0, true),
            secret: Secret::new(false),
            on_other: false,
            silent: None,
            failing: None,
            retry: Timer::default(),
            note: Note::None,
            chars: Rc::default(),
            cursor: Cursor::default(),
            offset: 0.0,
            view: ListView::default(),
        }
    }

    pub fn strict(self) -> Self {
        Self { strict: true, ..self }
    }

    fn look(&mut self, cx: &mut Cx) {
        let (sys, client) = (cx.sys.clone(), cx.client.clone());
        cx.run(move || probe(sys.as_ref(), &client), |page: &mut Self, cx, (found, admins, since)| page.found(found, admins, since, cx));
    }

    fn again(&mut self, cx: &mut Cx) {
        cx.after(&self.retry, TimerMode::SingleShot, AGAIN, |page: &mut Self, cx| page.look(cx));
    }

    fn found(&mut self, found: Server, admins: Vec<String>, since: Option<Instant>, cx: &mut Cx) {
        if !matches!(self.step, Step::Looking | Step::Waiting | Step::Broken) {
            return;
        }
        match found {
            Server::Nothing if !self.strict => self.pass(cx),
            Server::Nothing => (self.step, self.note) = (Step::NoAccount, Note::NoAccount),
            Server::Off => (self.step, self.note) = (Step::Off, Note::ServerOff),
            Server::Unknown => (self.step, self.note) = (Step::Unknown, Note::Failed),
            // An update says it is at work: not broken, however long.
            Server::Updating => {
                self.silent = None;
                (self.step, self.note) = (Step::Waiting, Note::Updating);
                self.again(cx);
            }
            Server::Silent => {
                self.unanswered(since);
                // It may still come back: then it is asked, broken or not.
                self.again(cx);
            }
            Server::Answers => {
                self.answered(admins);
                if self.step == Step::Broken {
                    self.again(cx);
                }
            }
        }
    }

    fn wait(&mut self, broken: bool) {
        // The focus is on "Cancel" when "Continue" appears, and then stays where it was put.
        if self.step != Step::Broken {
            self.on_other = false;
        }
        (self.step, self.note) = if broken { (Step::Broken, Note::NotAnswering) } else { (Step::Waiting, Note::Starting) };
    }

    /// `since`: when the box first saw it silent, maybe long before this page.
    fn unanswered(&mut self, since: Option<Instant>) {
        self.silent = since;
        let broken = broken(&mut self.silent);
        self.wait(broken);
    }

    fn unchecked(&mut self) {
        let broken = broken(&mut self.failing);
        self.wait(broken);
    }

    fn answered(&mut self, admins: Vec<String>) {
        // One that answers all along and still cannot check stays broken: it has to be removable.
        if self.step != Step::Broken || self.silent.is_some() {
            self.silent = None;
            self.ask(admins);
        }
    }

    fn ask(&mut self, admins: Vec<String>) {
        self.admins = admins;
        match self.admins.as_slice() {
            _ if !self.name.is_empty() => self.ask_password(),
            [] => self.ask_name(),
            [one] => {
                self.name = one.clone();
                self.ask_password();
            }
            _ => self.pick(),
        }
        self.note = if self.failing.is_some() { Note::NotAnswering } else { Note::None };
    }

    fn pick(&mut self) {
        (self.step, self.note) = (Step::Pick, Note::None);
        // The last one is "Other account".
        self.cursor.set((0..=self.admins.len()).collect(), Vec::new());
        self.cursor.focus(&self.admins.iter().position(|n| *n == self.name).unwrap_or(0));
    }

    fn picked(&mut self, index: usize) {
        self.name = self.admins.get(index).cloned().unwrap_or_default();
        if self.name.is_empty() { self.ask_name() } else { self.ask_password() }
    }

    /// With one administrator known, the way to another is on its password page.
    fn offers_other(&self) -> bool {
        self.step == Step::Password && self.admins.len() == 1 && self.admins[0] == self.name
    }

    fn ask_name(&mut self) {
        self.step = Step::Name;
        (self.secret.on_reveal, self.on_other) = (false, false);
        self.keyboard = Keyboard::new(&self.name, 0, true);
    }

    fn ask_password(&mut self) {
        (self.step, self.on_other) = (Step::Password, false);
        self.keyboard = Keyboard::new("", 0, true);
    }

    fn pass(&mut self, cx: &mut Cx) {
        cx.cmds.push(Cmd::Back);
        cx.cmds.extend(self.then.take());
    }

    fn check(&mut self, cx: &mut Cx) {
        self.step = Step::Checking;
        self.note = Note::Connecting;
        self.secret.on_reveal = false;
        // Taken out of the field: kept nowhere once sent.
        let password = std::mem::replace(&mut self.keyboard, Keyboard::new("", 0, true)).text;
        let (client, name) = (cx.client.clone(), self.name.clone());
        cx.run(
            move || client.proves_admin(hosting::URL, &name, &password),
            |page: &mut Self, cx, answer: Result<bool, Error>| match refusal(&answer) {
                Some(Note::None) => page.pass(cx),
                Some(note) => {
                    page.failing = None;
                    page.ask_password();
                    page.note = note;
                }
                // It had answered: a failure never lets through by itself.
                None => {
                    page.unchecked();
                    page.again(cx);
                }
            },
        );
    }
}

impl Page for ProofPage {
    fn screen(&self) -> Screen {
        if self.step == Step::Pick { Screen::List } else { Screen::Entry }
    }

    fn load(&mut self, cx: &mut Cx) {
        self.look(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match (self.step, key) {
            (Step::Password | Step::Name, Key::Back) if self.admins.len() > 1 => self.pick(),
            (Step::Password, Key::Back) => self.ask_name(),
            (_, Key::Back) => cx.cmds.push(Cmd::Back),
            (Step::Pick, Key::Ok) => {
                let index = self.cursor.current().copied().unwrap_or_default();
                self.picked(index);
            }
            (Step::Pick, _) => {
                self.cursor.press(key);
            }
            // "Cancel", with "Continue" beside it.
            (Step::Broken, Key::Left | Key::Right) if !self.strict => self.on_other = key == Key::Right,
            (Step::Broken, Key::Ok) if !self.strict && self.on_other => self.pass(cx),
            (Step::Broken, Key::Ok) if !self.strict => cx.cmds.push(Cmd::Back),
            (Step::Broken | Step::Unknown, Key::Ok) => {
                (self.step, self.note, self.silent, self.failing) = (Step::Looking, Note::Connecting, None, None);
                self.look(cx);
            }
            // The only button left is "Cancel".
            (Step::Looking | Step::Waiting | Step::Off | Step::NoAccount | Step::Checking, Key::Ok) => cx.cmds.push(Cmd::Back),
            (Step::Looking | Step::Waiting | Step::Broken | Step::Unknown, _) => {}
            (Step::Off | Step::NoAccount | Step::Checking, _) => {}
            (Step::Password, Key::Left) if self.secret.on_reveal && self.offers_other() => {
                (self.secret.on_reveal, self.on_other) = (false, true);
            }
            (Step::Password, Key::Right | Key::Down) if self.on_other => {
                (self.secret.on_reveal, self.on_other) = (key == Key::Right, false);
            }
            (Step::Password, Key::Ok) if self.on_other => {
                self.name.clear();
                self.ask_name();
            }
            (Step::Password, _) if self.on_other => {}
            (Step::Password, _) if self.secret.key(key, self.keyboard.row() == 0) => {}
            _ => {
                let event = self.keyboard.press(key);
                self.text_event(event, cx);
            }
        }
    }

    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        let typing = matches!(self.step, Step::Name | Step::Password);
        (typing && !self.secret.on_reveal && !self.on_other).then_some(&mut self.keyboard)
    }

    fn text_event(&mut self, event: Event, cx: &mut Cx) {
        match event {
            Event::Submit if self.step == Step::Name && !self.keyboard.text.trim().is_empty() => {
                self.name = self.keyboard.text.trim().into();
                self.ask_password();
            }
            Event::Submit if self.step == Step::Password && !self.keyboard.text.is_empty() => self.check(cx),
            Event::Changed => {
                (self.note, self.secret.hide) = (Note::None, false);
                cx.after(&self.secret.timer, TimerMode::SingleShot, Duration::from_secs(1), |page: &mut Self, _| {
                    page.secret.hide = true;
                });
            }
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        if self.step == Step::Pick {
            let named = |name: &String| Row { text: name.as_str().into(), ..row() };
            let other = Row { title: Title::OtherAccount, ..row() };
            let rows = self.admins.iter().map(named).chain([other]).collect();
            let mut sheet = Sheet::new(ListView::WIDTH);
            let focus = self.cursor.current().copied().filter(|_| cx.focused);
            sheet.list(rows, focus, 6, &mut self.offset);
            return self.view.draw(window, Head { title: Title::AdminName, ..Head::default() }, sheet);
        }
        let typing = matches!(self.step, Step::Name | Step::Password);
        let on_field = cx.focused && !self.secret.on_reveal && !self.on_other;
        draw::keyboard(window, &self.chars, &self.keyboard, on_field);
        let secret = self.secret.draw(window, &self.keyboard.text, self.step == Step::Password);
        let anyway = self.step == Step::Broken && !self.strict;
        let title = match self.step {
            Step::Name => Title::AdminName,
            Step::Password => Title::PasswordOf,
            _ => Title::Server,
        };
        let submit = match self.step {
            Step::Name | Step::Password => 0,
            Step::Broken if !self.strict => 3,
            Step::Broken | Step::Unknown => 4,
            _ => 3,
        };
        let head = EntryHead {
            title,
            name: &self.name,
            note: self.note,
            typing,
            secret,
            submit,
            other: self.offers_other(),
            other_focused: self.on_other,
            anyway,
            anyway_focused: anyway && self.on_other,
        };
        entry::draw_head(window, head);
    }
}

#[cfg(test)]
mod tests {
    use fliks_core::api::User;

    use super::*;

    #[test]
    fn only_a_server_that_does_not_answer_lets_a_bad_password_through() {
        assert_eq!(refusal(&Ok(true)), Some(Note::None));
        assert_eq!(refusal(&Ok(false)), Some(Note::NotAdmin));
        assert_eq!(refusal(&Err(Error::Status(401))), Some(Note::ShareDenied));
        assert_eq!(refusal(&Err(Error::Status(429))), Some(Note::TooMany));
        assert_eq!(refusal(&Err(Error::Status(502))), None);
        assert_eq!(refusal(&Err(Error::Offline("refused".into()))), None);
    }

    #[test]
    fn a_password_turned_off_is_not_asked_before_the_four_actions() {
        for then in [Cmd::Proven, Cmd::Reset] {
            assert!(!matches!(proof_for(true, then), Cmd::Open(_)));
        }
        assert!(matches!(proof_for(false, Cmd::Reset), Cmd::Open(_)));
    }

    #[test]
    fn a_server_that_is_on_and_silent_is_waited_for() {
        let own = |installed, on| Own { installed, on, ..Own::default() };
        let silent = || Err(Error::Offline("refused".into()));
        let found = |own: Own, installing, awaits| server(Some(&own), true, installing, || awaits);
        assert_eq!(found(own(true, true), false, silent()), Server::Silent);
        assert_eq!(found(own(true, true), false, Err(Error::Status(503))), Server::Silent);
        assert_eq!(found(own(true, true), true, silent()), Server::Updating);
        assert_eq!(found(own(true, true), false, Ok(false)), Server::Answers, "then the password is asked");
        assert_eq!(found(own(true, true), false, Ok(true)), Server::Nothing, "no account yet");
        assert_eq!(found(own(true, false), false, Ok(false)), Server::Off);
        assert_eq!(found(own(false, false), false, silent()), Server::Nothing);
        assert_eq!(server(None, true, false, silent), Server::Unknown, "the storage service does not answer");
        assert_eq!(server(None, false, false, silent), Server::Nothing);
    }

    #[test]
    fn only_minutes_of_silence_make_a_server_broken() {
        let mut since = None;
        assert!(!broken(&mut since) && !broken(&mut since));
        since = Instant::now().checked_sub(START);
        assert!(broken(&mut since), "a broken server is still removable");
    }

    #[test]
    fn the_silence_counts_from_when_the_box_saw_it() {
        let mut since = None;
        note(&mut since, &Server::Silent);
        let first = since;
        note(&mut since, &Server::Silent);
        note(&mut since, &Server::Unknown);
        assert!(first.is_some() && since == first, "not counted anew at each look");
        note(&mut since, &Server::Answers);
        assert_eq!(since, None);
        let mut page = ProofPage::new(Cmd::Reset);
        page.unanswered(Instant::now().checked_sub(START));
        assert_eq!(page.step, Step::Broken, "\"Continue\" at once");
    }

    #[test]
    fn an_answer_ends_the_wait_and_only_lasting_failures_break_it() {
        let mut page = ProofPage::new(Cmd::Reset);
        let known = || vec!["Zoe".into()];
        (page.step, page.silent) = (Step::Broken, Instant::now().checked_sub(START));
        page.answered(known());
        assert!(page.step == Step::Password && page.silent.is_none());
        page.unchecked();
        assert_eq!(page.step, Step::Waiting, "one failed check offers no \"Continue\"");
        page.answered(known());
        assert_eq!(page.step, Step::Password);
        // It answers all along and cannot check for that long.
        page.failing = Instant::now().checked_sub(START);
        page.unchecked();
        page.answered(known());
        assert_eq!(page.step, Step::Broken);
    }

    #[test]
    fn the_administrators_known_here_are_offered_the_one_signed_in_first() {
        let account = |server: &str, name: &str, admin, current| Account {
            server: server.into(),
            user: Some(User { name: name.into(), admin, ..User::default() }),
            current,
        };
        let known = vec![
            account(hosting::URL, "Anne", true, false),
            account(hosting::URL, "Bob", false, false),
            account("http://elsewhere", "Cleo", true, false),
            account(hosting::URL, "Zoe", true, true),
        ];
        assert_eq!(admins(known), ["Zoe", "Anne"]);
    }
}
