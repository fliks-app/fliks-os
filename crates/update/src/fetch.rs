//! The rules: what to fetch, from where, and when to hand it to the updater.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fliks_core::api::{Client, Error};
use ureq::tls::TlsConfig;

/// The box's own server, as the app signs in to it.
const OWN: &str = "http://127.0.0.1:4848";
/// As `fliks-update` names it.
pub const SERVER_MODEL: &str = if cfg!(target_arch = "aarch64") { "server-arm64" } else { "server-x86_64" };
const EVERY: u64 = 6 * 3600;
const JITTER: u64 = 3600;
const IDLE: u64 = 2 * 3600;
const TRIES: u32 = 3;
/// Room `fliks-update` needs beside the bundle to unpack a boot image.
const UNPACK: u64 = 150 << 20;
/// A manifest is a few hundred bytes.
const SMALL: u64 = 64 << 10;
/// Also how long a stalled line holds a step: the next one resumes.
const WHOLE_DOWNLOAD: Duration = Duration::from_secs(15 * 60);
/// A server that stalls here must not outlast the trial of a new system.
const MANIFEST_DOWNLOAD: Duration = Duration::from_secs(60);
/// The longest a server that is preparing the bundle is left alone.
const LONGEST_WAIT: u64 = 15 * 60;
/// After a download that got nowhere.
const HOLD: u64 = 3600;
/// How long the site's certificate may fail before the box goes without it, in seconds.
const UNCERTIFIED_AFTER: u64 = 7 * 86400;

/// What is brought.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    System,
    /// The box's own server: only on a box that has one, or was asked for one.
    Server,
}

pub struct Config {
    pub kind: Kind,
    pub etc: PathBuf,
    /// The app's folder: the session, and `update` with the choices of the settings (`channel`, `off`).
    pub data: PathBuf,
    /// Where the app asks and the bundle comes: `check`, `now`, `retry`.
    pub update: PathBuf,
    /// The folder of the box's own server.
    pub server: PathBuf,
    /// What `fliks-update` says of the last version it tried.
    pub result: PathBuf,
    pub run: PathBuf,
    pub app_run: PathBuf,
    /// There while `/data` is damaged: the updater then refuses every bundle.
    pub damaged: PathBuf,
    /// There while `fliks-update` installs.
    pub installing: PathBuf,
    /// There once the clock was set from the network.
    pub synced: PathBuf,
    pub url: String,
    /// Where a session with the box's own server points.
    pub own: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            kind: Kind::System,
            etc: "/etc".into(),
            data: "/data/fliks".into(),
            update: "/data/fliks/update".into(),
            server: "/data/server".into(),
            result: "/data/update/state".into(),
            run: "/run/fliks-fetch".into(),
            app_run: "/run/fliks".into(),
            damaged: "/run/fliks-data.state".into(),
            installing: "/run/fliks-update.installing".into(),
            synced: "/run/systemd/timesync/synchronized".into(),
            url: fliks_core::UPDATE_SITE.into(),
            own: OWN.into(),
        }
    }
}

impl Config {
    pub fn server() -> Self {
        Self {
            kind: Kind::Server,
            update: "/data/fliks/server".into(),
            result: "/data/server/update/state".into(),
            run: "/run/fliks-fetch/server".into(),
            installing: "/run/fliks-server.installing".into(),
            ..Self::default()
        }
    }

    /// On this box now; nothing before the first server.
    fn version(&self) -> Option<(u32, u32, u32)> {
        match self.kind {
            Kind::System => self.system(),
            Kind::Server => match fs::read_link(self.server.join("current.squashfs")) {
                Ok(file) => number(file.file_stem()?.to_str()?),
                Err(_) => Some((0, 0, 0)),
            },
        }
    }

    fn system(&self) -> Option<(u32, u32, u32)> {
        values(&read(self.etc.join("fliks/release"))).get("VERSION").and_then(|v| number(v))
    }
}

pub struct Now {
    /// Seconds since the start: the box has no clock to trust.
    pub uptime: u64,
    /// The wall clock, in seconds: only to count the days a version has waited.
    pub time: u64,
    /// The app gave up after crashing in a loop: nobody is watching.
    pub app_failed: bool,
}

