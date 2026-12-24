use fliks_core::focus::Key;

use super::{Pane, run};
use crate::cursor::Cursor;
use crate::pages::{AddressPage, Cmd, Cx};
use crate::sheet::{Sheet, row};
use crate::{Btn, Head, Note, Row, RowIcon, Title};

#[derive(Clone, PartialEq)]
enum ServerItem {
    Address,
    SignOut,
}

pub struct Server {
    server: Cursor<ServerItem>,
    account: String,
    busy: bool,
    offset: f32,
}

impl Default for Server {
    fn default() -> Self {
        let mut server = Cursor::default();
        server.set(vec![ServerItem::Address], vec![ServerItem::SignOut]);
        Self { server, account: String::new(), busy: false, offset: 0.0 }
    }
}

impl Pane for Server {
    fn refresh(&mut self, _tick: u32, cx: &mut Cx) {
        if self.busy || !self.account.is_empty() {
            return;
        }
        self.busy = true;
        let client = cx.client.clone();
        run(
            cx,
            move || client.get::<serde_json::Value>("/api/auth/me"),
            |pane: &mut Self, _, me| {
                pane.busy = false;
                pane.account = me.ok().and_then(|me| Some(me["username"].as_str()?.to_string())).unwrap_or_default();
            },
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.server.press(key);
        }
        match self.server.current() {
            Some(ServerItem::Address) => {
                let address = cx.client.server().unwrap_or_default();
                cx.cmds.push(Cmd::Open(Box::new(AddressPage::new(address.trim_start_matches("http://")))));
            }
            Some(ServerItem::SignOut) => cx.cmds.push(Cmd::AskSignOut),
            None => {}
        }
        true
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let current = self.server.current().filter(|_| focused);
        sheet.header(Head::Server);
        let address = cx.client.server().unwrap_or_default();
        let server = Row { icon: RowIcon::Server, title: Title::Server, detail: address.into(), chevron: true, ..row() };
        sheet.list(vec![server], (current == Some(&ServerItem::Address)).then_some(0), 1, &mut self.offset);
        let title = if self.account.is_empty() { Title::Account } else { Title::None };
        sheet.card(Row { icon: RowIcon::Account, title, text: self.account.as_str().into(), ..row() }, None);
        sheet.gap();
        sheet.buttons(&[Btn::SignOut], (current == Some(&ServerItem::SignOut)).then_some(Btn::SignOut));
        Note::None
    }
}
