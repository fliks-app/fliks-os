//! Fliks server client: one session in use, those of the other accounts kept aside, one refresh at a time,
//! one replay after a 401.

use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::ResponseExt;
use ureq::config::Config;
use ureq::http::{Request, Response, Uri};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

const KINDS: &str = "movie,series,album,book,podcast";
pub const VIDEOS: &str = "movie,series";
pub const MUSIC: &str = "album";

#[derive(Debug)]
pub enum Error {
    /// No answer: the session is kept.
    Offline(String),
    /// The server refused the session: it is gone.
    SignedOut,
    Status(u16),
    Decode(String),
    /// Something else answered in the server's place.
    NotTheServer,
}

impl Error {
    /// The server is away, starting, busy or without its database: asking again later may work.
    pub fn passes(&self) -> bool {
        // 520 to 530: a proxy in front of a server that is off.
        matches!(self, Self::Offline(_) | Self::NotTheServer | Self::Status(429 | 500 | 502..=504 | 520..=530))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// No `Debug`: it holds the tokens.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Session {
    #[serde(default)]
    device_id: String,
    /// The account in use.
    server: Option<String>,
    tokens: Option<Tokens>,
    #[serde(default)]
    user: Option<User>,
    #[serde(default)]
    others: Vec<Other>,
    /// Counts the changes of account.
    #[serde(skip)]
    turn: u64,
    /// What a newer version wrote: a returned update must not lose it.
    #[serde(flatten)]
    newer: serde_json::Map<String, Value>,
}

/// The session of an account not in use. No `Debug`: it holds the tokens.
#[derive(Clone, Serialize, Deserialize)]
struct Other {
    server: String,
    tokens: Tokens,
    user: Option<User>,
}

/// Who a session belongs to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub id: i64,
    #[serde(rename = "username")]
    pub name: String,
    pub avatar: Option<String>,
    #[serde(rename = "isAdmin", default)]
    pub admin: bool,
    #[serde(rename = "hideSpoilers", default)]
    pub hide_spoilers: bool,
    #[serde(rename = "spoilerHideStills", default = "on")]
    pub spoiler_hide_stills: bool,
    #[serde(rename = "spoilerHideOverviews", default = "on")]
    pub spoiler_hide_overviews: bool,
    #[serde(rename = "spoilerHideTitles", default = "on")]
    pub spoiler_hide_titles: bool,
    /// Absent on a server without layouts; `null` when each device keeps its own.
    #[serde(rename = "homeLayout", default, deserialize_with = "told", skip_serializing_if = "Option::is_none")]
    pub home_layout: Option<Option<Vec<ZoneEntry>>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ZoneEntry {
    pub key: String,
    pub visible: bool,
}

/// Tells a `null` that was sent from a field that was not.
fn told<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::deserialize(d).map(Some)
}

fn on() -> bool {
    true
}

/// An account signed in on this device.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub server: String,
    /// `None` until the server has told.
    pub user: Option<User>,
    pub current: bool,
}

impl Session {
    /// What this version can read of a file it cannot read whole, one account at a time.
    fn salvaged(bytes: &[u8]) -> Self {
        fn part<T: DeserializeOwned>(value: &Value) -> Option<T> {
            T::deserialize(value).ok()
        }
        let Ok(Value::Object(mut file)) = serde_json::from_slice(bytes) else { return Self::default() };
        let mut take = |key| file.remove(key).unwrap_or_default();
        let other = |o: &Value| Some(Other { server: part(&o["server"])?, tokens: part(&o["tokens"])?, user: part(&o["user"]) });
        Self {
            device_id: part(&take("device_id")).unwrap_or_default(),
            server: part(&take("server")),
            tokens: part(&take("tokens")),
            user: part(&take("user")),
            others: take("others").as_array().into_iter().flatten().filter_map(other).collect(),
            turn: 0,
            newer: file,
        }
    }

    /// The account in use, if any, goes with the others.
    fn park(&mut self) {
        self.turn += 1;
        let user = self.user.take();
        if let (Some(server), Some(tokens)) = (self.server.clone(), self.tokens.take()) {
            self.others.push(Other { server, tokens, user });
        }
    }

    /// The same server at another address: its accounts follow, and nothing else changes.
    fn moved(&mut self, old: &str, new: &str) {
        let others = self.others.iter_mut().map(|o| &mut o.server);
        for server in self.server.iter_mut().chain(others).filter(|s| *s == old) {
            *server = new.into();
        }
    }

    fn position(&self, account: &Account) -> Option<usize> {
        let id = |user: &Option<User>| user.as_ref().map(|u| u.id);
        self.others.iter().position(|o| o.server == account.server && id(&o.user) == id(&account.user))
    }

