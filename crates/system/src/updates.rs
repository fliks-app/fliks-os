//! What `fliks-fetch` and `fliks-update` say, and the flags the app leaves for them.

use std::fs;
use std::io;
use std::path::PathBuf;

pub struct Updates {
    /// The flags: `check`, `now`, `retry`, `off`, `channel`.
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
    Install,
    ServerOld,
    ServerAway,
    /// The box's own server needs a newer system.
    SystemOld,
    Space,
    Download,
    Damaged,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Update {
    pub installed: String,
    pub state: State,
    /// The last update was gone back from.
    pub returned: bool,
    pub automatic: bool,
    pub beta: bool,
}

fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
}

fn state(status: &str) -> State {
    let reason = value(status, "reason").map(|r| match r {
        "refused" => Reason::Refused,
        "no_source" => Reason::NoSource,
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
            returned: value(&read(&self.result), "result") == Some("returned"),
            automatic: !self.flags.join("off").exists(),
            beta: read(&self.flags.join("channel")).trim() == "beta",
        }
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
