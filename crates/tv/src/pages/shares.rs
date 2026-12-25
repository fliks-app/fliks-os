//! Adding a folder of a NAS or a computer: the machines found, then their folders, or an address typed.

use std::time::Duration;

use fliks_core::focus::Key;
use fliks_system::hosting::{Folder, Machine, NewShare, Problem, Share};
use slint::{Timer, TimerMode};

use super::entry::EntryPage;
use super::list::{Head, ListView};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Note, Row, RowIcon, RowKind, Screen, Sub, Title, notes};

/// Searches without an answer before the page says so: about five seconds.
const EMPTY_ROUNDS: u32 = 2;
/// A network that names more is playing tricks.
const MACHINES: usize = 64;

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Machine(String),
    Folder(Folder),
    Type,
}

/// What the typing page on top is asking.
#[derive(Default, PartialEq)]
enum Asking {
    #[default]
    Nothing,
    Host,
    Path,
    User,
    Password,
}

#[derive(Default)]
pub struct SharesPage {
    machines: Vec<Machine>,
    rounds: u32,
    searching: bool,
    /// Those already added.
    shares: Vec<Share>,
    /// The machine whose folders are shown.
    open: Option<Machine>,
    folders: Vec<Folder>,
    /// What is asked for, with what was typed so far. Without a path, the list of folders.
    wanted: NewShare,
    asking: Asking,
    doing: bool,
    /// Drops the answer of a machine left meanwhile.
    attempt: u32,
    /// What went wrong with one row, on that row.
    wrong: Option<(Item, Sub)>,
    note: Note,
    cursor: Cursor<Item>,
    offset: f32,
    timer: Timer,
    view: ListView,
}

impl SharesPage {
    fn search(&mut self, cx: &mut Cx) {
        if self.searching || self.open.is_some() || self.doing || cx.id != cx.top {
            return;
        }
        self.searching = true;
        let sys = cx.sys.clone();
        cx.run(
            move || sys.machines(),
            |page: &mut Self, _, found: Vec<Machine>| {
                page.searching = false;
                page.found(found);
            },
        );
    }

    /// Found ones keep their place and their name: the focus never moves by itself.
    fn found(&mut self, found: Vec<Machine>) {
        self.rounds += 1;
        for machine in found {
            match self.machines.iter_mut().find(|m| m.address == machine.address) {
                Some(known) if known.kind == "unknown" => known.kind = machine.kind,
                Some(_) => {}
                None => self.machines.push(machine),
            }
        }
        self.machines.truncate(MACHINES);
        self.place();
    }

    fn nothing(&self) -> bool {
        self.machines.is_empty() && self.rounds >= EMPTY_ROUNDS
    }

    fn added(&self, folder: &Folder) -> bool {
        let path = |p: &str| p.replace('\\', "/").trim_matches('/').to_string();
        let same = |s: &Share| path(&s.path) == path(&folder.path);
        self.open.as_ref().is_some_and(|m| self.shares.iter().any(|s| s.host == m.address && same(s)))
    }

    fn place(&mut self) {
        let items = if self.open.is_some() {
            self.folders.iter().filter(|f| !self.added(f)).cloned().map(Item::Folder).collect()
        } else if self.machines.is_empty() && !self.nothing() {
            Vec::new()
        } else {
            self.machines.iter().map(|m| Item::Machine(m.address.clone())).chain([Item::Type]).collect()
        };
        self.cursor.set(items, Vec::new());
    }

    fn type_in(&mut self, asking: Asking, text: &str, note: Note, cx: &mut Cx) {
        let title = match asking {
            Asking::Path => Title::SharePath,
            Asking::User => Title::ShareUser,
            Asking::Password => Title::SharePassword,
            Asking::Host | Asking::Nothing => Title::ShareHost,
        };
        self.asking = asking;
        cx.cmds.push(Cmd::Open(Box::new(EntryPage::new(title, text).noted(note))));
    }

    /// Refused: as a guest, the name is missing; else the name or the password is wrong.
    fn denied(&mut self, cx: &mut Cx) {
        // Nothing to come back to under the typing page but the machines.
        if self.folders.is_empty() {
            self.leave();
        }
        if self.wanted.user.is_empty() {
            self.type_in(Asking::User, "", Note::None, cx);
        } else {
            self.type_in(Asking::Password, "", Note::ShareDenied, cx);
        }
    }