    /// The outcome of a refresh, wherever its account is by now. A sign-out during the refresh wins.
    fn renew(&mut self, old: &Tokens, next: Option<Tokens>) {
        if self.tokens.as_ref() == Some(old) {
            self.user = self.user.take().filter(|_| next.is_some());
            self.tokens = next;
        } else if let Some(at) = self.others.iter().position(|o| o.tokens == *old) {
            match next {
                Some(next) => self.others[at].tokens = next,
                None => drop(self.others.remove(at)),
            }
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tokens {
    access_token: String,
    refresh_token: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pairing {
    pub pairing_id: String,
    pub code: String,
    pub expires_in: u64,
}

pub enum PairingStatus {
    Pending,
    Approved(Approval),
    /// Denied, expired or unknown to the server: ask for a new code.
    Over,
}

/// A session just handed out, stored nowhere: dropped before `sign_in`, it is signed out.
/// No `Debug`: it holds the tokens.
pub struct Approval {
    identity: Identity,
    agent: ureq::Agent,
    session: Option<(String, Tokens)>,
}

impl Drop for Approval {
    fn drop(&mut self) {
        if let Some((server, tokens)) = self.session.take() {
            log_out(self.identity, &self.agent, server, tokens);
        }
    }
}

/// A name, what it answered, and when; no time once that answer is doubted.
type Answer = (String, Option<Ipv4Addr>, Option<Instant>);

/// `.local` names, which the system does not know: asked of `fliks-find`.
#[derive(Debug)]
struct Local {
    ask: fn(&str) -> Option<Ipv4Addr>,
    /// The last answer: a page opens many connections at once, which wait for one question.
    kept: Mutex<Option<Answer>>,
}

impl Local {
    fn new(ask: fn(&str) -> Option<Ipv4Addr>) -> Arc<Self> {
        Arc::new(Self { ask, kept: Mutex::default() })
    }

    fn address(&self, host: &str) -> Option<Ipv4Addr> {
        if !host.to_ascii_lowercase().ends_with(".local") {
            return None;
        }
        let mut kept = lock(&self.kept);
        let known = kept.as_ref().filter(|(name, ..)| name == host);
        if let Some(&(_, address, Some(at))) = known
            // No answer is asked again sooner: a server just turned on.
            && at.elapsed() < Duration::from_secs(if address.is_some() { 60 } else { 5 })
        {
            return address;
        }
        // One lost answer does not take away an address that is known.
        let address = (self.ask)(host).or(known.and_then(|k| k.1));
        *kept = Some((host.into(), address, Some(Instant::now())));
        address
    }

    /// A connection failed: the address may have changed, so the next request asks.
    fn doubt(&self) {
        if let Some(kept) = lock(&self.kept).as_mut() {
            kept.2 = None;
        }
    }

    /// The server as a program that looks names up itself can open it; `https` stays by name, as its certificate is.
    fn numbered(&self, server: String) -> String {
        let host = server.strip_prefix("http://").and_then(|rest| rest.split([':', '/']).next());
        match host.and_then(|host| Some((host, self.address(host)?))) {
            Some((host, address)) => server.replacen(host, &address.to_string(), 1),
            None => server,
        }
    }
}

#[derive(Debug)]
struct Names(Arc<Local>, DefaultResolver);

impl Resolver for Names {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> std::result::Result<ResolvedSocketAddrs, ureq::Error> {
        let Some(address) = uri.host().and_then(|host| self.0.address(host)) else { return self.1.resolve(uri, config, timeout) };
        let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("https") { 443 } else { 80 });
        let mut found = self.empty();
        found.push(SocketAddr::new(address.into(), port));
        Ok(found)
    }
}

fn agent(local: Arc<Local>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(20)))
        // Pictures and the home page's calls run at once; a closed idle connection is seen before use.
        .max_idle_connections_per_host(8)
        .max_idle_age(Duration::from_secs(60))
        .http_status_as_error(false)
        .build();
    ureq::Agent::with_parts(config, DefaultConnector::default(), Names(local, DefaultResolver::default()))
}

/// What an app tells the server of itself.
#[derive(Clone, Copy, Debug)]
pub struct Identity {
    /// `X-Fliks-Client` is `<platform>/<version>`; the server lists `fliks-tv` as a box.
    pub platform: &'static str,
    pub version: &'static str,
    pub system: &'static str,
    pub form_factor: &'static str,
}

/// The box's.
pub const BOX: Identity = Identity { platform: "fliks-tv", version: env!("CARGO_PKG_VERSION"), system: "Fliks OS", form_factor: "tv" };

pub struct Client {
    identity: Identity,
    agent: ureq::Agent,
    local: Arc<Local>,
    file: PathBuf,
    session: Mutex<Session>,
    refreshing: Mutex<()>,
    /// One read-modify-write of the session file at a time.
    writing: Mutex<()>,
    /// The name other devices command this one by, once registered.
    target: Mutex<Option<String>>,
    /// How many times a server gave a target.
    registrations: std::sync::atomic::AtomicU64,
    /// The session turn whose server knows nothing of boxes.
    refused: Mutex<Option<u64>>,
    /// The session turn whose server knows nothing of the video queue.
    no_queue: Mutex<Option<u64>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Client {
    /// As the box.
    pub fn open(file: PathBuf) -> io::Result<Self> {
        Self::open_as(file, BOX)
    }

    pub fn open_as(file: PathBuf, identity: Identity) -> io::Result<Self> {
        let mut damaged = false;
        let mut session: Session = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                damaged = true;
                eprintln!("<3>sign-ins not read whole, a copy kept: {e}");
                if let Err(e) = copy_aside(&file, &bytes) {
                    eprintln!("<3>no copy of the sign-ins: {e}");
                }
                Session::salvaged(&bytes)
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Session::default(),
            // A card that cannot give the file back must not keep the app from starting.
            Err(e) => {
                eprintln!("<3>sign-ins unreadable, set aside: {e}");
                let _ = fs::rename(&file, file.with_extension("bad"));
                Session::default()
            }
        };
        if session.device_id.is_empty() {
            session.device_id = uuid()?;
            // A full card must not keep the app from starting.
            if let Err(e) = save(&file, &session) {
                eprintln!("<3>session not saved: {e}");
            }
        }
        let local = Local::new(fliks_files::resolve_local);
        let client = Self {
            identity,
            agent: agent(local.clone()),
            local,
            file,
            session: Mutex::new(session),
            refreshing: Mutex::new(()),
            writing: Mutex::new(()),
            target: Mutex::new(None),
            registrations: Default::default(),
            refused: Mutex::new(None),
            no_queue: Mutex::new(None),
        };
        // Written whole at once: the next reader finds a sound file and takes no new copy.
        if damaged && let Err(e) = client.update(|_| {}) {
            eprintln!("<3>sign-ins not saved: {e:?}");
        }
        Ok(client)
    }

    /// `server`, for the player, which looks names up itself.
    pub fn player_server(&self) -> Option<String> {
        self.server().map(|server| self.local.numbered(server))
    }

    /// The `Host` the player sends when `player_server` holds an address: a proxy may sort by name.
    pub fn player_host(&self) -> Option<String> {
        let server = self.server()?;
        let name = server.strip_prefix("http://")?.split('/').next()?;
        (self.local.numbered(server.clone()) != server).then(|| name.into())
    }

    pub fn server(&self) -> Option<String> {
        lock(&self.session).server.clone()
    }

    /// The copy of a sign-in file that could not be read holds tokens: gone at the next sign-in or sign-out.
    fn forget_copy(&self) {
        let _ = fs::remove_file(self.file.with_extension("bad"));
    }

    pub(crate) fn refused(&self) -> Option<u64> {
        *lock(&self.refused)
    }

    pub(crate) fn refuse(&self, turn: u64) {
        *lock(&self.refused) = Some(turn);
    }

    /// False once a server refused to make one: nothing of the queue is offered then.
    pub fn has_queue(&self) -> bool {
        *lock(&self.no_queue) != Some(self.turn())
    }

    /// The server is back or shows a queue: it may have been updated since it refused one.
    pub fn accept_queue(&self) {
        *lock(&self.no_queue) = None;
    }

    pub(crate) fn refuse_queue(&self, turn: u64) {
        *lock(&self.no_queue) = Some(turn);
    }

    pub(crate) fn device_id(&self) -> String {
        lock(&self.session).device_id.clone()
    }

    pub fn target(&self) -> Option<String> {
        lock(&self.target).clone()
    }

