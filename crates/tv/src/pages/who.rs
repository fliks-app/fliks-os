//! « Who is watching? »: the accounts signed in on this device.

use std::rc::Rc;

use fliks_core::api::{Account, Error, User};
use fliks_core::focus::Key;
use slint::{ComponentHandle, VecModel};

use super::{Cmd, CodePage, Cx, Page, Section};
use crate::draw::{ready, sync};
use crate::images::{Fit, Spec};
use crate::{AppWindow, Face, Screen, WhoData};

/// The side of a round picture.
const FACE: u32 = 172;

pub struct WhoPage {
    /// Someone is signed in: the page has its place in the top bar.
    signed_in: bool,
    accounts: Vec<Account>,
    /// An account, or "Add" after the last one.
    at: usize,
    /// Focus is on "Remove", under the account.
    below: bool,
    faces: Rc<VecModel<Face>>,
}

impl WhoPage {
    pub fn new(signed_in: bool) -> Self {
        Self { signed_in, accounts: Vec::new(), at: 0, below: false, faces: Rc::default() }
    }

    /// Focus stays on its account; when that one is gone, on the one now at its place.
    fn list(&mut self, accounts: Vec<Account>) {
        let here = self.accounts.get(self.at);
        let kept = here.and_then(|here| accounts.iter().position(|a| a == here || a.current && here.current));
        self.below &= kept.is_some();
        self.at = kept.unwrap_or(self.at).min(accounts.len());
        self.accounts = accounts;
    }
}

impl Page for WhoPage {
    fn screen(&self) -> Screen {
        Screen::Who
    }

    fn section(&self) -> Option<Section> {
        self.signed_in.then_some(Section::Account)
    }

    fn load(&mut self, cx: &mut Cx) {
        self.accounts = cx.client.accounts();
        self.at = self.accounts.iter().position(|a| a.current).unwrap_or(0);
        if self.signed_in {
            cx.spawn(
                |c| c.identify(),
                |page: &mut Self, cx, answer| match answer {
                    Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
                    _ => page.list(cx.client.accounts()),
                },
            );
        }
    }

    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        self.list(cx.client.accounts());
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let account = self.accounts.get(self.at);
        match key {
            Key::Ok if self.below => cx.cmds.push(Cmd::AskSignOut(account.cloned())),
            Key::Up | Key::Back if self.below => self.below = false,
            Key::Ok => cx.cmds.push(match account {
                Some(account) => Cmd::Watch(account.clone()),
                None => Cmd::Open(Box::new(CodePage::default())),
            }),
            Key::Up => cx.cmds.push(Cmd::OpenBar),
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Down => self.below = account.is_some(),
            Key::Left if !self.below => self.at = self.at.saturating_sub(1),
            Key::Right if !self.below => self.at = (self.at + 1).min(self.accounts.len()),
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let server = cx.client.server();
        let accounts = &self.accounts;
        let faces = accounts.iter().map(|account| {
            let user = account.user.as_ref();
            // Pictures are read from the server in use.
            let avatar = user.filter(|_| Some(&account.server) == server.as_ref()).and_then(|u| u.avatar.as_deref());
            let (picture, loaded) = ready(&mut cx.images, avatar.map(|url| Spec::new(url, FACE, FACE, Fit::Cover(FACE / 2))));
            Face {
                name: user.map(|u| u.name.as_str()).unwrap_or_default().into(),
                detail: detail(accounts, account).into(),
                initial: user.map(initial).unwrap_or_default().into(),
                color: user.map_or(0, |u| u.id.rem_euclid(4) as i32),
                picture,
                loaded,
            }
        });
        sync(&self.faces, faces.collect());
        let data = window.global::<WhoData>();
        data.set_faces(self.faces.clone().into());
        data.set_at(self.at as i32);
        data.set_below(self.below);
        data.set_focused(cx.focused);
    }
}

/// The address, under a name that two accounts share.
fn detail<'a>(all: &[Account], account: &'a Account) -> &'a str {
    let name = |a: &Account| a.user.as_ref().map(|u| u.name.clone());
    if all.iter().filter(|a| name(a) == name(account)).count() < 2 {
        return "";
    }
    account.server.split_once("://").map_or(account.server.as_str(), |(_, rest)| rest)
}

fn initial(user: &User) -> String {
    user.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_accounts_of_one_name_show_their_address() {
        let account = |server: &str, name: &str| Account {
            server: server.into(),
            user: Some(User { id: 1, name: name.into(), ..User::default() }),
            current: false,
        };
        let all = [account("http://old.test", "Salon"), account("https://new.test", "Salon"), account("http://old.test", "Alex")];
        assert_eq!(all.iter().map(|a| detail(&all, a)).collect::<Vec<_>>(), ["old.test", "new.test", ""]);
    }

    #[test]
    fn focus_follows_its_account() {
        let account = |id, name: &str, current| Account {
            server: "http://x.test".into(),
            user: (id > 0).then(|| User { id, name: name.into(), ..User::default() }),
            current,
        };
        let mut page = WhoPage::new(true);
        page.list(vec![account(0, "", true), account(2, "Alex", false)]);
        // Its name is learnt: it moves after the other one.
        page.list(vec![account(2, "Alex", false), account(1, "Salon", true)]);
        assert_eq!(page.at, 1);
        page.at = 0;
        page.below = true;
        page.list(vec![account(1, "Salon", true)]);
        assert_eq!((page.at, page.below), (0, false));
    }
}