    fn ask(&mut self, cx: &mut Cx) {
        (self.doing, self.wrong, self.note) = (true, None, Note::None);
        self.attempt += 1;
        let (attempt, sys, share) = (self.attempt, cx.sys.clone(), self.wanted.clone());
        if share.path.is_empty() {
            self.open = self.machines.iter().find(|m| m.address == share.host).cloned();
            self.place();
            cx.run(
                move || (sys.folders(&share.host, &share.user, &share.password), sys.shares()),
                move |page: &mut Self, cx, (folders, shares)| {
                    if attempt == page.attempt {
                        page.shares = shares;
                        page.listed(folders, cx);
                    }
                },
            );
        } else {
            self.note = Note::PleaseWait;
            cx.run(
                move || sys.add_share(&share),
                move |page: &mut Self, cx, result| {
                    if attempt == page.attempt {
                        page.mounted(result, cx);
                    }
                },
            );
        }
    }

    fn listed(&mut self, folders: Result<Vec<Folder>, Problem>, cx: &mut Cx) {
        self.doing = false;
        let sub = match folders {
            Ok(folders) if !folders.is_empty() => {
                (self.folders, self.offset) = (folders, 0.0);
                return self.place();
            }
            Err(Problem::Denied) => return self.denied(cx),
            Ok(_) => Sub::NoFolder,
            Err(_) => Sub::Unreachable,
        };
        self.leave();
        self.wrong = Some((Item::Machine(self.wanted.host.clone()), sub));
    }

    fn mounted(&mut self, result: Result<(), Problem>, cx: &mut Cx) {
        (self.doing, self.note) = (false, Note::None);
        match result {
            Ok(()) => cx.cmds.push(Cmd::Back),
            // NFS knows addresses, not names: there is nobody else to be.
            Err(Problem::Denied) if !self.wanted.nfs => self.denied(cx),
            // The machine named this folder itself: what fails is the machine.
            Err(Problem::Denied | Problem::Unreachable | Problem::NotFound | Problem::Failed) if self.open.is_some() => {
                self.wrong = self.cursor.current().cloned().map(|item| (item, Sub::Unreachable));
            }
            Err(problem) => self.note = notes::storage(problem),
        }
    }

    /// Back to the machines.
    fn leave(&mut self) {
        let left = self.open.take();
        self.attempt += 1;
        (self.doing, self.note, self.offset) = (false, Note::None, 0.0);
        self.folders.clear();
        self.place();
        if let Some(machine) = left {
            self.cursor.focus(&Item::Machine(machine.address));
        }
    }

    fn press(&mut self, item: Item, cx: &mut Cx) {
        match item {
            Item::Machine(address) => {
                self.wanted = NewShare { host: address, ..NewShare::default() };
                self.ask(cx);
            }
            Item::Folder(folder) => {
                (self.wanted.nfs, self.wanted.path) = (folder.kind == "nfs", folder.path);
                self.ask(cx);
            }
            Item::Type => {
                self.wanted = NewShare::default();
                self.type_in(Asking::Host, "", Note::None, cx);
            }
        }
    }

    fn wrong(&self, item: &Item) -> Option<Sub> {
        self.wrong.as_ref().filter(|(at, _)| at == item).map(|(_, sub)| *sub)
    }

    fn rows(&self) -> Vec<Row> {
        if self.open.is_some() {
            let row_of = |f: &Folder| {
                let name = f.path.trim_matches('/').rsplit('/').next().unwrap_or_default();
                let sub = self.wrong(&Item::Folder(f.clone())).unwrap_or(Sub::None);
                let line = Row { icon: RowIcon::Folder, text: name.into(), sub, ..row() };
                // Nothing to press: no card.
                if self.added(f) { Row { kind: RowKind::Plain, sub: Sub::AlreadyAdded, check: true, ..line } } else { line }
            };
            return self.folders.iter().map(row_of).collect();
        }
        let machine = |m: &Machine| {
            let twin = self.machines.iter().any(|o| o.name == m.name && o.address != m.address);
            let end = m.address.rsplit('.').next().filter(|_| twin).map(|end| format!("…{end}")).unwrap_or_default();
            let kind = match m.kind.as_str() {
                "nas" => Sub::Nas,
                "computer" => Sub::Computer,
                _ => Sub::None,
            };
            Row {
                icon: if m.kind == "computer" { RowIcon::Screen } else { RowIcon::Server },
                text: m.name.as_str().into(),
                sub: self.wrong(&Item::Machine(m.address.clone())).unwrap_or(kind),
                detail: end.into(),
                chevron: true,
                ..row()
            }
        };
        let typed = Row { icon: RowIcon::Name, title: Title::ShareType, chevron: true, ..row() };
        let last = self.cursor.list().contains(&Item::Type).then_some(typed);
        self.machines.iter().map(machine).chain(last).collect()
    }