    pub(crate) fn registrations(&self) -> u64 {
        self.registrations.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn set_target(&self, target: Option<String>) {
        self.registrations.fetch_add(target.is_some().into(), std::sync::atomic::Ordering::Relaxed);
        *lock(&self.target) = target;
    }

    pub fn signed_in(&self) -> bool {
        let s = lock(&self.session);
        s.server.is_some() && s.tokens.is_some()
    }

    /// The update fetcher shares the session file: rotated tokens used twice end the session.
    /// `lock` guards a read-modify-write and is never held over the network; `refresh` is.
    fn lock_file(&self, extension: &str) -> Result<Option<fs::File>> {
        // Elsewhere no other process has the file, and not every target can lock one.
        if !cfg!(target_os = "linux") {
            return Ok(None);
        }
        let lock = fs::File::options().write(true).create(true).truncate(false).mode(0o600).open(self.file.with_extension(extension));
        lock.and_then(|f| f.lock().map(|()| Some(f))).map_err(|e| Error::Offline(e.to_string()))
    }

    /// The session file, for this thread alone.
    fn lock_session(&self) -> Result<(MutexGuard<'_, ()>, Option<fs::File>)> {
        Ok((lock(&self.writing), self.lock_file("lock")?))
    }

    /// Under [`Client::lock_session`], or it could take a change not yet in use.
    fn reload(&self) {
        let mut session = lock(&self.session);
        if let Some(stored) = fs::read(&self.file).ok().and_then(|b| serde_json::from_slice::<Session>(&b).ok()) {
            *session = Session { turn: session.turn, ..stored };
        }
    }

    fn update(&self, change: impl FnOnce(&mut Session)) -> Result<()> {
        let _file = self.lock_session()?;
        self.reload();
        // Saved before it is used, and outside the mutex: the UI thread takes it at every frame.
        let mut next = lock(&self.session).clone();
        change(&mut next);
        save(&self.file, &next).map_err(|e| Error::Offline(e.to_string()))?;
        *lock(&self.session) = next;
        Ok(())
    }

    pub fn identity(&self) -> Identity {
        self.identity
    }

    // ---- server ----

    /// Keeps the server `find` gave; nobody is signed in yet on another one than before.
    pub fn use_server(&self, server: String) -> Result<()> {
        self.update(|s| {
            if s.server.as_ref() != Some(&server) {
                s.park();
            }
            s.server = Some(server);
        })
    }

    /// The server behind a typed address, at the address it answers on. Stores nothing.
    pub fn find(&self, typed: &str) -> Result<String> {
        let mut last = Error::Status(404);
        for base in candidates(typed) {
            match self.probe(&base) {
                Ok(server) => return Ok(server),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn probe(&self, base: &str) -> Result<String> {
        const PATH: &str = "/api/auth/branding";
        let mut res = self.send("GET", &format!("{base}{PATH}"), &[], None)?;
        let landed = res.get_uri().clone();
        let branding: Value = read(&mut res)?;
        if branding.get("seasonal").is_none() {
            return Err(Error::Decode("not a Fliks server".into()));
        }
        if base.to_ascii_lowercase().starts_with("https:") && landed.scheme_str() == Some("http") {
            return Err(Error::Decode("sent back to http".into()));
        }
        Ok(origin(&landed, PATH).unwrap_or_else(|| base.into()))
    }

    /// Moves a public server saved over http to https, once Fliks answers there; never back.
    /// Gives the old and the new address.
    pub fn secure(&self) -> Option<(String, String)> {
        let old = self.server()?;
        let new = https_for(&old)?;
        if self.probe(&new).ok()? != new {
            return None;
        }
        self.update(|s| s.moved(&old, &new)).ok()?;
        Some((old, new))
    }

    // ---- accounts ----

    /// Everyone signed in on this device, by name.
    pub fn accounts(&self) -> Vec<Account> {
        let s = lock(&self.session);
        let others = s.others.iter().map(|o| Account { server: o.server.clone(), user: o.user.clone(), current: false });
        let mut all: Vec<_> = others.collect();
        if let (Some(server), Some(_)) = (&s.server, &s.tokens) {
            all.push(Account { server: server.clone(), user: s.user.clone(), current: true });
        }
        all.sort_by_cached_key(|a| (a.user.as_ref().map(|u| (u.name.to_lowercase(), u.id)), a.server.clone()));
        all
    }

    /// Who is signed in, as last told.
    pub fn user(&self) -> Option<User> {
        lock(&self.session).user.clone()
    }

    /// Asks the server who is signed in. An older session of the same account ends.
    pub fn identify(&self) -> Result<User> {
        let turn = lock(&self.session).turn;
        let user: User = self.get("/api/auth/me")?;
        if self.user().as_ref() == Some(&user) {
            return Ok(user);
        }
        let mut older = None;
        self.update(|s| {
            if s.turn == turn && s.tokens.is_some() {
                s.user = Some(user.clone());
                let same = Account { server: s.server.clone().unwrap_or_default(), user: s.user.clone(), current: false };
                older = s.position(&same).map(|at| s.others.remove(at));
            }
        })?;
        if let Some(older) = older {
            log_out(self.identity, &self.agent, older.server, older.tokens);
        }
        Ok(user)
    }

    /// The layout of `user` as this device has it until the server tells it again.
    pub fn keep_home_layout(&self, turn: u64, user: i64, layout: Option<Option<Vec<ZoneEntry>>>) -> Result<()> {
        self.update(|s| {
            let same = s.turn == turn;
            if let Some(me) = s.user.as_mut().filter(|me| same && me.id == user) {
                me.home_layout = layout;
            }
        })
    }

    /// The requests of the account left behind fail rather than go on as this one.
    pub fn switch_to(&self, account: &Account) -> Result<()> {
        self.update(|s| {
            if let Some(at) = s.position(account).filter(|_| !account.current) {
                let next = s.others.remove(at);
                s.park();
                (s.server, s.tokens, s.user) = (Some(next.server), Some(next.tokens), next.user);
            }
        })
    }

    /// Ends the session of `account`, by default the one in use.
    pub fn sign_out(&self, account: Option<&Account>) -> Result<()> {
        let mut gone = None;
        let saved = self.update(|s| {
            gone = match account.filter(|a| !a.current) {
                Some(account) => s.position(account).map(|at| s.others.remove(at)).map(|o| (o.server, o.tokens)),
                None => {
                    s.user = None;
                    s.server.clone().zip(s.tokens.take())
                }
            };
        });
        self.forget_copy();
        // Not saved, it is still in use here: its session stays open.
        if let (Ok(()), Some((server, tokens))) = (&saved, gone) {
            log_out(self.identity, &self.agent, server, tokens);
        }
        saved
    }

    /// That server is no more: its accounts leave this device, and nobody is asked.
    pub fn leave(&self, server: &str) -> Result<()> {
        self.update(|s| {
            s.others.retain(|o| o.server != server);
            if s.server.as_deref() == Some(server) {
                (s.server, s.tokens, s.user) = (None, None, None);
            }
        })
    }

    /// Ends every session on this device, waiting for the server at most `limit`.
    pub fn sign_out_all(&self, limit: Duration) {
        let mut gone = Vec::new();
        let _ = self.update(|s| {
            s.park();
            gone = std::mem::take(&mut s.others);
        });
        self.forget_copy();
        let (done, wait) = std::sync::mpsc::channel::<()>();
        for Other { server, tokens, .. } in gone {
            let (who, agent, done) = (self.identity, self.agent.clone(), done.clone());
            std::thread::spawn(move || {
                let body = json!({"refreshToken": tokens.refresh_token});
                let _ = send(who, &agent, "POST", &format!("{server}/api/auth/logout"), &[], Some(&body));
                drop(done);
            });
        }
        drop(done);
        // Ends as soon as the last sender is gone.
        let _ = wait.recv_timeout(limit);
    }

    // ---- sign-in ----

    /// Whether this server has no account yet; an error while it starts.
    pub fn awaits_admin(&self, server: &str) -> Result<bool> {
        let answer: Value = read(&mut self.send("GET", &format!("{server}/api/auth/setup"), &[], None)?)?;
        answer["required"].as_bool().ok_or_else(|| Error::Decode("no setup state".into()))
    }

    /// Whether these are an administrator's, by the server's own sign-in; the session it opens is closed at once.
    pub fn proves_admin(&self, server: &str, username: &str, password: &str) -> Result<bool> {
        let body = json!({"username": username, "password": password});
        let res = self.send("POST", &format!("{server}/api/auth/login"), &[], Some(&body))?;
        let answer: Value = read(&mut from_server(res)?)?;
        if let Some(token) = answer["refreshToken"].as_str() {
            let _ = self.send("POST", &format!("{server}/api/auth/logout"), &[], Some(&json!({"refreshToken": token})));
        }
        Ok(answer["user"]["isAdmin"].as_bool() == Some(true))
    }

    pub fn pairing_request(&self, device_name: &str) -> Result<Pairing> {
        self.pairing_request_on(&self.server().ok_or(Error::SignedOut)?, device_name)
    }

    pub fn pairing_request_on(&self, server: &str, device_name: &str) -> Result<Pairing> {
        let id = lock(&self.session).device_id.clone();
        let headers = [("X-Device-Id", id.as_str()), ("X-Fliks-Pairing-Code", "1")];
        let body = json!({"deviceName": device_name, "systemName": self.identity.system});
        let res = self.send("POST", &format!("{server}/api/auth/pairing/request"), &headers, Some(&body))?;
        read(&mut from_server(res)?)
    }

    pub fn pairing_status(&self, pairing_id: &str) -> Result<PairingStatus> {
        self.pairing_status_on(&self.server().ok_or(Error::SignedOut)?, pairing_id)
    }

    /// Stores nothing: an approval is given to `sign_in`.
    pub fn pairing_status_on(&self, server: &str, pairing_id: &str) -> Result<PairingStatus> {
        let id = lock(&self.session).device_id.clone();
        let url = format!("{server}/api/auth/pairing/status?pairingId={pairing_id}");
        let res = self.send("GET", &url, &[("X-Device-Id", &id)], None)?;
        let answer: Value = match read(&mut from_server(res)?) {
            Err(Error::Status(404)) => return Ok(PairingStatus::Over),
            other => other?,
        };
        match answer["status"].as_str() {
            Some("pending") => Ok(PairingStatus::Pending),
            Some("approved") => {
                let Ok(tokens) = serde_json::from_value::<Tokens>(answer) else { return Ok(PairingStatus::Over) };
                Ok(PairingStatus::Approved(Approval {
                    identity: self.identity,
                    agent: self.agent.clone(),
                    session: Some((server.into(), tokens)),
                }))
            }
            _ => Ok(PairingStatus::Over),
        }
    }

    /// Puts the approved account in use; who was signed in stays on the device.
    pub fn sign_in(&self, mut approval: Approval) -> Result<()> {
        let Some((server, tokens)) = approval.session.clone() else { return Ok(()) };
        let saved = self.update(|s| {
            s.park();
            s.server = Some(server);
            s.tokens = Some(tokens);
        });
        self.forget_copy();
        saved?;
        // Kept: dropping the approval no longer signs it out.
        approval.session = None;
        // Asked again later if it fails.
        let _ = self.identify();
        Ok(())
    }

    /// `used` is the access token the server just refused.
    fn refresh(&self, used: &str) -> Result<()> {
        let _one = lock(&self.refreshing);
        let _others = self.lock_file("refresh")?;
        let file = self.lock_session()?;
        self.reload();
        drop(file);
        let (server, tokens) = {
            let s = lock(&self.session);
            s.server.clone().zip(s.tokens.clone()).ok_or(Error::SignedOut)?
        };
        if tokens.access_token != used {
            return Ok(());
        }
        // Whatever took the server's place gets no refresh token, and cannot end the session.
        self.probe(&server).map_err(|e| if e.passes() { e } else { Error::Offline("not a Fliks server".into()) })?;
        // The server gives the next token once: a card that cannot take it must not ask.
        self.update(|_| ())?;
        let body = json!({"refreshToken": tokens.refresh_token});
        let answer = read::<Tokens>(&mut self.send("POST", &format!("{server}/api/auth/refresh"), &[], Some(&body))?);
        let next = match answer {
            Ok(next) => Some(next),
            // A 403 is as often a proxy's: it costs no saved account.
            Err(Error::Status(401)) => None,
            Err(e) => return Err(e),
        };
        let signed_out = next.is_none();
        self.update(|s| s.renew(&tokens, next))?;
        if signed_out { Err(Error::SignedOut) } else { Ok(()) }
    }

    // ---- requests ----

    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.get_as(self.turn(), path)
    }

    /// Fails once `turn` is over.
    pub(crate) fn get_as<T: DeserializeOwned>(&self, turn: u64, path: &str) -> Result<T> {
        read(&mut self.authed(turn, "GET", path, None)?)
    }

    /// `get` as an app that only knows these `kinds`: the server's limits and counts are then about them alone.
    pub fn get_of<T: DeserializeOwned>(&self, kinds: &str, path: &str) -> Result<T> {
        read(&mut self.authed_for(kinds, self.turn(), "GET", path, None)?)
    }

    pub fn call(&self, method: &str, path: &str, body: &Value) -> Result<()> {
        check(&self.authed(self.turn(), method, path, Some(body))?)
    }

    pub(crate) fn post<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<T> {
        read(&mut self.authed(self.turn(), "POST", path, Some(body))?)
    }

    pub fn bytes(&self, path: &str) -> Result<Vec<u8>> {
        let mut res = self.authed(self.turn(), "GET", path, None)?;
        check(&res)?;
        res.body_mut().read_to_vec().map_err(|e| Error::Offline(e.to_string()))
    }

    /// `size`: `thumb`, `medium` or `full`. Only a channel's logo needs the session.
    pub fn image(&self, path: &str, size: &str) -> Result<Vec<u8>> {
        let path = if path.starts_with("http") {
            format!("/api/images/remote?url={}&size={size}", encode(path))
        } else {
            format!("{path}{}size={size}", if path.contains('?') { '&' } else { '?' })
        };
        let mut res = if path.starts_with("/api/livetv/") {
            self.authed(self.turn(), "GET", &path, None)?
        } else {
            self.send("GET", &self.url(&path)?, &[], None)?
        };
        check(&res)?;
        res.body_mut().read_to_vec().map_err(|e| Error::Offline(e.to_string()))
    }

    /// A body read for as long as it lasts; `path` holds its own ticket.
    pub(crate) fn stream(&self, path: &str) -> Result<impl io::Read + Send + 'static> {
        let server = self.server().ok_or(Error::SignedOut)?;
        let request = Request::builder()
            .uri(format!("{server}{path}"))
            .header("X-Fliks-Client", client_header(self.identity))
            .header("Accept", "text/event-stream");
        let request = request.body(()).map_err(|e| Error::Decode(e.to_string()))?;
        let request =
            self.agent.configure_request(request).timeout_global(None).timeout_recv_response(Some(Duration::from_secs(15))).build();
        let res = self.agent.run(request).map_err(|e| Error::Offline(e.to_string()))?;
        check(&res)?;
        Ok(res.into_body().into_reader())
    }

    /// Status and body as they came, for routes whose refusals carry a code. Fails once `turn` is over.
    pub fn exchange(&self, turn: u64, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Vec<u8>)> {
        let mut res = self.authed(turn, method, path, body)?;
        let bytes = res.body_mut().read_to_vec().map_err(|e| Error::Offline(e.to_string()))?;
        Ok((res.status().as_u16(), bytes))
    }

    /// Names the account in use, for what must not go on as another one.
    pub fn turn(&self) -> u64 {
        lock(&self.session).turn
    }

    fn during(&self, turn: u64) -> Result<MutexGuard<'_, Session>> {
        let session = lock(&self.session);
        if session.turn == turn { Ok(session) } else { Err(Error::Offline("another account is in use".into())) }
    }

    /// The answer is not status-checked: callers do it.
    fn authed(&self, turn: u64, method: &str, path: &str, body: Option<&Value>) -> Result<Response<ureq::Body>> {
        self.authed_for(KINDS, turn, method, path, body)
    }

    fn authed_for(&self, kinds: &str, turn: u64, method: &str, path: &str, body: Option<&Value>) -> Result<Response<ureq::Body>> {
        // Ties a playback to this device, for the apps that drive it.
        let connection = self.target().map(|t| format!("polled:{t}"));
        let mut replayed = false;
        loop {
            let (url, token) = {
                let s = self.during(turn)?;
                let (server, tokens) = s.server.as_ref().zip(s.tokens.as_ref()).ok_or(Error::SignedOut)?;
                (format!("{server}{path}"), tokens.access_token.clone())
            };
            let bearer = format!("Bearer {token}");
            let mut headers = vec![("Authorization", bearer.as_str()), ("X-Fliks-Kinds", kinds)];
            headers.extend(connection.as_deref().map(|c| ("X-Fliks-Sse-Connection", c)));
            let res = self.send(method, &url, &headers, body)?;
            if Uri::try_from(url.as_str()).is_ok_and(|asked| asked.host() != res.get_uri().host()) {
                return Err(Error::NotTheServer);
            }
            if res.status() != 401 || replayed {
                drop(self.during(turn)?);
                return from_server(res);
            }
            self.refresh(&token)?;
            replayed = true;
        }
    }

    fn url(&self, path: &str) -> Result<String> {
        let server = self.server().ok_or(Error::SignedOut)?;
        Ok(format!("{server}{path}"))
    }

    fn send(&self, method: &str, url: &str, headers: &[(&str, &str)], body: Option<&Value>) -> Result<Response<ureq::Body>> {
        send(self.identity, &self.agent, method, url, headers, body).inspect_err(|e| {
            if matches!(e, Error::Offline(_)) {
                self.local.doubt();
            }
        })
    }
}

/// Best effort and out of the way: the tokens are already forgotten here.
fn log_out(who: Identity, agent: &ureq::Agent, server: String, tokens: Tokens) {
    let agent = agent.clone();
    std::thread::spawn(move || {
        let body = json!({"refreshToken": tokens.refresh_token});
        let _ = send(who, &agent, "POST", &format!("{server}/api/auth/logout"), &[], Some(&body));
    });
}

fn client_header(who: Identity) -> String {
    format!("{}/{}", who.platform, who.version)
}

fn send(
    who: Identity,
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> Result<Response<ureq::Body>> {
    let mut req = Request::builder().method(method).uri(url).header("X-Fliks-Client", client_header(who));
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let sent = match body {
        Some(body) => req.header("Content-Type", "application/json").body(body.to_string()).map(|r| {
            // The likes route takes a body on DELETE.
            agent.run(agent.configure_request(r).allow_non_standard_methods(true).build())
        }),
        None => req.body(()).map(|r| agent.run(r)),
    };
    sent.map_err(|e| Error::Decode(e.to_string()))?.map_err(|e| Error::Offline(e.to_string()))
}

/// The server words its own 404s in JSON: another is a proxy's, with the server off.
fn from_server(res: Response<ureq::Body>) -> Result<Response<ureq::Body>> {
    let json = res.headers().get("content-type").is_some_and(|t| t.as_bytes().starts_with(b"application/json"));
    if res.status() == 404 && !json {
        return Err(Error::Offline("404 without the server".into()));
    }
    Ok(res)
}

fn check(res: &Response<ureq::Body>) -> Result<()> {
    match res.status().as_u16() {
        200..300 => Ok(()),
        511 => Err(Error::NotTheServer),
        status => Err(Error::Status(status)),
    }
}

fn read<T: DeserializeOwned>(res: &mut Response<ureq::Body>) -> Result<T> {
    check(res)?;
    let bytes = res.body_mut().read_to_vec().map_err(|e| match e {
        // Asking again would bring the same.
        ureq::Error::BodyExceedsLimit(_) => Error::Decode(e.to_string()),
        e => Error::Offline(e.to_string()),
    })?;
    // Nest sends no body at all for `null`.
    let bytes = if bytes.is_empty() { &b"null"[..] } else { &bytes };
    serde_json::from_slice(bytes).map_err(|e| match bytes.trim_ascii_start().first() {
        // A page where JSON was due.
        Some(b'<') => Error::NotTheServer,
        _ => Error::Decode(e.to_string()),
    })
}

/// A random (version 4) UUID.
fn uuid() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let n = u128::from_be_bytes(bytes) & !(0xf << 76 | 0x3 << 62) | 0x4 << 76 | 0x2 << 62;
    let h = format!("{n:032x}");
    Ok(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

/// Written aside then renamed, so a power cut leaves the old session or the new one.
fn save(file: &Path, session: &Session) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let tmp = file.with_extension("tmp");
    let mut out = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    out.write_all(&serde_json::to_vec(session)?)?;
    out.sync_all()?;
    // Horizon may refuse to rename an open file.
    drop(out);
    fs::rename(tmp, file)
}

fn copy_aside(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let copy = file.with_extension("bad");
    let _ = fs::remove_file(&copy);
    fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&copy)?.write_all(bytes)
}

/// A name or an address that only means something on a home network.
fn at_home(typed: &str) -> bool {
    let authority = typed.split('/').next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None if authority.matches(':').count() > 1 => authority,
        None => authority.split(':').next().unwrap_or_default(),
    };
    match host.parse() {
        // 100.64.0.0/10: a private network between homes, or a provider's.
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local() || matches!(ip.octets(), [100, 64..128, ..]),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        Err(_) => {
            !host.contains('.')
                || [".local", ".lan", ".home", ".home.arpa", ".internal", ".fritz.box"].iter().any(|end| host.ends_with(end))
        }
    }
}

/// The https address a saved public http one should become.
fn https_for(server: &str) -> Option<String> {
    let rest = server.strip_prefix("http://")?;
    (!at_home(&rest.to_ascii_lowercase())).then(|| format!("https://{rest}"))
}

/// A saved address as it can be typed again and mean the same.
pub fn as_typed(server: &str) -> &str {
    server.strip_prefix("http://").filter(|rest| candidates(rest).first().is_some_and(|c| c == server)).unwrap_or(server)
}

/// What a typed address can mean. Plain http to a public name has to be typed: nothing falls back to it.
fn candidates(typed: &str) -> Vec<String> {
    let typed = typed.trim().trim_end_matches('/');
    let lower = typed.to_ascii_lowercase();
    if typed.is_empty() {
        vec![]
    } else if lower.starts_with("http://") || lower.starts_with("https://") {
        vec![typed.into()]
    } else {
        let https = format!("https://{typed}");
        if at_home(&lower) { vec![format!("http://{typed}"), https] } else { vec![https] }
    }
}

fn origin(uri: &Uri, path: &str) -> Option<String> {
    let prefix = uri.path().strip_suffix(path)?;
    Some(format!("{}://{}{prefix}", uri.scheme_str()?, uri.authority()?))
}

pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(b).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    #[test]
    fn a_new_device_id_is_a_random_uuid() {
        let (a, b) = (uuid().unwrap(), uuid().unwrap());
        assert!(a != b && a.len() == 36 && &a[14..15] == "4" && "89ab".contains(&a[19..20]), "{a}");
    }

