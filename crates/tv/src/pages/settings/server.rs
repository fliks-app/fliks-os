use fliks_core::focus::Key;

use super::hosting::{Hosting, Item};
use super::{Pane, run};
use crate::cursor::Cursor;
use crate::pages::{AddressPage, Cmd, Cx};
use crate::sheet::{Sheet, row};
use crate::{Btn, Head, Note, Row, RowIcon, RowKind, Title};

#[derive(Clone, PartialEq)]
enum ServerItem {
    Address,
    Own(Item),
    SignOut,
}

pub struct Server {
    server: Cursor<ServerItem>,
    account: String,
    admin: bool,
    pub hosting: Hosting,
    busy: bool,
    offset: f32,
}

impl Default for Server {
    fn default() -> Self {
        let mut server = Cursor::default();
        server.set(vec![ServerItem::Address], vec![ServerItem::SignOut]);
        Self { server, account: String::new(), admin: false, hosting: Hosting::default(), busy: false, offset: 0.0 }
    }
}

impl Pane for Server {
    fn refresh(&mut self, _tick: u32, cx: &mut Cx) {
        let uses_own = cx.client.server().as_deref() == Some(fliks_system::hosting::URL);
        let own = self.hosting.items(uses_own, self.admin).into_iter().map(ServerItem::Own);
        self.server.set([ServerItem::Address].into_iter().chain(own).collect(), vec![ServerItem::SignOut]);
        self.hosting.refresh(cx);
        if self.busy || !self.account.is_empty() {
            return;
        }
        self.busy = true;
        let client = cx.client.clone();
        run(
            cx,
            move || client.identify(),
            |pane: &mut Self, _, me| {
                pane.busy = false;
                (pane.account, pane.admin) = me.map(|me| (me.name, me.admin)).unwrap_or_default();
            },
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            return self.server.press(key);
        }
        match self.server.current().cloned() {
            Some(ServerItem::Own(item)) => self.hosting.press(&item, cx),
            Some(ServerItem::Address) => {
                let address = cx.client.server().unwrap_or_default();
                cx.cmds.push(Cmd::Open(Box::new(AddressPage::new(&address))));
            }
            Some(ServerItem::SignOut) => cx.cmds.push(Cmd::AskSignOut(None)),
            None => {}
        }
        true
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, cx: &mut Cx) -> Note {
        let current = self.server.current().filter(|_| focused);
        let address = cx.client.server().unwrap_or_default();
        let title = if self.account.is_empty() { Title::Account } else { Title::None };
        sheet.card(Row { icon: RowIcon::Account, title, text: self.account.as_str().into(), ..row() }, None);
        let mut rows = vec![Row { kind: RowKind::Header, head: Head::Server, ..row() }];
        let mut focus = None;
        for item in self.server.list() {
            let line = match item {
                ServerItem::Address => {
                    Row { icon: RowIcon::Server, title: Title::Server, detail: address.as_str().into(), chevron: true, ..row() }
                }
                ServerItem::Own(item) => {
                    rows.extend(self.hosting.head(item));
                    self.hosting.row(item, !cx.prefs.settings.without_password)
                }
                ServerItem::SignOut => continue,
            };
            if current == Some(item) {
                focus = Some(rows.len());
            }
            rows.push(line);
        }
        sheet.list(rows, focus, 5, &mut self.offset);
        sheet.gap();
        sheet.buttons(&[Btn::SignOut], (current == Some(&ServerItem::SignOut)).then_some(Btn::SignOut));
        self.hosting.note
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        self.hosting.chosen(index, cx);
    }

    fn proven(&mut self, cx: &mut Cx) {
        self.hosting.proven(cx);
    }
}
