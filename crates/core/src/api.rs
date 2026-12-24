//! Fliks server client: one stored session, one refresh at a time, one replay after a 401.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::ResponseExt;
use ureq::http::{Request, Response, Uri};

const CLIENT: &str = concat!("fliks-tv/", env!("CARGO_PKG_VERSION"));
const KINDS: &str = "movie,series";

#[derive(Debug)]
pub enum Error {
    /// No answer: the session is kept.
    Offline(String),
    /// The server refused the session: it is gone.
    SignedOut,
    Status(u16),
    Decode(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// No `Debug`: it holds the tokens.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Session {
    #[serde(default)]
    device_id: String,
    server: Option<String>,
    tokens: Option<Tokens>,
    /// What a newer version wrote: a returned update must not lose it.
    #[serde(flatten)]
    newer: serde_json::Map<String, Value>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingStatus {
    Pending,
    Approved,
    /// Denied, expired or unknown to the server: ask for a new code.
    Over,
}

pub struct Client {
    agent: ureq::Agent,
    file: PathBuf,
    session: Mutex<Session>,
    refreshing: Mutex<()>,
    /// The name other devices command this one by, once registered.
    target: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Client {
    pub fn open(file: PathBuf) -> io::Result<Self> {
        let mut session: Session = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Session::default(),
            Err(e) => return Err(e),
        };
        if session.device_id.is_empty() {
            session.device_id = fs::read_to_string("/proc/sys/kernel/random/uuid")?.trim().into();
            // A full card must not keep the app from starting.
            if let Err(e) = save(&file, &session) {
                eprintln!("<3>session not saved: {e}");
            }
        }
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Self { agent, file, session: Mutex::new(session), refreshing: Mutex::new(()), target: Mutex::new(None) })
    }

    pub fn server(&self) -> Option<String> {
        lock(&self.session).server.clone()
    }

    /// `server#userId` of the signed-in account, to keep a person's choices apart from another's.
    pub fn account(&self) -> String {
        let session = lock(&self.session);
        let user = session.tokens.as_ref().and_then(|t| subject(&t.access_token));
        format!("{}#{}", session.server.as_deref().unwrap_or_default(), user.map(|u| u.to_string()).unwrap_or_default())
    }

    pub(crate) fn device_id(&self) -> String {
        lock(&self.session).device_id.clone()
    }

    pub fn target(&self) -> Option<String> {
        lock(&self.target).clone()
    }

    pub(crate) fn set_target(&self, target: Option<String>) {
        *lock(&self.target) = target;
    }

    pub fn signed_in(&self) -> bool {
        let s = lock(&self.session);
        s.server.is_some() && s.tokens.is_some()
    }

    /// The update fetcher shares the session file: rotated tokens used twice end the session.
    /// `lock` guards a read-modify-write and is never held over the network; `refresh` is.
    fn lock_file(&self, extension: &str) -> Result<fs::File> {
        let lock = fs::File::options().write(true).create(true).truncate(false).mode(0o600).open(self.file.with_extension(extension));
        lock.and_then(|f| f.lock().map(|()| f)).map_err(|e| Error::Offline(e.to_string()))
    }

    fn reload(&self) {
        let mut session = lock(&self.session);
        if let Some(stored) = fs::read(&self.file).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            *session = stored;
        }
    }

    fn update(&self, change: impl FnOnce(&mut Session)) -> Result<()> {
        let _file = self.lock_file("lock")?;
        self.reload();
        let mut session = lock(&self.session);
        change(&mut session);
        save(&self.file, &session).map_err(|e| Error::Offline(e.to_string()))
    }

    // ---- server ----

