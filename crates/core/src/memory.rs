//! The audio and subtitle picks remembered per account and title.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Picks {
    pub audio: Option<String>,
    pub subtitle: Option<String>,
}

/// Names an account for what is kept about it.
pub fn account(server: &str, user: Option<i64>) -> String {
    format!("{server}#{}", user.map(|u| u.to_string()).unwrap_or_default())
}

/// Names a title for an account; `user` is unknown until the server has told.
pub fn key(server: &str, user: Option<i64>, media: i64) -> String {
    match user {
        Some(_) => format!("{}#{media}", account(server, user)),
        None => format!("{server}#{media}"),
    }
}

pub struct Memory {
    file: PathBuf,
    titles: BTreeMap<String, Picks>,
}

impl Memory {
    /// An unreadable file only loses what it remembered.
    pub fn open(file: PathBuf) -> Self {
        let titles = fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { file, titles }
    }

    pub fn get(&self, key: &str) -> Picks {
        self.titles.get(key).cloned().unwrap_or_default()
    }

    pub fn change(&mut self, key: &str, change: impl FnOnce(&mut Picks)) -> io::Result<()> {
        change(self.titles.entry(key.into()).or_default());
        self.save()
    }

    /// The picks kept without an account become those of `user`.
    pub fn adopt(&mut self, server: &str, user: i64) -> io::Result<()> {
        let media = |key: &str| key.strip_prefix(server)?.strip_prefix('#')?.parse::<i64>().ok();
        let nobodys: Vec<_> = self.titles.keys().filter_map(|k| Some((k.clone(), media(k)?))).collect();
        if nobodys.is_empty() {
            return Ok(());
        }
        for (old, media) in nobodys {
            if let Some(picks) = self.titles.remove(&old) {
                self.titles.entry(key(server, Some(user), media)).or_insert(picks);
            }
        }
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        let tmp = self.file.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(&self.titles)?)?;
        fs::rename(tmp, &self.file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pick_survives_a_restart() {
        let file = std::env::temp_dir().join(format!("fliks-memory-{}.json", std::process::id()));
        Memory::open(file.clone()).change("s#1", |p| p.audio = Some("fr:main:6".into())).unwrap();
        let memory = Memory::open(file.clone());
        assert_eq!(memory.get("s#1").audio.as_deref(), Some("fr:main:6"));
        assert_eq!(memory.get("s#2"), Picks::default());
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn each_account_has_its_picks_and_the_first_keeps_the_old_ones() {
        let file = std::env::temp_dir().join(format!("fliks-memory-accounts-{}.json", std::process::id()));
        fs::write(&file, r#"{"http://x:80#5":{"audio":"fr","subtitle":null},"http://y#5":{"audio":"en","subtitle":null}}"#).unwrap();
        let mut memory = Memory::open(file.clone());
        memory.adopt("http://x:80", 1).unwrap();
        memory.adopt("http://x:80", 2).unwrap();
        memory.change(&key("http://x:80", Some(2), 5), |p| p.audio = Some("de".into())).unwrap();
        let memory = Memory::open(file.clone());
        let audio = |server, user| memory.get(&key(server, user, 5)).audio;
        assert_eq!(audio("http://x:80", Some(1)).as_deref(), Some("fr"));
        assert_eq!(audio("http://x:80", Some(2)).as_deref(), Some("de"));
        assert_eq!((audio("http://x:80", None), audio("http://y", None).as_deref()), (None, Some("en")));
        fs::remove_file(file).unwrap();
    }
}
