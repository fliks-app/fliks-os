//! The audio and subtitle picks remembered per account and title, and the subtitle delay.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Picks {
    pub audio: Option<String>,
    pub subtitle: Option<String>,
    /// Tenths of a second the subtitles are moved by, by track.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub delays: BTreeMap<String, i32>,
}

impl Picks {
    pub fn set_delay(&mut self, track: String, tenths: i32) {
        if tenths == 0 {
            self.delays.remove(&track);
        } else {
            self.delays.insert(track, tenths);
        }
    }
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

/// Moves what is kept by account or title under `old` to the server's address `new`; true if anything was.
pub fn rekey<T>(kept: &mut BTreeMap<String, T>, old: &str, new: &str) -> bool {
    let prefix = format!("{old}#");
    let keys: Vec<_> = kept.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
    for key in &keys {
        if let Some(value) = kept.remove(key) {
            kept.insert(format!("{new}{}", &key[old.len()..]), value);
        }
    }
    !keys.is_empty()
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

    /// Keeps the picks of a server whose address changed.
    pub fn moved(&mut self, old: &str, new: &str) -> io::Result<()> {
        if rekey(&mut self.titles, old, new) { self.save() } else { Ok(()) }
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
        let mut memory = memory;
        memory.moved("s", "t").unwrap();
        assert_eq!((memory.get("t#1").audio.as_deref(), memory.get("s#1")), (Some("fr:main:6"), Picks::default()));
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_delay_is_found_again_and_zero_forgets_it() {
        let file = std::env::temp_dir().join(format!("fliks-memory-delay-{}.json", std::process::id()));
        fs::write(&file, r#"{"s#1":{"audio":"fr","subtitle":null}}"#).unwrap();
        Memory::open(file.clone()).change("s#1", |p| p.set_delay("fr/ext-4".into(), -5)).unwrap();
        let mut memory = Memory::open(file.clone());
        assert_eq!((memory.get("s#1").delays.get("fr/ext-4"), memory.get("s#1").audio.as_deref()), (Some(&-5), Some("fr")));
        memory.change("s#1", |p| p.set_delay("fr/ext-4".into(), 0)).unwrap();
        assert!(Memory::open(file.clone()).get("s#1").delays.is_empty());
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