    #[test]
    fn a_layout_sent_as_null_is_not_a_missing_one() {
        let user = |extra: &str| {
            let json = format!(r#"{{"id":1,"username":"a","avatar":null{extra}}}"#);
            let read: super::User = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::from_str::<super::User>(&serde_json::to_string(&read).unwrap()).unwrap(), read);
            read.home_layout
        };
        assert_eq!(user(""), None);
        assert_eq!(user(r#","homeLayout":null"#), Some(None));
        assert_eq!(user(r#","homeLayout":[{"key":"queue","visible":false}]"#).unwrap().unwrap()[0].key, "queue");
    }

    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    pub(crate) const BRANDING: &str = r#"{"seasonal":[]}"#;

    /// A tiny server: `answer(method and path, authorization, body)` gives the status and the JSON.
    #[test]
    fn a_local_name_is_asked_of_the_network() {
        let local = Local::new(|name| (name == "server.local").then_some(Ipv4Addr::LOCALHOST));
        let port = serve(|_, _, _| (200, "here".into())).rsplit(':').next().unwrap().to_string();
        let mut answer = agent(local.clone()).get(format!("http://server.local:{port}/")).call().unwrap();
        assert_eq!(answer.body_mut().read_to_string().unwrap(), "here");
        assert_eq!(local.numbered(format!("http://server.local:{port}")), format!("http://127.0.0.1:{port}"));
        for kept in ["https://server.local", "http://fliks.example.org/a.local", "http://other.local:4848"] {
            assert_eq!(local.numbered(kept.into()), kept);
        }
    }

    #[test]
    fn a_lost_answer_keeps_the_known_address() {
        static SILENT: AtomicU32 = AtomicU32::new(0);
        let local = Local::new(|_| (SILENT.fetch_add(1, Ordering::SeqCst) == 0).then_some(Ipv4Addr::LOCALHOST));
        assert_eq!(local.address("server.local"), Some(Ipv4Addr::LOCALHOST));
        local.doubt();
        assert_eq!(local.address("server.local"), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(SILENT.load(Ordering::SeqCst), 2, "asked again after a failed connection");
    }

    pub(crate) fn serve(answer: impl Fn(&str, &str, &str) -> (u16, String) + Send + Sync + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let answer = Arc::new(answer);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let answer = answer.clone();
                std::thread::spawn(move || {
                    let mut lines = BufReader::new(stream.try_clone().unwrap());
                    let (mut first, mut auth, mut len) = (String::new(), String::new(), 0);
                    lines.read_line(&mut first).unwrap();
                    loop {
                        let mut line = String::new();
                        lines.read_line(&mut line).unwrap();
                        let line = line.trim();
                        if line.is_empty() {
                            break;
                        }
                        let (name, value) = line.split_once(": ").unwrap();
                        match name.to_ascii_lowercase().as_str() {
                            "authorization" => auth = value.into(),
                            "content-length" => len = value.parse().unwrap(),
                            _ => {}
                        }
                    }
                    let mut body = vec![0; len];
                    lines.read_exact(&mut body).unwrap();
                    let target = first.rsplit_once(' ').unwrap().0;
                    let (status, json) = answer(target, &auth, std::str::from_utf8(&body).unwrap());
                    let mut stream = stream;
                    let kind = if json.starts_with(['{', '[']) { "application/json" } else { "text/plain" };
                    let head = format!("HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}", json.len());
                    write!(stream, "{head}\r\nConnection: close\r\n\r\n{json}").unwrap();
                });
            }
        });
        base
    }

    pub(crate) fn client(name: &str, server: &str, tokens: Option<(&str, &str)>) -> Client {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let (pid, n) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let file = std::env::temp_dir().join(format!("fliks-core-{pid}-{n}-{name}/session.json"));
        let client = Client::open(file).unwrap();
        client
            .update(|s| {
                s.server = Some(server.into());
                s.tokens = tokens.map(|(a, r)| Tokens { access_token: a.into(), refresh_token: r.into() });
            })
            .unwrap();
        client
    }

    /// Another account of the same server is now in use.
    pub(crate) fn change_account(client: &Client) {
        client
            .update(|s| {
                s.park();
                s.tokens = Some(Tokens { access_token: "b".into(), refresh_token: "s".into() });
            })
            .unwrap();
    }

    pub(crate) fn cleanup(client: &Client) {
        fs::remove_dir_all(client.file.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_administrators_password_is_checked_and_nothing_is_kept() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let base = serve(move |target, _, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            let user = |admin: bool| format!(r#"{{"accessToken":"a","refreshToken":"r","user":{{"isAdmin":{admin}}}}}"#);
            match body {
                _ if target.contains("logout") => (200, "{}".into()),
                b if b.contains("wrong") => (401, "{}".into()),
                b if b.contains("kid") => (200, user(false)),
                _ => (200, user(true)),
            }
        });
        let client = client("proof", &base, None);
        assert!(matches!(client.proves_admin(&base, "ada", "wrong"), Err(Error::Status(401))));
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert!(!client.proves_admin(&base, "kid", "secret").unwrap());
        assert!(client.proves_admin(&base, "ada", "secret").unwrap());
        // Every session opened was closed, admin or not, and the box keeps none.
        assert_eq!(calls.lock().unwrap().iter().filter(|c| c.contains("logout") && c.contains(r#""r""#)).count(), 2);
        assert!(!client.signed_in());
        assert!(matches!(client.proves_admin("http://127.0.0.1:1", "ada", "secret"), Err(Error::Offline(_))));
        cleanup(&client);
    }

    fn approved(client: &Client, pairing: &str) -> Approval {
        match client.pairing_status(pairing) {
            Ok(PairingStatus::Approved(approval)) => approval,
            _ => panic!("not approved"),
        }
    }

    /// A sign-out reaches the server on its own thread.
    fn soon(what: impl Fn() -> bool) -> bool {
        (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            what()
        })
    }

    #[test]
    fn an_approval_nobody_takes_changes_nothing_and_is_signed_out() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let base = serve(move |target, _, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            match target {
                "GET /api/auth/pairing/status?pairingId=p" => {
                    (200, r#"{"status":"approved","accessToken":"a2","refreshToken":"r2"}"#.into())
                }
                _ => (204, String::new()),
            }
        });
        let c = client("dropped", &base, Some(("a1", "r1")));
        let (before, turn) = (fs::read(&c.file).unwrap(), c.turn());
        drop(approved(&c, "p"));
        assert!(soon(|| log.lock().unwrap().iter().any(|l| l.starts_with("POST /api/auth/logout") && l.contains("r2"))));
        assert_eq!((fs::read(&c.file).unwrap(), c.turn(), c.accounts().len()), (before, turn, 1));
        cleanup(&c);
    }

    #[test]
    fn a_reload_of_the_shared_file_keeps_the_turn() {
        let client = client("turn", "http://localhost", Some(("a", "r")));
        client.use_server("http://elsewhere".into()).unwrap();
        let turn = client.turn();
        client.reload();
        assert_eq!((client.turn(), turn), (turn, 1));
        cleanup(&client);
    }

    #[test]
    fn signing_out_everyone_tells_the_server_of_each() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let base = serve(move |target, _, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            (204, String::new())
        });
        let c = client("everyone", &base, Some(("a1", "r1")));
        c.use_server(format!("{base}/other")).unwrap();
        c.update(|s| s.tokens = Some(Tokens { access_token: "a2".into(), refresh_token: "r2".into() })).unwrap();
        c.sign_out_all(Duration::from_secs(5));
        assert!(c.accounts().is_empty());
        let log = log.lock().unwrap().join("\n");
        assert!(log.contains("r1") && log.contains("r2"), "{log}");
        cleanup(&c);
    }

    #[test]
    fn a_refresh_in_flight_never_makes_a_change_wait() {
        let client = client("locked", "http://localhost", None);
        let _refresh = client.lock_file("refresh").unwrap();
        client.use_server("http://other".into()).unwrap();
        assert_eq!(client.server().as_deref(), Some("http://other"));
        cleanup(&client);
    }

    #[test]
    fn a_full_card_keeps_the_session_and_asks_for_no_new_token() {
        let refreshes = Arc::new(AtomicUsize::new(0));
        let count = refreshes.clone();
        let base = serve(move |target, auth, _| match (target, auth) {
            ("GET /api/auth/branding", _) => (200, BRANDING.into()),
            ("POST /api/auth/refresh", _) => {
                count.fetch_add(1, Ordering::SeqCst);
                (200, r#"{"accessToken":"a2","refreshToken":"r2"}"#.into())
            }
            (_, "Bearer a2") => (200, "[]".into()),
            _ => (401, "{}".into()),
        });
        let c = client("full", &base, Some(("a1", "r1")));
        let before = fs::read(&c.file).unwrap();
        // Every write to the file written aside fails, as on a full card.
        std::os::unix::fs::symlink("/dev/full", c.file.with_extension("tmp")).unwrap();
        assert!(matches!(c.get::<Vec<i32>>("/api/things"), Err(Error::Offline(_))));
        assert_eq!((refreshes.load(Ordering::SeqCst), fs::read(&c.file).unwrap()), (0, before));
        fs::remove_file(c.file.with_extension("tmp")).unwrap();
        assert!(c.get::<Vec<i32>>("/api/things").unwrap().is_empty(), "room again, still signed in");
        cleanup(&c);
    }

    #[test]
    fn two_refused_requests_make_one_refresh_and_the_new_pair_is_stored() {
        let refreshes = Arc::new(AtomicUsize::new(0));
        let refused = Arc::new(std::sync::Barrier::new(2));
        let count = refreshes.clone();
        let base = serve(move |target, auth, body| match (target, auth) {
            ("GET /api/auth/branding", _) => (200, BRANDING.into()),
            ("POST /api/auth/refresh", _) => {
                assert!(body.contains("r1"));
                count.fetch_add(1, Ordering::SeqCst);
                (200, r#"{"accessToken":"a2","refreshToken":"r2","x":1}"#.into())
            }
            (_, "Bearer a2") => (200, "[1,2]".into()),
            _ => {
                refused.wait();
                (401, "{}".into())
            }
        });
        let c = client("refresh", &base, Some(("a1", "r1")));
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| assert_eq!(c.get::<Vec<i32>>("/api/things").unwrap(), [1, 2]));
            }
        });
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
        let reopened = Client::open(c.file.clone()).unwrap();
        assert!(lock(&reopened.session).tokens.as_ref().is_some_and(|t| t.refresh_token == "r2"));
        cleanup(&c);
    }