/// `key=value` lines; other lines are kept apart.
fn values(text: &str) -> HashMap<&str, &str> {
    text.lines().filter_map(|l| l.split_once('=')).collect()
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn number(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.split('.').map(|p| p.bytes().all(|b| b.is_ascii_digit()).then(|| p.parse().ok()).flatten());
    let n = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(n)
}

#[derive(Debug)]
struct Manifest {
    version: String,
    min_server: Option<String>,
    min_os: Option<String>,
    url: String,
    size: u64,
    /// Name and sha256 of each member of the bundle.
    sums: Vec<(String, String)>,
    text: Vec<u8>,
}

/// Why nothing is fetched, as written in the status file.
type Reason = &'static str;

struct Device<'a> {
    cfg: &'a Config,
    model: String,
    channel: &'static str,
    /// The server the box is signed in to, if any.
    server: Option<Client>,
    /// Whether the site's certificate counts: a probe only asks if anything answers.
    certify: bool,
}

impl<'a> Device<'a> {
    fn open(cfg: &'a Config) -> Self {
        let model = match cfg.kind {
            Kind::System => values(&read(cfg.etc.join("fliks-device"))).get("model").unwrap_or(&"").to_string(),
            Kind::Server => SERVER_MODEL.into(),
        };
        let channel = if read(cfg.data.join("update/channel")).trim() == "beta" { "beta" } else { "stable" };
        let session = cfg.data.join("config/fliks-tv/session.json");
        // `open` creates a missing session: not ours to do.
        let server = session.exists().then(|| Client::open(session).ok()).flatten();
        Self { cfg, model, channel, server: server.filter(Client::signed_in), certify: true }
    }

    fn path(&self, file: &str) -> String {
        format!("{}/{}/{file}", self.model, self.channel)
    }

    /// The last release signed with an old key, kept at a fixed address for a box that missed the change.
    fn bridge(&self) -> Option<(Manifest, Vec<u8>)> {
        let (manifest, sig) = self.published(false, "bridge").ok()?;
        let m = self.verified(&manifest, &sig)?;
        (number(&m.version) > self.cfg.version()).then_some((m, sig))
    }

