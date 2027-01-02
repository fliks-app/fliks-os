//! The zones of the home page: their keys, their order, and where the chosen layout is kept.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use fliks_core::api::{Client, Error, Result, ZoneEntry};
use serde_json::json;

use super::super::{Cmd, Cx};
use super::{HomePage, RowKey, Source};
use crate::prefs;

const LIBRARY: &str = "library-recent:";

/// A synced account's layout on screen while it is being saved, one save at a time.
pub struct Unsaved {
    turn: u64,
    user: i64,
    shown: Option<Vec<ZoneEntry>>,
    changed: bool,
}

pub type Saving = Arc<Mutex<Option<Unsaved>>>;

fn lock(saving: &Saving) -> MutexGuard<'_, Option<Unsaved>> {
    saving.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The keys are shared with the other apps; those of the TV's rows exist only here.
pub fn zone((source, id): RowKey) -> String {
    let key = match source {
        Source::Started => "continue-watching",
        Source::Proposed => "received-recommendations",
        Source::Queue => "queue",
        Source::Played => "recently-played",
        Source::Recent => "recently-added",
        Source::Apps => "tv-apps",
        Source::Channels => "tv-channels",
        Source::Videos | Source::Albums | Source::Spoken => return format!("{LIBRARY}{id}"),
    };
    key.into()
}

/// A key of another app stays the server's: it is never sent.
fn ours(key: &str) -> bool {
    use Source::*;
    key.starts_with(LIBRARY) || [Started, Proposed, Queue, Played, Recent, Apps, Channels].iter().any(|&s| zone((s, 0)) == key)
}

/// In the order of `layout`; what it does not name follows, in the order given.
pub fn arrange<T>(mut items: Vec<T>, layout: &[ZoneEntry], key: impl Fn(&T) -> String) -> Vec<T> {
    items.sort_by_cached_key(|item| {
        let key = key(item);
        layout.iter().position(|z| z.key == key).unwrap_or(layout.len())
    });
    items
}

/// A zone the layout does not name is shown, but for those to add: the queue and, as in the other apps, each library's.
pub fn visible(layout: &[ZoneEntry], key: &str) -> bool {
    layout.iter().find(|z| z.key == key).map_or(key != "queue" && !key.starts_with(LIBRARY), |z| z.visible)
}

/// `edited`, with what it leaves out of `stored` kept after the same neighbour, as the server does.
pub fn merge(stored: &[ZoneEntry], edited: &[ZoneEntry]) -> Vec<ZoneEntry> {
    let mut all = edited.to_vec();
    let mut at = 0;
    for entry in stored {
        match all.iter().position(|z| z.key == entry.key) {
            Some(found) => at = found + 1,
            None => {
                all.insert(at, entry.clone());
                at += 1;
            }
        }
    }
    all
}

/// Swaps `key` with the next zone of `shown` above or below it.
pub fn shift(layout: &mut [ZoneEntry], key: &str, up: bool, shown: &[String]) {
    let Some(from) = layout.iter().position(|z| z.key == key) else { return };
    let moves = |&at: &usize| shown.contains(&layout[at].key);
    let to = if up { (0..from).rev().find(moves) } else { (from + 1..layout.len()).find(moves) };
    if let Some(to) = to {
        layout.swap(from, to);
    }
}

/// `None` on a server without layouts; else whether the account holds one.
pub fn synced(cx: &Cx) -> Option<bool> {
    account(cx).map(|layout| layout.is_some())
}

/// What the account holds, or is being given.
fn account(cx: &Cx) -> Option<Option<Vec<ZoneEntry>>> {
    let user = cx.client.user()?;
    match &*lock(&cx.saving) {
        Some(s) if s.turn == cx.client.turn() && s.user == user.id => Some(s.shown.clone()),
        _ => user.home_layout,
    }
}

/// The account's layout, else this box's for that account: nothing else reads either.
pub fn stored(cx: &Cx) -> Vec<ZoneEntry> {
    match account(cx).flatten() {
        Some(layout) => layout,
        None => cx.prefs.settings.home_layouts.get(&prefs::account(&cx.client)).cloned().unwrap_or_default(),
    }
}

