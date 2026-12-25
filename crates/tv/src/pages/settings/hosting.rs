//! The box's own server, in the "Server" section: on and off, its web page, the disks it reads.

use fliks_system::hosting::{self, Disk, NewShare, Own, Problem, Share};
use fliks_system::updates::State;

use super::run;
use super::server::Server;
use crate::pages::entry::EntryPage;
use crate::pages::{ChoicePage, Cmd, Cx, HostPage};
use crate::sheet::row;
use crate::system::System;
use crate::{Head, Note, Row, RowIcon, RowKind, Sub, Title};

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Install,
    On,
    Web,
    Disk(String),
    Share(String),
    AddShare,
    Delete,
}

/// What the page on top is asking.
#[derive(Default)]
enum Asking {
    #[default]
    Nothing,
    Disk(Disk),
    Share(String),
    Host,
    Path(NewShare),
    User(NewShare),
    Password(NewShare),
    Delete,
}

#[derive(Default)]
struct Seen {
    own: Option<Own>,
    /// It answers: its first account may still be missing.
    awaits: Option<bool>,
    installing: bool,
    disks: Vec<Disk>,
    shares: Vec<Share>,
}

impl Seen {
    fn look(sys: &dyn System, client: &fliks_core::api::Client) -> Self {
        let own = sys.own_server();
        let on = own.as_ref().is_some_and(|o| o.on);
        // The disks are only read for a server.
        let hosts = own.as_ref().is_some_and(|o| o.installed);
        Self {
            awaits: on.then(|| client.awaits_admin(hosting::URL).ok()).flatten(),
            installing: sys.server_updates().read().state == State::Installing,
            disks: if hosts { sys.disks() } else { Vec::new() },
            shares: if hosts { sys.shares() } else { Vec::new() },
            own,
        }
    }
}

#[derive(Default)]
pub struct Hosting {
    seen: Seen,
    asking: Asking,
    busy: bool,
    /// Something is being done, which the next look must not hide.
    doing: bool,
    pub note: Note,
}

/// Even when something of it is left: the box clears that at its next start.
fn gone(own: Option<&Own>) -> bool {
    own.is_some_and(|own| !own.installed)
}

fn gigabytes(bytes: u64) -> String {
    format!("{}", bytes / 1_000_000_000)
}

fn note(problem: Problem) -> Note {
    match problem {
        Problem::Denied => Note::ShareDenied,
        Problem::NotFound => Note::ShareNotFound,
        Problem::Unreachable => Note::ShareUnreachable,
        Problem::Unsupported => Note::ShareUnsupported,
        Problem::NameTaken => Note::ShareTaken,
        Problem::Busy => Note::DiskBusy,
        Problem::Failed => Note::Failed,
    }
}

impl Hosting {
    /// `admin`: of the server in use. The box's own one is not for its other accounts to change.
    pub fn items(&self, uses_own: bool, admin: bool) -> Vec<Item> {
        let Some(own) = &self.seen.own else { return Vec::new() };
        // One that does not answer has nobody to ask.
        if uses_own && !admin && self.seen.awaits.is_some() {
            return Vec::new();
        }
        if !own.installed {
            return vec![Item::Install];
        }
        let mut all = vec![Item::On];
        if own.on {
            all.push(Item::Web);
        }
        all.push(Item::Delete);
        all.extend(self.seen.disks.iter().map(|d| Item::Disk(d.name.clone())));
        all.extend(self.seen.shares.iter().map(|s| Item::Share(s.name.clone())));
        all.push(Item::AddShare);
        all
    }

    pub fn refresh(&mut self, cx: &Cx) {
        if self.busy || self.doing {
            return;
        }
        self.busy = true;
        let (sys, client) = (cx.sys.clone(), cx.client.clone());
        run(
            cx,
            move || Seen::look(sys.as_ref(), &client),
            |pane: &mut Server, _, seen| {
                pane.hosting.busy = false;
                if !pane.hosting.doing {
                    pane.hosting.seen = seen;
                }
            },
        );
    }

