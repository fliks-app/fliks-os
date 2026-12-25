//! The box's own server, in the "Server" section: on and off, its web page, the disks it reads.

use fliks_system::hosting::{self, Disk, Own, Problem, Share};
use fliks_system::updates::State;

use super::run;
use super::server::Server;
use crate::pages::{ChoicePage, Cmd, Cx, HostPage, ProofPage, SharesPage, proof_for};
use crate::sheet::row;
use crate::system::System;
use crate::{Head, Note, Row, RowIcon, RowKind, Sub, Title, notes};

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Install,
    On,
    Web,
    /// Whether the password is asked.
    AskPassword,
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
    /// A folder where another machine answers now.
    Other(String),
    Delete,
    // These four wait for the password.
    Unlock,
    Off,
    Write(String),
    Destroy,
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
        all.extend([Item::AskPassword, Item::Delete]);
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
                pane.hosting.note = answer.map_or_else(notes::storage, |()| done);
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
                if done {
                    // The next server is guarded again.
                    cx.prefs.settings.without_password = false;
                    cx.save_prefs();
                }
                pane.hosting.doing = false;
                pane.hosting.note = if done { Note::None } else { Note::Failed };
                pane.hosting.refresh(cx);
                if done && used {
                    cx.cmds.push(Cmd::ServerDeleted);
                }
            },
        );
    }

    pub fn press(&mut self, item: &Item, cx: &mut Cx) {
        if self.doing {
            return;
        }
        self.note = Note::None;
        let named = |title| Row { title, ..row() };
        match item {
            Item::Install | Item::Web => cx.cmds.push(Cmd::Open(Box::new(HostPage::from_settings()))),
            Item::On if self.seen.own.as_ref().is_some_and(|o| o.on) => self.prove(Asking::Off, cx),
            Item::On => self.host(true, cx),
            Item::AskPassword if cx.prefs.settings.without_password => {
                cx.prefs.settings.without_password = false;
                cx.save_prefs();
            }
            // Turned off only with a password the server has checked.
            Item::AskPassword => {
                self.asking = Asking::Unlock;
                cx.cmds.push(Cmd::Open(Box::new(ProofPage::new(Cmd::Proven).strict())));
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
                let mut rows = vec![named(Title::ShareRemove)];
                let other = self.seen.shares.iter().any(|s| s.name == *name && s.problem == "other-device");
                self.asking = if other { Asking::Other(name.clone()) } else { Asking::Share(name.clone()) };
                if other {
                    rows.insert(0, named(Title::ShareAccept));
                }
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::NetworkFolder, rows))));
            }
            Item::AddShare => cx.cmds.push(Cmd::Open(Box::new(SharesPage::default()))),
            Item::Delete => {
                self.asking = Asking::Delete;
                cx.cmds.push(Cmd::AskDeleteServer);
            }
        }
    }

    fn host(&mut self, on: bool, cx: &Cx) {
        if let Some(own) = &mut self.seen.own {
            own.on = on;
        }
        self.act(cx, Note::None, move |sys| if sys.host(on) { Ok(()) } else { Err(Problem::Failed) });
    }

    fn prove(&mut self, asking: Asking, cx: &mut Cx) {
        self.asking = asking;
        cx.cmds.push(proof_for(cx.prefs.settings.without_password, Cmd::Proven));
    }

    pub fn proven(&mut self, cx: &mut Cx) {
        match std::mem::take(&mut self.asking) {
            Asking::Unlock => {
                cx.prefs.settings.without_password = true;
                cx.save_prefs();
            }
            Asking::Off => self.host(false, cx),
            Asking::Write(name) => self.act(cx, Note::Saved, move |sys| sys.set_writable(&name, true)),
            Asking::Destroy => self.delete(cx),
            _ => {}
        }
    }

    pub fn chosen(&mut self, index: usize, cx: &mut Cx) {
        match std::mem::take(&mut self.asking) {
            Asking::Disk(disk) if index == 0 && disk.writable => self.act(cx, Note::Saved, move |sys| sys.set_writable(&disk.name, false)),
            Asking::Disk(disk) if index == 0 => self.prove(Asking::Write(disk.name), cx),
            Asking::Disk(disk) => self.act(cx, Note::DiskEjected, move |sys| sys.eject(&disk.name)),
            Asking::Share(name) => self.act(cx, Note::None, move |sys| sys.remove_share(&name)),
            Asking::Other(name) if index == 0 => self.act(cx, Note::None, move |sys| sys.accept_share(&name)),
            Asking::Other(name) => self.act(cx, Note::None, move |sys| sys.remove_share(&name)),
            Asking::Delete => self.prove(Asking::Destroy, cx),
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

    /// `asks`: the password is asked before what destroys the library.
    pub fn row(&self, item: &Item, asks: bool) -> Row {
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
            Item::AskPassword => {
                Row { icon: RowIcon::Server, title: Title::AskPassword, sub: Sub::ForPassword, switch: true, on: asks, ..row() }
            }
            Item::Disk(name) => {
                let Some(disk) = self.seen.disks.iter().find(|d| d.name == *name) else { return row() };
                let label = if disk.label.is_empty() { &disk.name } else { &disk.label };
                let line = Row { icon: RowIcon::Disc, text: label.as_str().into(), ..row() };
                if disk.mounted {
                    Row { sub: Sub::Free, detail: gigabytes(disk.free).into(), chevron: true, ..line }
                } else {
                    let sub = match disk.problem.as_str() {
                        "encrypted" => Sub::Encrypted,
                        "damaged" => Sub::Damaged,
                        "format" => Sub::BadFormat,
                        _ => Sub::Unreadable,
                    };
                    Row { sub, ..line }
                }
            }
            Item::Share(name) => {
                let Some(share) = self.seen.shares.iter().find(|s| s.name == *name) else { return row() };
                let sub = match share.problem.as_str() {
                    _ if share.mounted => Sub::Connected,
                    "denied" => Sub::Denied,
                    "not-found" => Sub::FolderGone,
                    "other-device" => Sub::OtherDevice,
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
        let own = Some(Own { installed, on, ..Own::default() });
        let disks = vec![Disk { name: "Films-1".into(), ..Disk::default() }];
        Hosting { seen: Seen { own, awaits, disks, ..Seen::default() }, ..Hosting::default() }
    }

    #[test]
    fn the_rows_follow_the_server() {
        assert_eq!(Hosting::default().items(false, false), []);
        assert_eq!(hosting(false, false, None).items(false, false), [Item::Install]);
        let disk = Item::Disk("Films-1".into());
        let off = [Item::On, Item::AskPassword, Item::Delete, disk.clone(), Item::AddShare];
        assert_eq!(hosting(true, false, None).items(true, true), off);
        let on = [Item::On, Item::Web, Item::AskPassword, Item::Delete, disk, Item::AddShare];
        assert_eq!(hosting(true, true, Some(false)).items(true, true), on);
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