    fn request(&self, url: &str, from: u64, whole: Duration, certified: bool) -> Option<ureq::http::Response<ureq::Body>> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(TlsConfig::builder().disable_verification(!certified).build())
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_global(Some(whole))
            .user_agent("fliks")
            .http_status_as_error(false)
            .build()
            .into();
        let mut req = agent.get(url).header("Accept-Encoding", "identity");
        if from > 0 {
            req = req.header("Range", format!("bytes={from}-"));
        }
        req.call().ok()
    }

    /// The certificate keeps an old answer from hiding a newer one. Not before the clock is right, nor after days of
    /// failures: a box must still get out, and the signature protects the content anyway.
    fn site(&self, url: &str) -> Option<ureq::http::Response<ureq::Body>> {
        if self.certify && self.cfg.synced.exists() {
            let mark = self.cfg.update.join("uncertified");
            if let Some(res) = self.request(url, 0, MANIFEST_DOWNLOAD, true) {
                take(&mark);
                return Some(res);
            }
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let Some(since) = read(&mark).trim().parse::<u64>().ok() else {
                let _ = fs::create_dir_all(&self.cfg.update).and_then(|()| fs::write(&mark, now.to_string()));
                return None;
            };
            if now.saturating_sub(since) < UNCERTIFIED_AFTER {
                return None;
            }
        }
        self.request(url, 0, MANIFEST_DOWNLOAD, false)
    }

    fn server_get(&self, file: &str, from: u64, whole: Duration) -> Option<ureq::http::Response<ureq::Body>> {
        self.server.as_ref()?.download(&format!("/api/box/update/{file}"), from, whole).ok()
    }

    /// The signed manifest of one source, at `<model>/<folder>/`.
    fn published(&self, server: bool, folder: &str) -> Result<(Vec<u8>, Vec<u8>), Reason> {
        let get = |file: &str| {
            let path = format!("{}/{folder}/{file}", self.model);
            let res = if server { self.server_get(&path, 0, MANIFEST_DOWNLOAD) } else { self.site(&format!("{}/v1/{path}", self.cfg.url)) };
            let res = res.ok_or("no_source")?;
            // Only the site tells what exists: a server may be too old to be asked.
            match res.status().as_u16() {
                200 => {}
                404 if !server => return Err("unpublished"),
                _ => return Err("no_source"),
            }
            let mut body = Vec::new();
            res.into_body().into_reader().take(SMALL).read_to_end(&mut body).map_err(|_| "no_source")?;
            Ok(body)
        };
        Ok((get("manifest")?, get("manifest.sig")?))
    }

    /// Whether a key of this image signed it.
    fn signed(&self, manifest: &[u8], sig: &[u8]) -> bool {
        let file = self.cfg.run.join("manifest");
        let sig_file = self.cfg.run.join("manifest.sig");
        if fs::write(&file, manifest).and_then(|()| fs::write(&sig_file, sig)).is_err() {
            return false;
        }
        ["fliks/update.pub", "fliks/update-spare.pub"].iter().any(|key| {
            Command::new("openssl")
                .args(["dgst", "-sha256", "-verify"])
                .arg(self.cfg.etc.join(key))
                .arg("-signature")
                .args([&sig_file, &file])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
    }

    /// Nothing in a manifest is read before this.
    fn verified(&self, manifest: &[u8], sig: &[u8]) -> Option<Manifest> {
        if !self.signed(manifest, sig) {
            return None;
        }
        let text = std::str::from_utf8(manifest).ok()?;
        let v = values(text);
        let release = read(self.cfg.etc.join("fliks/release"));
        let variant = values(&release).get("VARIANT").copied();
        let wanted = [
            ("format", Some("1")),
            ("kind", Some(if self.cfg.kind == Kind::Server { "server" } else { "os" })),
            ("model", Some(&*self.model)),
            ("variant", variant),
        ];
        if wanted.iter().any(|(key, value)| v.get(key).copied() != *value) {
            return None;
        }
        // Names go to tar as arguments.
        let plain = |n: &str| !n.starts_with('-') && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        let sums: Vec<_> = text
            .lines()
            .filter_map(|l| l.split_once("  "))
            .filter(|(sum, name)| sum.len() == 64 && plain(name))
            .map(|(sum, name)| (name.into(), sum.into()))
            .collect();
        let url = v.get("url")?.to_string();
        let version = v.get("version")?.to_string();
        number(&version)?;
        let size = v.get("size")?.parse().ok()?;
        let min_server = v.get("min_server").map(|s| s.to_string());
        let min_os = v.get("min_os").map(|s| s.to_string());
        (!sums.is_empty()).then(|| Manifest { version, min_server, min_os, url, size, sums, text: manifest.to_vec() })
    }

    /// The newest signed of the internet's and the server's: an old answer from one hides nothing.
    fn latest(&self) -> Result<(Manifest, Vec<u8>), Reason> {
        let mut reason = "no_source";
        let mut newest: Option<(Manifest, Vec<u8>)> = None;
        for server in [false, true] {
            let (manifest, sig) = match self.published(server, self.channel) {
                Ok(both) => both,
                Err("unpublished") => {
                    reason = "unpublished";
                    continue;
                }
                Err(_) => continue,
            };
            let found = match self.verified(&manifest, &sig) {
                Some(m) => Some((m, sig)),
                // Only the site, and only for a key this image does not know: never a wrong model or variant.
                None if !server && !self.signed(&manifest, &sig) => self.bridge(),
                None => None,
            };
            match found {
                Some((m, sig)) if newest.as_ref().is_none_or(|(n, _)| number(&m.version) > number(&n.version)) => newest = Some((m, sig)),
                Some(_) => {}
                None => reason = "refused",
            }
        }
        newest.ok_or(reason)
    }

    /// Why this version is not for the box now.
    fn unwanted(&self, m: &Manifest, app_failed: bool) -> Option<Reason> {
        let running = self.cfg.version();
        if running.is_none_or(|running| number(&m.version).is_none_or(|v| v <= running)) {
            return Some("current");
        }
        let result = read(&self.cfg.result);
        let result = values(&result);
        if result.get("version") == Some(&&*m.version) {
            let tries: u32 = result.get("tries").and_then(|t| t.parse().ok()).unwrap_or(0);
            let forgiven = read(self.cfg.update.join("forgiven"));
            let forgiven = forgiven.split_once(' ').filter(|f| f.0 == m.version).and_then(|f| f.1.trim().parse().ok());
            if tries >= TRIES + forgiven.unwrap_or(0) {
                return Some("failed");
            }
        }
        if m.min_os.as_deref().is_some_and(|min| number(min).is_none_or(|min| self.cfg.system().is_none_or(|os| os < min))) {
            return Some("system_old");
        }
        // A box whose app gave up takes the fix first.
        let min = m.min_server.as_deref().and_then(number).filter(|_| !app_failed)?;
        // Without a server there is nothing to break.
        let server = self.server.as_ref()?;
        match server.get::<HashMap<String, String>>("/api/system/version") {
            // A `-dev` server has every feature.
            Ok(a) if a.get("version").is_some_and(|v| v.ends_with("-dev") || number(v).is_some_and(|v| v >= min)) => None,
            Ok(_) | Err(Error::Status(404)) => Some("server_old"),
            Err(_) => Some("server_away"),
        }
    }
}

/// The engine of the box's own server.
const ENGINE: &str = "http://127.0.0.1:4850";

/// What the box's own server says, `watched`, `ready` or `liveness`. It may have been broken into: ten seconds, few bytes.
/// `None`: it does not say whether someone watches.
pub fn ask(server: &Path, what: &str) -> Option<bool> {
    if what == "watched" {
        return watched(server, ENGINE);
    }
    // The first one reads the database and asks for no account.
    let path = if what == "ready" { "auth/setup" } else { "system/liveness" };
    Some(local(10).get(format!("{OWN}/api/{path}")).call().is_ok_and(|res| res.status() == 200))
}

fn local(seconds: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(seconds))).max_redirects(0).build().into()
}