    /// Keeps the server `find` gave; another one than before loses the tokens.
    pub fn use_server(&self, server: String) -> Result<()> {
        self.update(|s| {
            if s.server.as_ref() != Some(&server) {
                s.tokens = None;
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
        Ok(origin(&landed, PATH).unwrap_or_else(|| base.into()))
    }

    /// Whether the stored server answers now.
    pub fn reachable(&self) -> bool {
        self.server().is_some_and(|server| self.probe(&server).is_ok())
    }

    pub fn forget_server(&self) -> Result<()> {
        self.update(|s| {
            s.server = None;
            s.tokens = None;
        })
    }

    // ---- sign-in ----

    pub fn pairing_request(&self, device_name: &str) -> Result<Pairing> {
        self.pairing_request_on(&self.server().ok_or(Error::SignedOut)?, device_name)
    }

    pub fn pairing_request_on(&self, server: &str, device_name: &str) -> Result<Pairing> {
        let id = lock(&self.session).device_id.clone();
        let headers = [("X-Device-Id", id.as_str()), ("X-Fliks-Pairing-Code", "1")];
        let body = json!({"deviceName": device_name, "systemName": "Fliks OS"});
        read(&mut self.send("POST", &format!("{server}/api/auth/pairing/request"), &headers, Some(&body))?)
    }

    /// The tokens of an approved request are handed out once: they are stored before anything else.
    pub fn pairing_status(&self, pairing_id: &str) -> Result<PairingStatus> {
        self.pairing_status_on(&self.server().ok_or(Error::SignedOut)?, pairing_id)
    }

    /// An approval stores `server` together with its tokens.
    pub fn pairing_status_on(&self, server: &str, pairing_id: &str) -> Result<PairingStatus> {
        let id = lock(&self.session).device_id.clone();
        let url = format!("{server}/api/auth/pairing/status?pairingId={pairing_id}");
        let answer: Value = match read(&mut self.send("GET", &url, &[("X-Device-Id", &id)], None)?) {
            Err(Error::Status(404)) => return Ok(PairingStatus::Over),
            other => other?,
        };
        match answer["status"].as_str() {
            Some("pending") => Ok(PairingStatus::Pending),
            Some("approved") => {
                let Ok(tokens) = serde_json::from_value::<Tokens>(answer) else { return Ok(PairingStatus::Over) };
                self.update(|s| {
                    s.server = Some(server.into());
                    s.tokens = Some(tokens);
                })?;
                Ok(PairingStatus::Approved)
            }
            _ => Ok(PairingStatus::Over),
        }
    }

    pub fn sign_out(&self) -> Result<()> {
        let tokens = lock(&self.session).tokens.clone();
        if let (Some(t), Ok(url)) = (&tokens, self.url("/api/auth/logout")) {
            let _ = self.send("POST", &url, &[], Some(&json!({"refreshToken": t.refresh_token})));
        }
        self.update(|s| s.tokens = None)
    }

    /// `used` is the access token the server just refused.
    fn refresh(&self, used: &str) -> Result<()> {
        let _one = lock(&self.refreshing);
        let _others = self.lock_file("refresh")?;
        self.reload();
        let Some(tokens) = lock(&self.session).tokens.clone() else { return Err(Error::SignedOut) };
        if tokens.access_token != used {
            return Ok(());
        }
        let body = json!({"refreshToken": tokens.refresh_token});
        let answer = read::<Tokens>(&mut self.send("POST", &self.url("/api/auth/refresh")?, &[], Some(&body))?);
        let next = match answer {
            Ok(next) => Some(next),
            Err(Error::Status(401 | 403)) => None,
            Err(e) => return Err(e),
        };
        let signed_out = next.is_none();
        self.update(|s| {
            // A sign-out during the refresh wins.
            if s.tokens.as_ref() == Some(&tokens) {
                s.tokens = next;
            }
        })?;
        if signed_out { Err(Error::SignedOut) } else { Ok(()) }
    }

    // ---- requests ----

    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        read(&mut self.authed("GET", path, None)?)
    }

    pub fn call(&self, method: &str, path: &str, body: &Value) -> Result<()> {
        check(&self.authed(method, path, Some(body))?)
    }

    pub(crate) fn post<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<T> {
        read(&mut self.authed("POST", path, Some(body))?)
    }

    pub fn bytes(&self, path: &str) -> Result<Vec<u8>> {
        let mut res = self.authed("GET", path, None)?;
        check(&res)?;
        res.body_mut().read_to_vec().map_err(|e| Error::Offline(e.to_string()))
    }

    /// The body unread, from byte `from`: for files too large to hold.
    pub fn download(&self, path: &str, from: u64, whole: Duration) -> Result<Response<ureq::Body>> {
        let range = format!("bytes={from}-");
        let extra = [("Range", range.as_str()), ("Accept-Encoding", "identity")];
        self.authed_with("GET", path, None, if from > 0 { &extra } else { &extra[1..] }, Some(whole))
    }

    /// `size`: `thumb`, `medium` or `full`. Images need no session.
    pub fn image(&self, path: &str, size: &str) -> Result<Vec<u8>> {
        let path = if path.starts_with("http") {
            format!("/api/images/remote?url={}&size={size}", encode(path))
        } else {
            format!("{path}{}size={size}", if path.contains('?') { '&' } else { '?' })
        };
        let mut res = self.send("GET", &self.url(&path)?, &[], None)?;
        check(&res)?;
        res.body_mut().read_to_vec().map_err(|e| Error::Offline(e.to_string()))
    }

    /// Status and body as they came, for routes whose refusals carry a code.
    pub(crate) fn exchange(&self, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Vec<u8>)> {
        let mut res = self.authed(method, path, body)?;
        let bytes = res.body_mut().read_to_vec().map_err(|e| Error::Offline(e.to_string()))?;
        Ok((res.status().as_u16(), bytes))
    }

    /// The answer is not status-checked: callers do it.
    fn authed(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Response<ureq::Body>> {
        self.authed_with(method, path, body, &[], None)
    }

    /// `whole` replaces the 20 s bound on an answer with its body.
    fn authed_with(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        extra: &[(&str, &str)],
        whole: Option<Duration>,
    ) -> Result<Response<ureq::Body>> {
        let url = self.url(path)?;
        // Ties a playback to this device, for the apps that drive it.
        let connection = self.target().map(|t| format!("polled:{t}"));
        let mut replayed = false;
        loop {
            let Some(token) = lock(&self.session).tokens.as_ref().map(|t| t.access_token.clone()) else {
                return Err(Error::SignedOut);
            };
            let bearer = format!("Bearer {token}");
            let mut headers = vec![("Authorization", bearer.as_str())];
            headers.extend(connection.as_deref().map(|c| ("X-Fliks-Sse-Connection", c)));
            headers.extend_from_slice(extra);
            let res = self.send_within(whole, method, &url, &headers, body)?;
            if res.status() != 401 || replayed {
                return Ok(res);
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
        self.send_within(None, method, url, headers, body)
    }

    fn send_within(
        &self,
        whole: Option<Duration>,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Response<ureq::Body>> {
        let mut req = Request::builder().method(method).uri(url).header("X-Fliks-Client", CLIENT).header("X-Fliks-Kinds", KINDS);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let sent = match body {
            Some(body) => req.header("Content-Type", "application/json").body(body.to_string()).map(|r| {
                // The likes route takes a body on DELETE.
                self.agent.run(self.agent.configure_request(r).allow_non_standard_methods(true).build())
            }),
            None => req.body(()).map(|r| match whole {
                Some(whole) => {
                    let config = self.agent.configure_request(r).timeout_recv_response(Some(Duration::from_secs(20)));
                    self.agent.run(config.timeout_global(Some(whole)).build())
                }
                None => self.agent.run(r),
            }),
        };
        sent.map_err(|e| Error::Decode(e.to_string()))?.map_err(|e| Error::Offline(e.to_string()))
    }
}

fn check(res: &Response<ureq::Body>) -> Result<()> {
    if res.status().is_success() { Ok(()) } else { Err(Error::Status(res.status().as_u16())) }
}

fn read<T: DeserializeOwned>(res: &mut Response<ureq::Body>) -> Result<T> {
    check(res)?;
    let bytes = res.body_mut().read_to_vec().map_err(|e| Error::Offline(e.to_string()))?;
    // Nest sends no body at all for `null`.
    let bytes = if bytes.is_empty() { &b"null"[..] } else { &bytes };
    serde_json::from_slice(bytes).map_err(|e| Error::Decode(e.to_string()))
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
    fs::rename(tmp, file)
}

/// What a typed address can mean: without a scheme, a home server first, then https.
fn candidates(typed: &str) -> Vec<String> {
    let typed = typed.trim().trim_end_matches('/');
    let lower = typed.to_ascii_lowercase();
    if typed.is_empty() {
        vec![]
    } else if lower.starts_with("http://") || lower.starts_with("https://") {
        vec![typed.into()]
    } else {
        vec![format!("http://{typed}"), format!("https://{typed}")]
    }
}

fn origin(uri: &Uri, path: &str) -> Option<String> {
    let prefix = uri.path().strip_suffix(path)?;
    Some(format!("{}://{}{prefix}", uri.scheme_str()?, uri.authority()?))
}

/// The `sub` claim of a JWT, read without checking it: the server does that.
fn subject(token: &str) -> Option<i64> {
    let payload = token.split('.').nth(1)?;
    let (mut bits, mut held, mut bytes) = (0u32, 0, Vec::new());
    for c in payload.bytes() {
        let six = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(six);
        held += 6;
        if held >= 8 {
            held -= 8;
            bytes.push((bits >> held) as u8);
        }
    }
    serde_json::from_slice::<serde_json::Value>(&bytes).ok()?["sub"].as_i64()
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
    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A tiny server: `answer(method and path, authorization, body)` gives the status and the JSON.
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
                    write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}", json.len()).unwrap();
                });
            }
        });
        base
    }

    pub(crate) fn client(name: &str, server: &str, tokens: Option<(&str, &str)>) -> Client {
        let file = std::env::temp_dir().join(format!("fliks-core-{}-{name}/session.json", std::process::id()));
        let client = Client::open(file).unwrap();
        client
            .update(|s| {
                s.server = Some(server.into());
                s.tokens = tokens.map(|(a, r)| Tokens { access_token: a.into(), refresh_token: r.into() });
            })
            .unwrap();
        client
    }

    pub(crate) fn cleanup(client: &Client) {
        fs::remove_dir_all(client.file.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_refresh_in_flight_never_makes_a_change_wait() {
        let client = client("locked", "http://localhost", None);
        let _refresh = client.lock_file("refresh").unwrap();
        client.forget_server().unwrap();
        assert_eq!(client.server(), None);
        cleanup(&client);
    }

    #[test]
    fn the_account_is_the_subject_of_the_token() {
        // {"sub":7,"exp":1}
        assert_eq!(subject("x.eyJzdWIiOjcsImV4cCI6MX0.y"), Some(7));
        assert_eq!(subject("opaque"), None);
    }

    #[test]
    fn two_refused_requests_make_one_refresh_and_the_new_pair_is_stored() {
        let refreshes = Arc::new(AtomicUsize::new(0));
        let refused = Arc::new(std::sync::Barrier::new(2));
        let count = refreshes.clone();
        let base = serve(move |target, auth, body| match (target, auth) {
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
            "POST /api/auth/refresh" => (answer.load(Ordering::SeqCst) as u16, "{}".into()),
            _ => (401, "{}".into()),
        });
        let c = client("refusal", &base, Some(("a1", "r1")));
        assert!(matches!(c.get::<Value>("/api/x"), Err(Error::Status(503))));
        assert!(c.signed_in());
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
        assert_eq!(c.pairing_status("p1").unwrap(), PairingStatus::Pending);
        assert_eq!(c.pairing_status("p3").unwrap(), PairingStatus::Over);
        assert_eq!(c.pairing_status("gone").unwrap(), PairingStatus::Over);
        assert!(!c.signed_in());
        assert_eq!(c.pairing_status("p2").unwrap(), PairingStatus::Approved);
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
    fn an_empty_answer_is_no_value() {
        let base = serve(|_, _, _| (200, String::new()));
        let c = client("empty", &base, Some(("a", "r")));
        assert_eq!(c.get::<Option<i32>>("/api/x").unwrap(), None);
        assert!(matches!(c.get::<Vec<i32>>("/api/x"), Err(Error::Decode(_))));
        cleanup(&c);
    }

    #[test]
    fn what_a_newer_version_wrote_is_kept() {
        let c = client("newer", "http://a", None);
        fs::write(&c.file, r#"{"device_id":"d","server":"http://a","tokens":null,"others":[1]}"#).unwrap();
        c.forget_server().unwrap();
        assert!(fs::read_to_string(&c.file).unwrap().contains(r#""others":[1]"#));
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