fn keep_here(cx: &mut Cx, layout: Vec<ZoneEntry>) {
    let account = prefs::account(&cx.client);
    cx.prefs.settings.home_layouts.insert(account, layout);
    cx.save_prefs();
}

pub fn save(cx: &mut Cx, layout: Vec<ZoneEntry>) {
    if synced(cx) == Some(true) { send(cx, Some(layout)) } else { keep_here(cx, layout) }
}

/// On: every device takes `current`. Off: this one keeps it.
pub fn set_sync(cx: &mut Cx, on: bool, current: Vec<ZoneEntry>) {
    if on {
        send(cx, Some(current));
    } else {
        keep_here(cx, current);
        send(cx, None);
    }
}

/// Shown at once; written and sent from a thread.
fn send(cx: &mut Cx, layout: Option<Vec<ZoneEntry>>) {
    let Some(user) = cx.client.user() else { return };
    let (turn, user) = (cx.client.turn(), user.id);
    let known = account(cx).flatten().unwrap_or_default();
    let shown = layout.map(|l| merge(&known, &l.into_iter().filter(|z| ours(&z.key)).collect::<Vec<_>>()));
    let mut saving = lock(&cx.saving);
    if let Some(s) = saving.as_mut().filter(|s| s.turn == turn && s.user == user) {
        (s.shown, s.changed) = (shown, true);
        return;
    }
    *saving = Some(Unsaved { turn, user, shown, changed: false });
    drop(saving);
    let slot = cx.saving.clone();
    cx.spawn(
        move |c| flush(c, &slot, turn, user),
        |page: &mut HomePage, cx, done| {
            match done {
                Ok(()) => {}
                Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
                Err(_) => cx.cmds.push(Cmd::ActionFailed),
            }
            page.lay(cx);
        },
    );
}

/// Sends the latest layout until none is newer; a refused one with nothing after it is taken back.
fn flush(c: &Client, saving: &Saving, turn: u64, user: i64) -> Result<()> {
    let ours = |s: &&mut Unsaved| s.turn == turn && s.user == user;
    loop {
        let Some(shown) = lock(saving).as_mut().filter(ours).map(|s| {
            s.changed = false;
            s.shown.clone()
        }) else {
            return Ok(());
        };
        let done = put(c, turn, user, shown);
        let mut slot = lock(saving);
        match slot.as_mut().filter(ours) {
            Some(s) if s.changed && c.turn() == turn => continue,
            Some(_) => *slot = None,
            None => {}
        }
        return done;
    }
}

