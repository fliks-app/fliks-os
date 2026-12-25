//! The last home page, kept on the card by account: shown before the server answers.

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use fliks_core::api::{Account, Client, Error, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// All of one copy, pictures included.
const BUDGET: usize = 2 * 1024 * 1024;
/// Two writes at once would share the file being written.
static WRITING: Mutex<()> = Mutex::new(());

/// The answers of one read of the page, by request.
#[derive(Default)]
pub struct Answers(Mutex<BTreeMap<String, Value>>);

impl Answers {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Value>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where the home page is read from: the same code reads both.
pub enum Reader<'a> {
    /// Asks, and notes what was answered.
    Server(&'a Client, &'a Answers),
    Card(&'a Answers),
}

impl Reader<'_> {
    pub fn get<T: DeserializeOwned>(&self, kinds: &str, path: &str) -> Result<T> {
        let request = format!("{kinds} {path}");
        let value: Value = match self {
            Self::Server(client, answers) => {
                let value: Value = if kinds.is_empty() { client.get(path)? } else { client.get_of(kinds, path)? };
                answers.lock().insert(request, value.clone());
                value
            }
            Self::Card(answers) => answers.lock().get(&request).cloned().ok_or(Error::Status(404))?,
        };
        serde_json::from_value(value).map_err(|e| Error::Decode(e.to_string()))
    }
}

/// A picture's address, the size asked and its file.
pub type Picture = (String, String, Arc<Vec<u8>>);

/// The first line of the file; the pictures follow it.
#[derive(Serialize, Deserialize)]
struct Header {
    account: String,
    answers: BTreeMap<String, Value>,
    /// Address, size and length of each.
    pictures: Vec<(String, String, usize)>,
}

pub fn dir() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache"));
    cache.join("fliks-tv/home")
}

/// Names the account in use, once the server has told who it is.
pub fn current(client: &Client) -> Option<String> {
    client.signed_in().then_some(())?;
    Some(account(&client.server()?, client.user()?.id))
}

fn account(server: &str, user: i64) -> String {
    format!("{server} {user}")
}

fn file(dir: &Path, account: &str) -> PathBuf {
    let mut hash = DefaultHasher::new();
    account.hash(&mut hash);
    dir.join(format!("{:016x}", hash.finish()))
}

/// The copy of `account`, never another's; none where it cannot be read whole.
pub fn read(dir: &Path, account: &str) -> Option<(Answers, Vec<Picture>)> {
    let bytes = fs::read(file(dir, account)).ok()?;
    let end = bytes.iter().position(|&b| b == b'\n')?;
    let header: Header = serde_json::from_slice(&bytes[..end]).ok()?;
    if header.account != account {
        return None;
    }
    let mut rest = &bytes[end + 1..];
    let mut pictures = Vec::new();
    for (url, size, length) in header.pictures {
        let (picture, after) = rest.split_at_checked(length)?;
        pictures.push((url, size, Arc::new(picture.to_vec())));
        rest = after;
    }
    Some((Answers(Mutex::new(header.answers)), pictures))
}

/// Whether what was asked at `turn` for `account` is still that account's to keep.
pub fn still(client: &Client, turn: u64, account: &str) -> bool {
    client.turn() == turn && current(client).as_deref() == Some(account)
}

/// Writes the copy if it changed, whole or not at all; pictures that no longer fit are left out.
/// `still` is asked under the lock removal takes: a copy removed meanwhile does not come back.
pub fn write(dir: &Path, account: &str, answers: &Answers, pictures: &[Picture], still: impl FnOnce() -> bool) -> io::Result<()> {
    let _one = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    if !still() {
        return Ok(());
    }
    let path = file(dir, account);
    let mut header = Header { account: account.into(), answers: answers.lock().clone(), pictures: Vec::new() };
    let mut size = serde_json::to_vec(&header)?.len();
    let mut files = Vec::new();
    for (url, of, bytes) in pictures {
        // Its line in the header, roughly, and its file.
        let cost = url.len() + of.len() + 16 + bytes.len();
        if size + cost < BUDGET {
            size += cost;
            header.pictures.push((url.clone(), of.clone(), bytes.len()));
            files.push(bytes);
        }
    }
    let mut out = serde_json::to_vec(&header)?;
    out.push(b'\n');
    files.iter().for_each(|bytes| out.extend_from_slice(bytes));
    if out.len() > BUDGET {
        return fs::remove_file(path).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) });
    }
    if fs::read(&path).is_ok_and(|old| old == out) {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    let new = path.with_extension("tmp");
    let mut file = fs::File::create(&new)?;
    file.write_all(&out)?;
    file.sync_all()?;
    fs::rename(new, path)
}