/// Films, live TV and recordings: a yes from one is enough, a no takes all three.
pub(crate) fn watched(server: &Path, engine: &str) -> Option<bool> {
    let token = fliks_files::read_inside(&server.join("app"), "conf/.engine-token", 256).unwrap_or_default();
    let token = token.trim();
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let agent = local(3);
    let going = |list: &str| -> Option<bool> {
        let res = match agent.get(format!("{engine}/v1/{list}")).header("Authorization", format!("Bearer {token}")).call() {
            // A server from before live TV.
            Err(ureq::Error::StatusCode(404)) if list != "sessions" => return Some(false),
            res => res.ok()?,
        };
        let mut body = Vec::new();
        res.into_body().into_reader().take(256 << 10).read_to_end(&mut body).ok()?;
        // A recording that ended stays listed until the server has taken it.
        let all: Vec<serde_json::Value> = serde_json::from_slice(&body).ok()?;
        Some(all.iter().any(|one| one["state"] != "ended"))
    };
    let said = ["sessions", "live", "live/recordings"].map(going);
    if said.contains(&Some(true)) { Some(true) } else { said.into_iter().collect::<Option<Vec<_>>>().map(|_| false) }
}

/// Is there a source to update from? The updater asks before and after an update.
/// The box's own server is none: its failure must not send a system back.
pub fn probe(cfg: &Config) -> bool {
    // A system must not be sent back for a certificate it can live with.
    let b = Device { certify: false, ..Device::open(cfg) };
    let own = b.server.as_ref().and_then(Client::server).is_some_and(|server| server == cfg.own);
    b.published(false, b.channel).is_ok() || !own && b.published(true, b.channel).is_ok()
}

/// What survives between two steps, until the box restarts.
#[derive(Default)]
struct Memory {
    next_check: u64,
    /// The idle file's time, and when it was first seen.
    idle: (u64, u64),
    now: bool,
    verified: bool,
    held_until: u64,
}