fn put(c: &Client, turn: u64, user: i64, shown: Option<Vec<ZoneEntry>>) -> Result<()> {
    let before = c.user().and_then(|u| u.home_layout);
    c.keep_home_layout(turn, user, Some(shown.clone()))?;
    let sent = shown.map(|l| l.into_iter().filter(|z| ours(&z.key)).collect::<Vec<_>>());
    c.call("PUT", &format!("/api/users/{user}"), &json!({"homeLayout": sent}))
        .inspect_err(|_| drop(c.keep_home_layout(turn, user, before)))?;
    drop(c.identify());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::mpsc;

    use super::*;

    fn layout(keys: &[&str]) -> Vec<ZoneEntry> {
        keys.iter().map(|k| ZoneEntry { key: k.trim_start_matches('-').into(), visible: !k.starts_with('-') }).collect()
    }

    fn keys(layout: &[ZoneEntry]) -> Vec<&str> {
        layout.iter().map(|z| z.key.as_str()).collect()
    }

    #[test]
    fn a_layout_orders_what_it_names_and_ignores_what_it_does_not_know() {
        let rows = || vec!["a", "lib", "lib", "b", "c"];
        let order = |l: &[ZoneEntry]| arrange(rows(), l, |r| r.to_string());
        assert_eq!(order(&[]), rows(), "without one, as before");
        assert_eq!(order(&layout(&["hero-carousel", "c", "lib", "gone"])), ["c", "lib", "lib", "a", "b"]);
        assert!(!visible(&layout(&["-c"]), "c") && visible(&layout(&["-c"]), "a"));
        assert!(!visible(&[], "queue") && visible(&layout(&["queue"]), "queue"));
        assert!(!visible(&[], "library-recent:3") && visible(&layout(&["library-recent:3"]), "library-recent:3"));
    }

    #[test]
    fn what_an_edit_leaves_out_keeps_its_place() {
        let stored = layout(&["hero-carousel", "a", "likes", "b", "c"]);
        let merged = merge(&stored, &layout(&["c", "a", "b", "d"]));
        assert_eq!(keys(&merged), ["hero-carousel", "c", "a", "likes", "b", "d"]);
        assert_eq!(merge(&[], &stored), stored);
        assert!(ours("queue") && ours("tv-apps") && ours("library-recent:3") && !ours("likes"));
    }

    #[test]
    fn a_zone_moves_past_the_next_one_shown() {
        let mut all = layout(&["a", "-hidden", "b", "queue", "c"]);
        let shown: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        shift(&mut all, "a", false, &shown);
        assert_eq!(keys(&all), ["b", "hidden", "a", "queue", "c"]);
        shift(&mut all, "a", false, &shown);
        assert_eq!(keys(&all), ["b", "hidden", "c", "queue", "a"]);
        shift(&mut all, "a", false, &shown);
        shift(&mut all, "b", true, &shown);
        assert_eq!(keys(&all), ["b", "hidden", "c", "queue", "a"], "the ends hold");
    }

    /// A server that answers each PUT with the next of `answers`, once told to, and records the bodies.
    fn server(answers: &'static [u16]) -> (String, mpsc::Receiver<String>, mpsc::Sender<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let ((got, bodies), (go, wait)) = (mpsc::channel(), mpsc::channel());
        std::thread::spawn(move || {
            let mut puts = 0;
            for stream in listener.incoming().flatten() {
                let mut from = BufReader::new(&stream);
                let head: Vec<String> = (&mut from).lines().map_while(|l| l.ok().filter(|l| !l.is_empty())).collect();
                let length = head.iter().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok());
                let mut body = vec![0; length.unwrap_or(0)];
                from.read_exact(&mut body).unwrap();
                let mut status = 500;
                if head[0].starts_with("PUT") {
                    got.send(String::from_utf8(body).unwrap()).unwrap();
                    wait.recv().unwrap();
                    status = answers[puts];
                    puts += 1;
                }
                write!(&stream, "HTTP/1.1 {status} X\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
            }
        });
        (base, bodies, go)
    }

    /// Saves "a", then "b" while "a" is on its way; returns what was sent and what is shown after.
    fn two_edits(answers: &'static [u16]) -> (Vec<String>, Vec<ZoneEntry>) {
        let (base, bodies, go) = server(answers);
        let mut cx = Cx::test();
        let file = cx.home_copy.with_file_name("synced.json");
        let session = json!({"server": base, "tokens": {"accessToken": "a", "refreshToken": "r"},
            "user": {"id": 1, "username": "a", "avatar": null, "homeLayout": []}});
        std::fs::write(&file, session.to_string()).unwrap();
        cx.client = Arc::new(Client::open(file).unwrap());
        save(&mut cx, layout(&["recently-added"]));
        let first = bodies.recv().unwrap();
        save(&mut cx, layout(&["-recently-added"]));
        assert_eq!(stored(&cx), layout(&["-recently-added"]), "shown at once");
        go.send(()).unwrap();
        let second = bodies.recv().unwrap();
        assert_eq!(stored(&cx), layout(&["-recently-added"]), "a failed older save takes nothing back");
        go.send(()).unwrap();
        while lock(&cx.saving).is_some() {
            std::thread::yield_now();
        }
        (vec![first, second], stored(&cx))
    }

    #[test]
    fn saves_go_one_at_a_time_and_only_the_last_can_be_taken_back() {
        let (sent, shown) = two_edits(&[500, 200]);
        assert!(sent[0].contains("true") && sent[1].contains("false"), "{sent:?}");
        assert_eq!(shown, layout(&["-recently-added"]));
        let (_, shown) = two_edits(&[200, 500]);
        assert_eq!(shown, layout(&["recently-added"]), "back to what the server took");
    }
}
