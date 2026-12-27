//! What `fliks-fetch` and `fliks-update` say, and the flags the app leaves for them.

use std::fs;
use std::io;
use std::path::PathBuf;

/// A version that has waited this long is offered on screen.
const OFFERED_AFTER: u64 = 3 * 86400;

pub struct Updates {
    /// The flags: `check`, `now`, `retry`, `off`, `channel`; `manifest`, `seen` and `asked` for the offer.
    pub flags: PathBuf,
    pub status: PathBuf,
    /// The last version `fliks-update` tried.
    pub result: PathBuf,
    /// There while `fliks-update` installs.
    pub installing: PathBuf,
    pub release: PathBuf,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            flags: "/data/fliks/update".into(),
            status: "/run/fliks-fetch/status".into(),
            result: "/data/update/state".into(),
            installing: "/run/fliks-update.installing".into(),
            release: "/etc/fliks/release".into(),
        }
    }
}

impl Updates {
    /// Those of the box's own server; its choices are the system's.
    pub fn server() -> Self {
        Self {
            flags: "/data/fliks/server".into(),
            status: "/run/fliks-fetch/server/status".into(),
            result: "/data/server/update/state".into(),
            installing: "/run/fliks-server.installing".into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    /// Nothing heard from the fetcher.
    #[default]
    Unknown,
    Current,
    Available,
    Checking,
    Downloading(u8),
    Ready,
    /// Handed to `fliks-update`: the box restarts by itself.
    Installing,
    Failed(Reason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Refused,
    NoSource,
    /// The site answers, and has none for this model.
    Unpublished,
    Install,
    ServerOld,
    ServerAway,
    /// The box's own server needs a newer system.
    SystemOld,
    Space,
    Download,
    Damaged,
}

/// What `fliks-update` missed on trial when it went back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    App,
    Storage,
    Network,
    Source,
    Server,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Installed,
    Failed,
    /// `None`: a hang or a power cut left no reason.
    Returned(Option<Why>),
}

/// The last version `fliks-update` tried.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tried {
    pub version: String,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Update {
    pub installed: String,
    pub state: State,
    pub tried: Option<Tried>,
    pub automatic: bool,
    pub beta: bool,
}

fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
}

/// `None` while a version is on trial.
fn tried(result: &str) -> Option<Tried> {
    let why = || {
        value(result, "why").and_then(|w| match w {
            "app" => Some(Why::App),
            "data" => Some(Why::Storage),
            "net" => Some(Why::Network),
            "source" => Some(Why::Source),
            "server" => Some(Why::Server),
            _ => None,
        })
    };
    let outcome = match value(result, "result")? {
        "ok" => Outcome::Installed,
        "failed" => Outcome::Failed,
        "returned" => Outcome::Returned(why()),
        _ => return None,
    };
    Some(Tried { version: value(result, "version")?.into(), outcome })
}

impl Update {
    /// The reason, if the last update was gone back from.
    pub fn went_back(&self) -> Option<Option<Why>> {
        match self.tried.as_ref()?.outcome {
            Outcome::Returned(why) => Some(why),
            _ => None,
        }
    }
}

fn state(status: &str) -> State {
    let reason = value(status, "reason").map(|r| match r {
        "refused" => Reason::Refused,
        "no_source" => Reason::NoSource,
        "unpublished" => Reason::Unpublished,
        "failed" => Reason::Install,
        "server_old" => Reason::ServerOld,
        "server_away" => Reason::ServerAway,
        "system_old" => Reason::SystemOld,
        "space" => Reason::Space,
        "oversized" | "corrupted" => Reason::Damaged,
        _ => Reason::Download,
    });
    let percent = || value(status, "percent").and_then(|p| p.parse().ok()).unwrap_or(0);
    match (value(status, "state"), reason) {
        (Some("checking"), _) => State::Checking,
        (Some("downloading"), _) => State::Downloading(percent()),
        (Some("ready"), _) => State::Ready,
        (Some("idle" | "error"), Some(reason)) => State::Failed(reason),
        (Some("idle"), None) if value(status, "version").is_some() => State::Available,
        (Some("idle"), None) => State::Current,
        _ => State::Unknown,
    }
}

impl Updates {
    pub fn read(&self) -> Update {
        let read = |path: &PathBuf| fs::read_to_string(path).unwrap_or_default();
        Update {
            installed: value(&read(&self.release), "VERSION").unwrap_or_default().into(),
            state: if self.flags.join("bundle.tar").exists() || self.installing.exists() {
                State::Installing
            } else {
                match state(&read(&self.status)) {
                    // Asked again, and not heard yet: the failure is the one of before.
                    State::Failed(_) if ["check", "now", "retry"].iter().any(|flag| self.flags.join(flag).exists()) => State::Checking,
                    state => state,
                }
            },
            tried: tried(&read(&self.result)),
            automatic: !self.flags.join("off").exists(),
            beta: read(&self.flags.join("channel")).trim() == "beta",
        }
    }

    /// The version to ask about at `now`, in seconds: found three days ago or more, and not asked about today.
    /// Kept from the last start: the fetcher has not looked yet at power-on.
    pub fn due_offer(&self, now: u64) -> Option<String> {
        let read = |name| fs::read_to_string(self.flags.join(name)).unwrap_or_default();
        let seen = read("seen");
        let (version, since) = seen.split_once(' ')?;
        let waiting = now.saturating_sub(since.trim().parse().ok()?) >= OFFERED_AFTER
            && self.flags.join("manifest").exists()
            && !self.flags.join("bundle.tar").exists()
            && !self.installing.exists()
            && value(&fs::read_to_string(&self.release).unwrap_or_default(), "VERSION") != Some(version)
            && read("asked") != format!("{version} {}", now / 86400);
        waiting.then(|| version.into())
    }