impl Memory {
    fn load(cfg: &Config) -> Self {
        let text = read(cfg.run.join("memory"));
        let v = values(&text);
        let get = |k| v.get(k).and_then(|n| n.parse().ok()).unwrap_or(0);
        Self {
            next_check: get("next_check"),
            idle: (get("mtime"), get("seen")),
            now: get("now") == 1,
            verified: get("verified") == 1,
            held_until: get("held"),
        }
    }

    fn save(&self, cfg: &Config) -> io::Result<()> {
        let Self { next_check, idle: (mtime, seen), now, verified, held_until } = self;
        let text = format!(
            "next_check={next_check}\nmtime={mtime}\nseen={seen}\nnow={}\nverified={}\nheld={held_until}\n",
            *now as u8, *verified as u8
        );
        fs::write(cfg.run.join("memory"), text)
    }
}

/// Written aside then renamed: the app never reads half a file.
fn status(cfg: &Config, state: &str, version: &str, more: &str) -> io::Result<()> {
    let tmp = cfg.run.join("status.new");
    let version = if version.is_empty() { String::new() } else { format!("version={version}\n") };
    fs::write(&tmp, format!("state={state}\n{version}{more}"))?;
    fs::rename(tmp, cfg.run.join("status"))
}

/// Present while nothing plays; its time is when the box was last used.
fn idle_file(cfg: &Config) -> Option<u64> {
    let time = fs::metadata(cfg.app_run.join("idle")).and_then(|m| m.modified()).ok()?;
    time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_nanos() as u64)
}

fn take(path: &Path) -> bool {
    fs::remove_file(path).is_ok()
}

/// One pass: check when due, download while idle, hand over after two idle hours.
pub fn step(cfg: &Config, now: &Now) -> io::Result<()> {
    let update = &cfg.update;
    // The first one is asked for by the app, and stays on offer until it is here.
    let wanted = || ["check", "now", "retry", "manifest"].iter().any(|file| update.join(file).exists());
    let off = cfg.kind == Kind::Server && !cfg.server.join("on").exists();
    // Turned off, a new one could not be tried, nor the old one brought back.
    let resting = off && cfg.server.join("current.squashfs").symlink_metadata().is_ok();
    if off && !resting && !wanted() {
        return Ok(());
    }
    if resting || cfg.damaged.exists() {
        // Still taken: `fliks-fetch.path` restarts the service for as long as one is there.
        for flag in ["check", "now", "retry"] {
            take(&update.join(flag));
        }
        return Ok(());
    }
    fs::create_dir_all(update)?;
    fs::create_dir_all(&cfg.run)?;
    let mut mem = Memory::load(cfg);
    let check = take(&update.join("check"));
    let pressed = take(&update.join("now"));
    mem.now |= pressed;
    let retry = take(&update.join("retry"));
    if retry {
        let result = read(&cfg.result);
        let result = values(&result);
        if let (Some(version), Some(tries)) = (result.get("version"), result.get("tries").and_then(|t| t.parse::<u32>().ok())) {
            // Three more from where it stands.
            fs::write(update.join("forgiven"), format!("{version} {tries}"))?;
        }
    }
    let idle = idle_file(cfg);
    match idle {
        Some(time) if time != mem.idle.0 => mem.idle = (time, now.uptime),
        Some(_) => {}
        None => mem.idle = (0, 0),
    }
    // Something plays: "Update now" no longer holds.
    if idle.is_none() && !now.app_failed {
        mem.now = false;
    }
    let result = read(&cfg.result);
    let trial = values(&result).contains_key("version") && !values(&result).contains_key("result");
    // The updater has a bundle, or the running version is not settled.
    let done = if update.join("bundle.tar").exists() || cfg.installing.exists() || trial {
        Ok(())
    } else {
        advance(cfg, now, &mut mem, check || retry || pressed)
    };
    mem.save(cfg)?;
    done
}