    /// Does something slow, says how it went, then looks again.
    fn act(&mut self, cx: &Cx, done: Note, work: impl FnOnce(&dyn System) -> Result<(), Problem> + Send + 'static) {
        self.doing = true;
        self.note = Note::PleaseWait;
        let sys = cx.sys.clone();
        run(
            cx,
            move || work(sys.as_ref()),
            move |pane: &mut Server, cx, answer: Result<(), Problem>| {
                pane.hosting.doing = false;
                pane.hosting.note = answer.map_or_else(note, |()| done);
                pane.hosting.refresh(cx);
            },
        );
    }

    fn delete(&mut self, cx: &Cx) {
        self.doing = true;
        self.note = Note::PleaseWait;
        let (sys, client) = (cx.sys.clone(), cx.client.clone());
        let used = client.server().as_deref() == Some(hosting::URL);
        run(
            cx,
            move || (sys.delete_server() || gone(sys.own_server().as_ref())) && client.leave(hosting::URL).is_ok(),
            move |pane: &mut Server, cx, done| {
                pane.hosting.doing = false;
                pane.hosting.note = if done { Note::None } else { Note::Failed };
                pane.hosting.refresh(cx);
                if done && used {
                    cx.cmds.push(Cmd::ServerDeleted);
                }
            },
        );
    }

    fn type_in(&mut self, asking: Asking, title: Title, cx: &mut Cx) {
        self.asking = asking;
        cx.cmds.push(Cmd::Open(Box::new(EntryPage::new(title, ""))));
    }