    /// Asked today: not again before tomorrow.
    pub fn offered(&self, version: &str, now: u64) -> io::Result<()> {
        self.flag("asked", &format!("{version} {}", now / 86400))
    }

    fn flag(&self, name: &str, text: &str) -> io::Result<()> {
        fs::create_dir_all(&self.flags)?;
        fs::write(self.flags.join(name), text)
    }

    pub fn check(&self) -> io::Result<()> {
        self.flag("check", "")
    }

    pub fn install_now(&self) -> io::Result<()> {
        self.flag("now", "")
    }

    pub fn retry(&self) -> io::Result<()> {
        self.flag("retry", "")
    }

    pub fn set_automatic(&self, on: bool) -> io::Result<()> {
        match on {
            true => fs::remove_file(self.flags.join("off")).or_else(|e| match e.kind() {
                io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            }),
            false => self.flag("off", ""),
        }
    }

    /// The new channel is asked at once.
    pub fn set_beta(&self, on: bool) -> io::Result<()> {
        self.flag("channel", if on { "beta" } else { "stable" })?;
        self.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_fetcher_says() {
        assert_eq!(state(""), State::Unknown);
        assert_eq!(state("state=idle\n"), State::Current);
        assert_eq!(state("state=idle\nversion=1.2.0\n"), State::Available);
        assert_eq!(state("state=idle\nversion=1.2.0\nreason=failed\n"), State::Failed(Reason::Install));
        assert_eq!(state("state=error\nreason=corrupted\n"), State::Failed(Reason::Damaged));
        assert_eq!(state("state=downloading\nversion=1.2.0\npercent=45\n"), State::Downloading(45));
    }

    #[test]
    fn the_last_try_is_read() {
        let back = "result=returned\nversion=1.2.0\ntries=1\nwhy=net\n";
        let update = Update { tried: tried(back), ..Update::default() };
        assert_eq!(update.tried.as_ref().map(|t| t.version.as_str()), Some("1.2.0"));
        assert_eq!(update.went_back(), Some(Some(Why::Network)));
        // A hang leaves no reason, and a newer updater may name one this app does not know.
        for text in ["result=returned\nversion=1.2.0\n", "result=returned\nversion=1.2.0\nwhy=moon\n"] {
            assert_eq!(Update { tried: tried(text), ..Update::default() }.went_back(), Some(None), "{text}");
        }
        assert_eq!(tried("version=1.2.0\ntries=1\n"), None);
        assert_eq!(Update { tried: tried("result=ok\nversion=1.2.0\n"), ..Update::default() }.went_back(), None);
    }

    #[test]
    fn an_update_is_offered_after_three_days_and_once_a_day() {
        let root = std::env::temp_dir().join(format!("fliks-offer-{}", std::process::id()));
        let updates = Updates {
            flags: root.join("update"),
            status: root.join("status"),
            result: root.join("state"),
            installing: root.join("installing"),
            release: root.join("release"),
        };
        fs::create_dir_all(&updates.flags).unwrap();
        fs::write(&updates.release, "VERSION=1.0.0\n").unwrap();
        fs::write(updates.flags.join("seen"), "1.1.0 0").unwrap();
        let day = |d: u64| d * 86400 + 60;
        assert_eq!(updates.due_offer(day(3)), None, "nothing on offer any more");
        fs::write(updates.flags.join("manifest"), "").unwrap();
        assert_eq!(updates.due_offer(day(2)), None);
        assert_eq!(updates.due_offer(day(3)).as_deref(), Some("1.1.0"));
        updates.offered("1.1.0", day(3)).unwrap();
        assert_eq!(updates.due_offer(day(3)), None);
        assert_eq!(updates.due_offer(day(4)).as_deref(), Some("1.1.0"));
        fs::write(&updates.installing, "").unwrap();
        assert_eq!(updates.due_offer(day(5)), None);
        fs::remove_file(&updates.installing).unwrap();
        fs::write(&updates.release, "VERSION=1.1.0\n").unwrap();
        assert_eq!(updates.due_offer(day(5)), None, "installed");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flags_are_files() {
        let root = std::env::temp_dir().join(format!("fliks-updates-{}", std::process::id()));
        let updates = Updates {
            flags: root.join("update"),
            status: root.join("status"),
            result: root.join("state"),
            installing: root.join("installing"),
            release: root.join("release"),
        };
        updates.set_automatic(true).unwrap();
        assert!(updates.read().automatic && !updates.read().beta);
        updates.set_automatic(false).unwrap();
        updates.set_beta(true).unwrap();
        let read = updates.read();
        assert!(!read.automatic && read.beta && updates.flags.join("check").exists());
        fs::write(&updates.status, "state=error\nreason=space\n").unwrap();
        assert_eq!(updates.read().state, State::Checking);
        fs::remove_file(updates.flags.join("check")).unwrap();
        assert_eq!(updates.read().state, State::Failed(Reason::Space));
        fs::write(&updates.installing, "").unwrap();
        assert_eq!(updates.read().state, State::Installing);
        fs::remove_dir_all(root).unwrap();
    }
}