fn advance(cfg: &Config, now: &Now, mem: &mut Memory, asked: bool) -> io::Result<()> {
    let update = &cfg.update;
    let (offer, offer_sig, part) = (update.join("manifest"), update.join("manifest.sig"), update.join("bundle.part"));
    let b = Device::open(cfg);
    let forget = || {
        for file in [&offer, &offer_sig, &part] {
            take(file);
        }
    };

    if asked || now.uptime >= mem.next_check {
        status(cfg, "checking", "", "")?;
        let mut random = [0; 8];
        fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
        mem.next_check = now.uptime + EVERY + u64::from_ne_bytes(random) % JITTER;
        match b.latest() {
            Ok((m, sig)) => match b.unwanted(&m, now.app_failed) {
                // The part and the offer wait for the server to come back.
                Some("server_away") => status(cfg, "idle", &m.version, "reason=server_away\n")?,
                Some(reason) => {
                    forget();
                    mem.now = false;
                    match reason {
                        "current" => status(cfg, "idle", "", "")?,
                        _ => status(cfg, "idle", &m.version, &format!("reason={reason}\n"))?,
                    }
                }
                None => {
                    if fs::read(&offer).ok().as_deref() != Some(&*m.text) {
                        forget();
                        mem.verified = false;
                        mem.held_until = 0;
                    }
                    fs::write(&offer, &m.text)?;
                    fs::write(&offer_sig, sig)?;
                    // The app offers it on screen after some days, counted from the first sight of it.
                    let seen = update.join("seen");
                    if cfg.kind == Kind::System && read(&seen).split(' ').next() != Some(&m.version) {
                        fs::write(seen, format!("{} {}", m.version, now.time))?;
                    }
                    status(cfg, "idle", &m.version, "")?;
                }
            },
            // What was already found stays on offer.
            Err(reason) => {
                eprintln!("<4>fliks-fetch: {reason}");
                status(cfg, "error", "", &format!("reason={reason}\n"))?;
            }
        }
    }

    let (Ok(text), Ok(sig)) = (fs::read(&offer), fs::read(&offer_sig)) else {
        mem.now = false;
        return Ok(());
    };
    // Verified again: the app's user can write these files.
    let Some(m) = b.verified(&text, &sig) else {
        forget();
        return Ok(());
    };

    // Nobody can press "Update now" on a box whose app gave up.
    let automatic = !cfg.data.join("update/off").exists() || now.app_failed;
    let idle = idle_file(cfg).is_some() || now.app_failed;
    let have = fs::metadata(&part).map(|f| f.len()).ok();
    if !mem.verified || have != Some(m.size) {
        mem.verified = false;
        if !idle || !(automatic || mem.now) || now.uptime < mem.held_until && !asked {
            return Ok(());
        }
        let before = have.unwrap_or(0);
        match fetch(&b, &m, &part, now.app_failed) {
            Ok(None) => mem.verified = true,
            // No error: the server is still bringing the bundle over.
            Ok(Some(wait)) => {
                mem.held_until = now.uptime + wait;
                return status(cfg, "checking", &m.version, "");
            }
            Err("playing") => return status(cfg, "idle", &m.version, ""),
            Err(reason) => {
                eprintln!("<4>fliks-fetch: {} {reason}", m.version);
                // A wrong bundle waits for the next check: anyone on the path can send one.
                if matches!(reason, "corrupted" | "oversized") {
                    take(&part);
                    mem.held_until = mem.next_check;
                } else if reason == "download" && fs::metadata(&part).map_or(0, |f| f.len()) <= before {
                    mem.held_until = now.uptime + HOLD;
                }
                // "Update now" does not retry every minute what cannot work.
                mem.now &= reason == "download";
                return status(cfg, "error", &m.version, &format!("reason={reason}\n"));
            }
        }
    }
    status(cfg, "ready", &m.version, "")?;

    let long_idle = idle_file(cfg) == Some(mem.idle.0) && now.uptime.saturating_sub(mem.idle.1) >= IDLE;
    if now.app_failed || mem.now && idle_file(cfg).is_some() || automatic && long_idle {
        eprintln!("<5>fliks-fetch: installing {}", m.version);
        fs::File::open(&part)?.sync_all()?;
        fs::rename(&part, update.join("bundle.tar"))?;
        // A next try waits for the next check.
        forget();
        mem.now = false;
        mem.verified = false;
    }
    Ok(())
}