    pub fn press(&mut self, item: &Item, cx: &mut Cx) {
        if self.doing {
            return;
        }
        self.note = Note::None;
        let named = |title| Row { title, ..row() };
        match item {
            Item::Install | Item::Web => cx.cmds.push(Cmd::Open(Box::new(HostPage::from_settings()))),
            Item::On => {
                let on = !self.seen.own.as_ref().is_some_and(|o| o.on);
                if let Some(own) = &mut self.seen.own {
                    own.on = on;
                }
                self.act(cx, Note::None, move |sys| if sys.host(on) { Ok(()) } else { Err(Problem::Failed) });
            }
            Item::Disk(name) => {
                let Some(disk) = self.seen.disks.iter().find(|d| d.name == *name).cloned() else { return };
                if !disk.mounted {
                    return;
                }
                let rows = vec![Row { switch: true, on: disk.writable, ..named(Title::DiskWritable) }, named(Title::DiskEject)];
                self.asking = Asking::Disk(disk);
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::Disk, rows))));
            }
            Item::Share(name) => {
                self.asking = Asking::Share(name.clone());
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::NetworkFolder, vec![named(Title::ShareRemove)]))));
            }
            Item::AddShare => self.type_in(Asking::Host, Title::ShareHost, cx),
            Item::Delete => {
                self.asking = Asking::Delete;
                cx.cmds.push(Cmd::AskDeleteServer);
            }
        }
    }

    pub fn chosen(&mut self, index: usize, cx: &mut Cx) {
        match std::mem::take(&mut self.asking) {
            Asking::Disk(disk) if index == 0 => self.act(cx, Note::Saved, move |sys| sys.set_writable(&disk.name, !disk.writable)),
            Asking::Disk(disk) => self.act(cx, Note::DiskEjected, move |sys| sys.eject(&disk.name)),
            Asking::Share(name) => self.act(cx, Note::None, move |sys| sys.remove_share(&name)),
            Asking::Delete => self.delete(cx),
            _ => {}
        }
    }

    pub fn entered(&mut self, text: String, cx: &mut Cx) {
        match std::mem::take(&mut self.asking) {
            Asking::Host => self.type_in(Asking::Path(NewShare { host: text, ..NewShare::default() }), Title::SharePath, cx),
            Asking::Path(share) => self.type_in(Asking::User(NewShare { path: text, ..share }), Title::ShareUser, cx),
            Asking::User(share) if !text.is_empty() => {
                self.type_in(Asking::Password(NewShare { user: text, ..share }), Title::SharePassword, cx);
            }
            // Open to everyone.
            Asking::User(share) => self.act(cx, Note::Saved, move |sys| sys.add_share(&share)),
            Asking::Password(share) => {
                let share = NewShare { password: text, ..share };
                self.act(cx, Note::Saved, move |sys| sys.add_share(&share));
            }
            _ => {}
        }
    }

    /// The header above this item, if it starts a group.
    pub fn head(&self, item: &Item) -> Option<Row> {
        let first = match item {
            Item::Install | Item::On => Head::OwnServer,
            Item::Disk(name) if self.seen.disks.first().is_some_and(|d| d.name == *name) => Head::Disks,
            Item::Share(name) if self.seen.shares.first().is_some_and(|s| s.name == *name) => Head::Folders,
            Item::AddShare if self.seen.shares.is_empty() => Head::Folders,
            _ => return None,
        };
        Some(Row { kind: RowKind::Header, head: first, ..row() })
    }

    pub fn row(&self, item: &Item) -> Row {
        match item {
            Item::Install => Row { icon: RowIcon::Server, title: Title::PlaceHere, chevron: true, ..row() },
            Item::On => {
                let own = self.seen.own.as_ref();
                let on = own.is_some_and(|o| o.on);
                let sub = match self.seen.awaits {
                    _ if !on => Sub::None,
                    _ if self.seen.installing => Sub::Updating,
                    Some(_) => Sub::Ready,
                    None => Sub::Starting,
                };
                Row { icon: RowIcon::Server, title: Title::Server, sub, switch: true, on, ..row() }
            }
            Item::Web => Row { icon: RowIcon::Address, title: Title::WebPage, chevron: true, ..row() },
            Item::Disk(name) => {
                let Some(disk) = self.seen.disks.iter().find(|d| d.name == *name) else { return row() };
                let label = if disk.label.is_empty() { &disk.name } else { &disk.label };
                let line = Row { icon: RowIcon::Disc, text: label.as_str().into(), ..row() };
                if disk.mounted {
                    Row { sub: Sub::Free, detail: gigabytes(disk.free).into(), chevron: true, ..line }
                } else {
                    Row { sub: Sub::Unreadable, ..line }
                }
            }
            Item::Share(name) => {
                let Some(share) = self.seen.shares.iter().find(|s| s.name == *name) else { return row() };
                let sub = match share.problem.as_str() {
                    _ if share.mounted => Sub::Connected,
                    "denied" => Sub::Denied,
                    _ => Sub::Unreachable,
                };
                Row { icon: RowIcon::Ethernet, text: share.name.as_str().into(), sub, chevron: true, ..row() }
            }
            Item::AddShare => Row { icon: RowIcon::Ethernet, title: Title::ShareAdd, chevron: true, ..row() },
            Item::Delete => Row { icon: RowIcon::Server, title: Title::ServerDelete, ..row() },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosting(installed: bool, on: bool, awaits: Option<bool>) -> Hosting {
        let own = Some(Own { installed, on, code: String::new() });
        let disks = vec![Disk { name: "Films-1".into(), ..Disk::default() }];
        Hosting { seen: Seen { own, awaits, disks, ..Seen::default() }, ..Hosting::default() }
    }

    #[test]
    fn the_rows_follow_the_server() {
        assert_eq!(Hosting::default().items(false, false), []);
        assert_eq!(hosting(false, false, None).items(false, false), [Item::Install]);
        let disk = Item::Disk("Films-1".into());
        assert_eq!(hosting(true, false, None).items(true, true), [Item::On, Item::Delete, disk.clone(), Item::AddShare]);
        assert_eq!(hosting(true, true, Some(false)).items(true, true), [Item::On, Item::Web, Item::Delete, disk, Item::AddShare]);
    }

    #[test]
    fn a_server_that_leaves_files_behind_is_gone() {
        let installed = Own { installed: true, ..Own::default() };
        assert!(gone(Some(&Own::default())));
        assert!(!gone(Some(&installed)) && !gone(None));
    }

    #[test]
    fn only_an_administrator_changes_a_server_that_answers() {
        assert_eq!(hosting(true, true, Some(false)).items(true, false), []);
        assert!(!hosting(true, true, None).items(true, false).is_empty());
    }
}