    #[test]
    fn only_a_refusal_ends_the_session() {
        let status = Arc::new(AtomicUsize::new(503));
        let answer = status.clone();
        let base = serve(move |target, _, _| match target {
            "GET /api/auth/branding" => (200, BRANDING.into()),
            "POST /api/auth/refresh" => (answer.load(Ordering::SeqCst) as u16, "{}".into()),
            _ => (401, "{}".into()),
        });
        let c = client("refusal", &base, Some(("a1", "r1")));
        assert!(matches!(c.get::<Value>("/api/x"), Err(Error::Status(503))));
        assert!(c.signed_in());
        status.store(403, Ordering::SeqCst);
        assert!(matches!(c.get::<Value>("/api/x"), Err(Error::Status(403))));
        assert!(c.signed_in(), "a proxy's refusal");
        status.store(401, Ordering::SeqCst);
        assert!(matches!(c.get::<Value>("/api/x"), Err(Error::SignedOut)));
        assert!(!c.signed_in() && c.server().is_some());
        cleanup(&c);
    }

    #[test]
    fn an_approved_pairing_signs_in_once() {
        let base = serve(|target, _, _| match target {
            "POST /api/auth/pairing/request" => (201, r#"{"pairingId":"p1","code":"012345","expiresIn":600}"#.into()),
            "GET /api/auth/pairing/status?pairingId=p1" => (200, r#"{"status":"pending"}"#.into()),
            "GET /api/auth/pairing/status?pairingId=p2" => (200, r#"{"status":"approved","accessToken":"a","refreshToken":"r"}"#.into()),
            "GET /api/auth/pairing/status?pairingId=p3" => (200, r#"{"status":"approved"}"#.into()),
            _ => (404, "{}".into()),
        });
        let c = client("pairing", &base, None);
        assert_eq!(c.pairing_request("Box").unwrap().code, "012345");
        assert!(matches!(c.pairing_status("p1"), Ok(PairingStatus::Pending)));
        assert!(matches!(c.pairing_status("p3"), Ok(PairingStatus::Over)));
        assert!(matches!(c.pairing_status("gone"), Ok(PairingStatus::Over)));
        let approval = approved(&c, "p2");
        assert!(!c.signed_in());
        c.sign_in(approval).unwrap();
        assert!(c.signed_in());
        cleanup(&c);
    }

    #[test]
    fn an_address_is_checked_and_another_server_drops_the_session() {
        let base = serve(|target, _, _| match target {
            "GET /api/auth/branding" => (200, r#"{"name":null,"seasonal":[]}"#.into()),
            _ => (200, "{}".into()),
        });
        let c = client("connect", "http://old.test", Some(("a", "r")));
        assert!(c.find(&format!("{base}/other")).is_err());
        assert!(c.signed_in());
        let found = c.find(&format!(" {}/ ", base.trim_start_matches("http://"))).unwrap();
        c.use_server(found).unwrap();
        assert_eq!(c.server().as_deref(), Some(base.as_str()));
        assert!(!c.signed_in());
        cleanup(&c);
    }

    #[test]
    fn a_public_name_never_falls_back_to_http() {
        for home in ["192.168.1.10:3000", "10.0.0.2", "100.90.1.2", "[fd00::1]:3000", "nas:3000", "Fliks.local", "tv.fritz.box/x"] {
            assert!(candidates(home)[0].starts_with("http://"), "{home}");
        }
        for public in ["fliks.example.org", "example.org:3000/fliks", "203.0.113.7", "100.200.0.1"] {
            assert_eq!(candidates(public), [format!("https://{public}")]);
        }
        assert_eq!(candidates("http://example.org"), ["http://example.org"]);
    }

    #[test]
    fn only_a_public_http_server_moves_to_https() {
        assert_eq!(https_for("http://fliks.example.org/x").as_deref(), Some("https://fliks.example.org/x"));
        for kept in ["https://fliks.example.org", "http://192.168.1.10:3000", "http://nas.local"] {
            assert_eq!(https_for(kept), None, "{kept}");
        }
        assert_eq!(as_typed("http://192.168.1.10:3000"), "192.168.1.10:3000");
        assert_eq!(as_typed("http://fliks.example.org"), "http://fliks.example.org");
        let c = client("secure", "http://a.test", Some(("a", "r")));
        c.update(|s| s.moved("http://a.test", "https://a.test")).unwrap();
        assert!(c.signed_in() && c.server().as_deref() == Some("https://a.test"));
        cleanup(&c);
    }

    #[test]
    fn a_proxys_404_is_a_server_that_is_away() {
        let base = serve(|target, _, _| match target {
            "GET /api/proxy" => (404, "404 page not found".into()),
            "GET /api/auth/pairing/status?pairingId=off" => (404, "404 page not found".into()),
            "POST /api/auth/pairing/request" => (404, "404 page not found".into()),
            _ => (404, r#"{"statusCode":404}"#.into()),
        });
        let c = client("proxy", &base, Some(("a", "r")));
        assert!(c.get::<Value>("/api/proxy").is_err_and(|e| e.passes()));
        assert!(matches!(c.get::<Value>("/api/gone"), Err(Error::Status(404))));
        // The sign-in code is kept through it, on the screen and on the phone.
        assert!(c.pairing_status_on(&base, "off").is_err_and(|e| e.passes()));
        assert!(c.pairing_request_on(&base, "Box").is_err_and(|e| e.passes()));
        assert!(matches!(c.pairing_status_on(&base, "gone"), Ok(PairingStatus::Over)));
        cleanup(&c);
    }

    #[test]
    fn a_server_that_is_away_is_asked_again() {
        assert!(Error::Offline(String::new()).passes() && Error::NotTheServer.passes());
        assert!([429, 500, 502, 503, 504, 520, 530].into_iter().all(|s| Error::Status(s).passes()));
        assert!(![400, 401, 404, 501, 531].into_iter().any(|s| Error::Status(s).passes()));
    }

    #[test]
    fn what_took_the_servers_place_gets_no_refresh_token() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        // A router's admin page.
        let base = serve(move |target, _, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            (401, "<html>".into())
        });
        let c = client("router", &base, Some(("a1", "r1")));
        assert!(matches!(c.get::<Value>("/api/x"), Err(Error::Offline(_))));
        assert!(c.signed_in() && log.lock().unwrap().iter().all(|l| !l.contains("r1")));
        cleanup(&c);
    }

    #[test]
    fn a_page_instead_of_an_answer_is_not_the_server() {
        let base = serve(|target, _, _| match target {
            "GET /api/wall" => (511, String::new()),
            _ => (200, " <!doctype html>".into()),
        });
        let c = client("wall", &base, Some(("a", "r")));
        assert!(matches!(c.get::<Value>("/api/x"), Err(Error::NotTheServer)));
        assert!(matches!(c.get::<Value>("/api/wall"), Err(Error::NotTheServer)));
        cleanup(&c);
    }

    #[test]
    fn a_new_address_never_receives_the_sign_in() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let base = serve(move |target, auth, body| {
            seen.lock().unwrap().push(format!("{target} {auth} {body}"));
            match target {
                "GET /api/auth/branding" => (200, r#"{"seasonal":[]}"#.into()),
                _ => (401, "{}".into()),
            }
        });
        let c = client("moved", "http://old.test", Some(("secret-a", "secret-r")));
        c.use_server(c.find(&base).unwrap()).unwrap();
        assert!(!c.signed_in());
        assert!(matches!(c.get::<Value>("/api/x"), Err(Error::SignedOut)));
        let _ = c.pairing_request("Box");
        assert!(log.lock().unwrap().iter().all(|l| !l.contains("secret")));
        // Kept, for the address it was made at.
        assert_eq!(c.accounts()[0].server, "http://old.test");
        cleanup(&c);
    }

    #[test]
    fn a_change_the_card_cannot_take_changes_nothing() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let base = serve(move |target, _, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            match target {
                "GET /api/auth/pairing/status?pairingId=p" => {
                    (200, r#"{"status":"approved","accessToken":"a3","refreshToken":"r3"}"#.into())
                }
                _ => (204, String::new()),
            }
        });
        let c = client("nosave", &base, Some(("a1", "r1")));
        c.update(|s| {
            let tokens = Tokens { access_token: "a2".into(), refresh_token: "r2".into() };
            s.others.push(Other { server: base.clone(), tokens, user: Some(User { id: 2, name: "Alex".into(), ..User::default() }) });
        })
        .unwrap();
        let state = || {
            let s = lock(&c.session);
            (s.turn, s.server.clone(), s.tokens.as_ref().map(|t| t.refresh_token.clone()), s.others.len())
        };
        let (before, other) = (state(), c.accounts().into_iter().find(|a| !a.current).unwrap());
        let approval = approved(&c, "p");
        std::os::unix::fs::symlink("/dev/full", c.file.with_extension("tmp")).unwrap();
        assert!(c.switch_to(&other).is_err());
        assert!(c.use_server("http://elsewhere".into()).is_err());
        assert!(c.sign_out(None).is_err());
        assert!(c.sign_in(approval).is_err());
        assert_eq!(state(), before);
        // The session that could not be kept is closed, the one still in use is not.
        assert!(soon(|| log.lock().unwrap().iter().any(|l| l.contains("logout") && l.contains("r3"))));
        assert!(!log.lock().unwrap().iter().any(|l| l.contains("logout") && l.contains("r1")));
        cleanup(&c);
    }

    #[test]
    fn each_account_keeps_its_own_session() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let base = serve(move |target, auth, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            let me = |id, name| (200, format!(r#"{{"id":{id},"username":"{name}","avatar":null,"isAdmin":true}}"#));
            match (target, auth) {
                ("GET /api/auth/pairing/status?pairingId=alex", _) => {
                    (200, r#"{"status":"approved","accessToken":"a2","refreshToken":"r2"}"#.into())
                }
                ("GET /api/auth/pairing/status?pairingId=again", _) => {
                    (200, r#"{"status":"approved","accessToken":"a3","refreshToken":"r3"}"#.into())
                }
                ("GET /api/auth/me", "Bearer a1" | "Bearer a3") => me(1, "Salon"),
                ("GET /api/auth/me", "Bearer a2") => me(2, "Alex"),
                _ => (204, String::new()),
            }
        });
        let c = client("accounts", &base, Some(("a1", "r1")));
        let names =
            |c: &Client| c.accounts().into_iter().map(|a| (a.user.map_or(String::new(), |u| u.name), a.current)).collect::<Vec<_>>();
        let refresh = |c: &Client| lock(&c.session).tokens.as_ref().map(|t| t.refresh_token.clone());
        assert_eq!(names(&c), [(String::new(), true)]);
        c.identify().unwrap();

        // A second account, then the first one signs in again: its older session ends.
        c.sign_in(approved(&c, "alex")).unwrap();
        assert_eq!(names(&c), [("Alex".into(), true), ("Salon".into(), false)]);
        c.sign_in(approved(&c, "again")).unwrap();
        assert_eq!(names(&c), [("Alex".into(), false), ("Salon".into(), true)]);
        let ended = |token: &str| log.lock().unwrap().iter().any(|l| l.starts_with("POST /api/auth/logout") && l.contains(token));
        assert!(soon(|| ended("r1")) && !ended("r2") && !ended("r3"));

        // Changing account survives a restart, and removing the other one leaves this one alone.
        c.switch_to(&c.accounts()[0]).unwrap();
        let c = Client::open(c.file.clone()).unwrap();
        assert_eq!((names(&c), refresh(&c).as_deref()), (vec![("Alex".into(), true), ("Salon".into(), false)], Some("r2")));
        c.sign_out(Some(&c.accounts()[1])).unwrap();
        assert!(soon(|| ended("r3")) && !ended("r2") && c.signed_in());
        c.sign_out(None).unwrap();
        assert!(soon(|| ended("r2")) && c.accounts().is_empty() && c.server().is_some());
        cleanup(&c);
    }

    #[test]
    fn a_change_of_account_during_a_request_mixes_nothing_up() {
        let (asked, changed) = (Arc::new(std::sync::Barrier::new(2)), Arc::new(std::sync::Barrier::new(2)));
        let (ask, change) = (asked.clone(), changed.clone());
        let base = serve(move |target, auth, _| match (target, auth) {
            ("GET /api/auth/branding", _) => (200, BRANDING.into()),
            ("POST /api/auth/refresh", _) => {
                ask.wait();
                change.wait();
                (200, r#"{"accessToken":"a2","refreshToken":"r2"}"#.into())
            }
            (_, "Bearer a1") => (401, "{}".into()),
            _ => (200, "1".into()),
        });
        let c = client("midway", &base, Some(("a1", "r1")));
        c.update(|s| {
            let tokens = Tokens { access_token: "b1".into(), refresh_token: "s1".into() };
            s.others.push(Other { server: base.clone(), tokens, user: Some(User { id: 2, name: "Alex".into(), ..User::default() }) });
        })
        .unwrap();
        std::thread::scope(|s| {
            let request = s.spawn(|| c.get::<i32>("/api/x"));
            asked.wait();
            c.switch_to(&c.accounts()[1]).unwrap();
            changed.wait();
            // Not replayed as the other account.
            assert!(matches!(request.join().unwrap(), Err(Error::Offline(_))));
        });
        let s = lock(&c.session).clone();
        assert_eq!(s.tokens.unwrap().refresh_token, "s1");
        assert_eq!(s.others[0].tokens.refresh_token, "r2", "the new pair went to its own account");
        cleanup(&c);
    }

    #[test]
    fn a_session_of_an_older_version_is_read() {
        let c = client("older", "http://x.test", None);
        let old = r#"{"device_id":"d","server":"http://x.test","tokens":{"accessToken":"a","refreshToken":"r"}}"#;
        fs::write(&c.file, old).unwrap();
        let c = Client::open(c.file.clone()).unwrap();
        assert!(c.signed_in() && c.device_id() == "d");
        assert_eq!(c.accounts(), [Account { server: "http://x.test".into(), user: None, current: true }]);
        cleanup(&c);
    }

    #[test]
    fn an_empty_answer_is_no_value() {
        let base = serve(|_, _, _| (200, String::new()));
        let c = client("empty", &base, Some(("a", "r")));
        assert_eq!(c.get::<Option<i32>>("/api/x").unwrap(), None);
        assert!(matches!(c.get::<Vec<i32>>("/api/x"), Err(Error::Decode(_))));
        cleanup(&c);
    }

    #[test]
    fn a_session_that_cannot_be_read_is_set_aside_and_read_account_by_account() {
        use std::os::unix::fs::PermissionsExt;
        let c = client("unreadable", "http://x.test", None);
        let copy = c.file.with_extension("bad");
        // The account in use has a shape this version does not know, one other is fine, one is not.
        let text = r#"{"device_id":"d","server":"http://a","tokens":{"accessToken":"a","refreshToken":"r"},"user":{"id":"new"},
            "later":[1],"others":[{"server":"http://b","tokens":{"accessToken":"a2","refreshToken":"r2"},"user":{"id":2,"username":"Alex"}},
            {"server":"http://c","tokens":"sealed"}]}"#;
        fs::write(&c.file, text).unwrap();
        let c = Client::open(c.file.clone()).unwrap();
        assert!(c.signed_in() && c.user().is_none() && c.device_id() == "d");
        let servers: Vec<_> = c.accounts().into_iter().map(|a| (a.server, a.current)).collect();
        assert_eq!(servers, [("http://a".into(), true), ("http://b".into(), false)]);
        assert_eq!(fs::read_to_string(&copy).unwrap(), text);
        assert_eq!(fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(&copy, "first").unwrap();
        let c = Client::open(c.file.clone()).unwrap();
        assert!(c.signed_in() && c.accounts().len() == 2);
        assert_eq!(fs::read_to_string(&copy).unwrap(), "first", "read whole the second time");
        c.sign_out(None).unwrap();
        assert!(!copy.exists(), "the tokens of the copy are gone");
        assert!(fs::read_to_string(&c.file).unwrap().contains(r#""later":[1]"#));

        fs::write(&c.file, "junk").unwrap();
        let c = Client::open(c.file.clone()).unwrap();
        assert!(!c.signed_in() && copy.exists() && !c.device_id().is_empty());
        cleanup(&c);
    }

    #[test]
    fn what_a_newer_version_wrote_is_kept() {
        let c = client("newer", "http://a", None);
        fs::write(&c.file, r#"{"device_id":"d","server":"http://a","tokens":null,"later":[1]}"#).unwrap();
        c.use_server("http://b".into()).unwrap();
        assert!(fs::read_to_string(&c.file).unwrap().contains(r#""later":[1]"#));
        cleanup(&c);
    }

    #[test]
    fn a_session_that_cannot_be_saved_still_opens() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("fliks-core-full-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
        let opened = Client::open(dir.join("session.json"));
        fs::remove_dir_all(&dir).unwrap();
        assert!(opened.is_ok());
    }

    #[test]
    fn the_session_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let c = client("private", "http://x.test", Some(("a", "r")));
        assert_eq!(fs::metadata(&c.file).unwrap().permissions().mode() & 0o777, 0o600);
        cleanup(&c);
    }
}