/// Completes `part` from the manifest's address, then from the server, and checks it.
/// `Some` is how long a server that is still preparing the bundle asks to wait.
fn fetch(b: &Device, m: &Manifest, part: &Path, app_failed: bool) -> Result<Option<u64>, Reason> {
    let have = || fs::metadata(part).map_or(0, |f| f.len());
    if have() > m.size {
        take(part);
    }
    let dir = part.parent().ok_or("download")?;
    let disk = rustix::fs::statvfs(dir).map_err(|_| "space")?;
    let wanted = (m.size - have()).saturating_add(m.size).saturating_add(UNPACK);
    // The part kept from the box's own server is for this.
    if disk.f_bfree.saturating_mul(disk.f_frsize) < wanted {
        return Err("space");
    }
    let mut preparing = None;
    for server in [false, true] {
        let from = have();
        if from == m.size {
            break;
        }
        // The server's copy is named by version: a resumed part never mixes two.
        let res = if server {
            b.server_get(&b.path(&format!("bundle?version={}", m.version)), from, WHOLE_DOWNLOAD)
        } else {
            // The manifest's sums are signed: the certificate protects nothing here.
            b.request(&m.url, from, WHOLE_DOWNLOAD, false)
        };
        let Some(res) = res else { continue };
        let append = match res.status().as_u16() {
            206 => true,
            200 => false,
            416 => {
                take(part);
                continue;
            }
            503 if server => {
                preparing = res.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
                continue;
            }
            _ => continue,
        };
        receive(b.cfg, m, part, res.into_body().into_reader(), append, app_failed)?;
    }
    if have() != m.size {
        return preparing.map(|wait| Some(wait.min(LONGEST_WAIT))).ok_or("download");
    }
    if !intact(m, part) {
        take(part);
        return Err("corrupted");
    }
    Ok(None)
}

/// Appends what comes, never past the signed size. A cut keeps what arrived.
fn receive(cfg: &Config, m: &Manifest, part: &Path, mut body: impl Read, append: bool, app_failed: bool) -> Result<(), Reason> {
    let mut out = fs::File::options().create(true).write(true).append(append).truncate(!append).open(part).map_err(|_| "space")?;
    let mut have = out.metadata().map_err(|_| "space")?.len();
    let mut buffer = vec![0; 64 << 10];
    let (mut looked, mut shown) = (Instant::now(), u64::MAX);
    loop {
        let percent = have.saturating_mul(100) / m.size.max(1);
        if percent != shown {
            shown = percent;
            let _ = status(cfg, "downloading", &m.version, &format!("percent={percent}\n"));
        }
        if looked.elapsed() >= Duration::from_secs(1) {
            looked = Instant::now();
            if !app_failed && idle_file(cfg).is_none() {
                return Err("playing");
            }
        }
        let n = match body.read(&mut buffer) {
            Ok(0) | Err(_) => return Ok(()),
            Ok(n) => n,
        };
        have += n as u64;
        if have > m.size {
            drop(out);
            take(part);
            return Err("oversized");
        }
        out.write_all(&buffer[..n]).map_err(|_| "space")?;
    }
}

/// The bundle carries the same manifest, and members that match it.
fn intact(m: &Manifest, part: &Path) -> bool {
    let member = |name: &str| {
        let mut tar = Command::new("tar");
        tar.arg("-xOf").arg(part).arg(name).stderr(Stdio::null());
        tar
    };
    member("manifest").output().is_ok_and(|o| o.status.success() && o.stdout == m.text)
        && m.sums.iter().all(|(name, sum)| {
            let Ok(mut tar) = member(name).stdout(Stdio::piped()).spawn() else { return false };
            let Some(out) = tar.stdout.take() else { return false };
            let digest = Command::new("sha256sum").stdin(out).output();
            tar.wait().is_ok_and(|s| s.success()) && digest.is_ok_and(|d| d.stdout.starts_with(sum.as_bytes()))
        })
}