    /// The row in focus: the plain ones are passed over.
    fn focus(&self) -> Option<usize> {
        match self.cursor.current()? {
            Item::Machine(address) => self.machines.iter().position(|m| m.address == *address),
            Item::Folder(folder) => self.folders.iter().position(|f| f == folder),
            Item::Type => Some(self.machines.len()),
        }
    }
}

impl Page for SharesPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, cx: &mut Cx) {
        self.search(cx);
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_millis(500), Self::search);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back if self.open.is_some() => self.leave(),
            Key::Back => cx.cmds.push(Cmd::Back),
            _ if self.doing => {}
            Key::Ok => {
                if let Some(item) = self.cursor.current().cloned() {
                    self.press(item, cx);
                }
            }
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn entered(&mut self, text: String, cx: &mut Cx) {
        match std::mem::take(&mut self.asking) {
            Asking::Host => {
                self.wanted.host = text;
                self.type_in(Asking::Path, "", Note::None, cx);
            }
            Asking::Path => {
                self.wanted.path = text;
                self.type_in(Asking::User, "", Note::None, cx);
            }
            // As a guest.
            Asking::User if text.is_empty() => self.ask(cx),
            Asking::User => {
                self.wanted.user = text;
                self.type_in(Asking::Password, "", Note::None, cx);
            }
            Asking::Password => {
                self.wanted.password = text;
                self.ask(cx);
            }
            Asking::Nothing => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let mut sheet = Sheet::new(ListView::WIDTH);
        let focus = self.focus().filter(|_| cx.focused);
        let rows = self.rows();
        let waiting = rows.is_empty();
        sheet.list(rows, focus, 6, &mut self.offset);
        let empty = self.open.is_none() && self.nothing();
        // The spinner says it when it is alone.
        let note = match self.note {
            Note::None if empty => Note::NoMachine,
            Note::None if self.open.is_none() && !waiting => Note::Searching,
            note => note,
        };
        let (title, name) = self.open.as_ref().map_or((Title::ShareAdd, ""), |m| (Title::None, m.name.as_str()));
        self.view.draw(window, Head { title, name, note, waiting, empty, ..Head::default() }, sheet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(end: u8, name: &str) -> Machine {
        Machine { address: format!("192.0.2.{end}"), name: name.into(), kind: "unknown".into() }
    }

    fn folder(path: &str) -> Folder {
        Folder { kind: "smb".into(), path: path.into() }
    }

    #[test]
    fn a_machine_found_later_does_not_move_the_focus() {
        let mut page = SharesPage::default();
        page.found(Vec::new());
        assert_eq!(page.cursor.current(), None);
        page.found(Vec::new());
        assert!(page.nothing());
        assert_eq!(page.cursor.current(), Some(&Item::Type));
        page.found(vec![machine(9, "B")]);
        page.found(vec![machine(3, "A"), machine(9, "another name")]);
        assert!(!page.nothing());
        assert_eq!(page.cursor.current(), Some(&Item::Type));
        let names: Vec<_> = page.rows().iter().map(|r| r.text.to_string()).collect();
        assert_eq!(names, ["B", "A", ""]);
    }

    #[test]
    fn two_machines_with_one_name_show_the_end_of_their_address() {
        let mut page = SharesPage::default();
        page.found(vec![machine(40, "disque"), machine(41, "disque"), machine(5, "NAS")]);
        let ends: Vec<_> = page.rows().iter().map(|r| r.detail.to_string()).collect();
        assert_eq!(ends, ["…40", "…41", "", ""]);
    }

    #[test]
    fn a_folder_already_there_cannot_be_pressed() {
        let mut page =
            SharesPage { open: Some(machine(5, "NAS")), folders: vec![folder("Films"), folder("Photos")], ..SharesPage::default() };
        page.shares = vec![Share { name: "Films 2".into(), host: "192.0.2.5".into(), path: "/Films".into(), ..Share::default() }];
        page.place();
        assert_eq!(page.focus(), Some(1));
        let rows = page.rows();
        assert!(rows[0].check && rows[0].kind == RowKind::Plain && !rows[1].check);
        page.wrong = page.cursor.current().cloned().map(|item| (item, Sub::Unreachable));
        let subs: Vec<_> = page.rows().iter().map(|r| r.sub).collect();
        assert_eq!(subs, [Sub::AlreadyAdded, Sub::Unreachable]);
        // The same name on another machine is not that one.
        page.shares[0].host = "192.0.2.6".into();
        page.place();
        assert!(!page.rows()[0].check);
    }
}