/// Removes the copy of every account no longer signed in here.
pub fn keep(dir: &Path, accounts: &[Account]) {
    let _one = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let held = accounts.iter().filter_map(|a| Some(file(dir, &account(&a.server, a.user.as_ref()?.id))));
    let held: Vec<PathBuf> = held.collect();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if !held.contains(&entry.path())
            && let Err(e) = fs::remove_file(entry.path())
        {
            eprintln!("home copy not removed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fliks-copy-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn answers(title: &str) -> Answers {
        let answers = Answers::default();
        answers.lock().insert(" /api/x".into(), serde_json::json!([title]));
        answers
    }

    fn picture(length: usize) -> Picture {
        ("/p".into(), "thumb".into(), Arc::new(vec![b'\n'; length]))
    }

    #[test]
    fn a_copy_asked_before_a_sign_out_is_not_written_after_it() {
        let dir = temp("out");
        fs::create_dir_all(&dir).unwrap();
        let session = dir.join("session.json");
        let signed = serde_json::json!({"device_id": "d", "server": "http://127.0.0.1:1",
            "tokens": {"accessToken": "a", "refreshToken": "r"}, "user": {"id": 1, "username": "a", "avatar": null}});
        fs::write(&session, signed.to_string()).unwrap();
        let client = Client::open(session).unwrap();
        let (turn, me) = (client.turn(), current(&client).unwrap());
        assert!(still(&client, turn, &me));
        let _ = client.sign_out(None);
        write(&dir, &me, &answers("Film"), &[], || still(&client, turn, &me)).unwrap();
        assert!(read(&dir, &me).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_copy_is_read_by_its_account_only_and_goes_with_it() {
        let dir = temp("own");
        let (one, two) = (account("http://a", 1), account("http://a", 2));
        write(&dir, &one, &answers("Film"), &[picture(3)], || true).unwrap();
        let (read_back, pictures) = read(&dir, &one).unwrap();
        assert_eq!(Reader::Card(&read_back).get::<Vec<String>>("", "/api/x").unwrap(), ["Film"]);
        assert_eq!(pictures, [picture(3)]);
        assert!(read(&dir, &two).is_none());
        // Another account's file under this one's name is still not shown.
        fs::copy(file(&dir, &one), file(&dir, &two)).unwrap();
        assert!(read(&dir, &two).is_none());
        let signed_in = |user| Account { server: "http://a".into(), user: serde_json::from_value(user).ok(), current: false };
        keep(&dir, &[signed_in(serde_json::json!({"id": 1, "username": "a", "avatar": null}))]);
        assert!(read(&dir, &one).is_some() && !file(&dir, &two).exists());
        keep(&dir, &[]);
        assert!(read(&dir, &one).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_copy_is_written_when_it_changed_and_never_past_its_budget() {
        use std::os::unix::fs::MetadataExt;
        let (dir, me) = (temp("budget"), account("http://a", 1));
        let inode = || fs::metadata(file(&dir, &me)).unwrap().ino();
        write(&dir, &me, &answers("Film"), &[], || true).unwrap();
        let first = inode();
        write(&dir, &me, &answers("Film"), &[], || true).unwrap();
        assert_eq!(inode(), first, "not written again");
        write(&dir, &me, &answers("Other"), &[picture(BUDGET), picture(10)], || true).unwrap();
        assert_ne!(inode(), first);
        assert_eq!(read(&dir, &me).unwrap().1, [picture(10)]);
        assert!(fs::metadata(file(&dir, &me)).unwrap().len() as usize <= BUDGET);
        // A file cut short is not half shown.
        let whole = fs::read(file(&dir, &me)).unwrap();
        fs::write(file(&dir, &me), &whole[..whole.len() - 1]).unwrap();
        assert!(read(&dir, &me).is_none());
        write(&dir, &me, &answers(&"x".repeat(BUDGET)), &[], || true).unwrap();
        assert!(!file(&dir, &me).exists(), "too big to keep");
        fs::remove_dir_all(dir).unwrap();
    }
}
