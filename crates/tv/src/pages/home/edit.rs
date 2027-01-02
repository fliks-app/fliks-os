//! Arranging the home page from itself: controls beside its rows, one pair per zone.

use std::rc::Rc;

use fliks_core::api::ZoneEntry;
use fliks_core::focus::Key;
use fliks_system::tvs::Offer;
use slint::ComponentHandle;

use super::super::{ChoicePage, Cmd, Cx};
use super::{HomePage, Page, Row, RowKey, Source, empty, layout, with_tv};
use crate::sheet::row;
use crate::{HomeData, Row as ChoiceRow, Title, ZoneName};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    Browse,
    /// "Customize home", under the last row.
    Button,
    Edit(At),
}

#[derive(Clone, Debug, PartialEq)]
pub enum At {
    Zone {
        key: String,
        hide: bool,
    },
    Add,
    Options,
    /// The switch of the options' dialog.
    Sync,
    Reset,
    Done,
}

/// A zone this account and box offer, hidden or not.
pub struct Zone {
    pub entry: ZoneEntry,
    key: RowKey,
    /// Its rows, the empty ones too.
    rows: Vec<Rc<Row>>,
}

fn only(key: String) -> At {
    At::Zone { key, hide: false }
}

/// The parts in their places, and the TV's rows.
fn offered(page: &HomePage, cx: &Cx) -> Vec<Rc<Row>> {
    let rows = page.keys.iter().zip(&page.parts).map(|(&key, part)| part.clone().unwrap_or_else(|| empty(key))).collect();
    with_tv(rows, &cx.tv_tiles(Offer::Channels), &cx.tv_tiles(Offer::Apps))
}

/// What a zone is called, from its first row with something in it.
fn kind_name(cx: &Cx, zone: &Zone) -> (i32, String) {
    let (source, id) = zone.key;
    let library = || cx.libraries.iter().find(|l| l.id == id).map(|l| l.name.clone()).unwrap_or_default();
    match source {
        Source::Started => (0, String::new()),
        Source::Recent => (1, String::new()),
        Source::Played => (3, String::new()),
        Source::Apps => (5, String::new()),
        Source::Proposed => (6, zone.rows.iter().find(|r| r.len() > 0).map(|r| r.name.clone()).unwrap_or_default()),
        Source::Queue => (7, String::new()),
        Source::Channels => (8, String::new()),
        Source::Videos | Source::Albums | Source::Spoken => (2, library()),
    }
}

impl HomePage {
    /// The layout on screen: that of a zone held, else the kept one.
    pub(super) fn layout(&self, cx: &Cx) -> Vec<ZoneEntry> {
        self.held.clone().unwrap_or_else(|| layout::stored(cx))
    }

    pub(super) fn zones(&self, cx: &Cx) -> Vec<Zone> {
        let chosen = self.layout(cx);
        let mut zones: Vec<Zone> = Vec::new();
        for row in offered(self, cx) {
            let key = layout::zone(row.key);
            match zones.iter_mut().find(|z| z.entry.key == key) {
                Some(zone) => zone.rows.push(row),
                None => {
                    let entry = ZoneEntry { visible: layout::visible(&chosen, &key), key };
                    zones.push(Zone { entry, key: row.key, rows: vec![row] });
                }
            }
        }
        layout::arrange(zones, &chosen, |z| z.entry.key.clone())
    }

    /// The rows while arranging: every zone shown, an empty one by its title alone.
    pub(super) fn arranged(&self, cx: &Cx) -> Vec<Rc<Row>> {
        let rows = |mut zone: Zone| {
            let (kind, name) = kind_name(cx, &zone);
            zone.rows.retain(|r| r.len() > 0);
            if zone.rows.is_empty() {
                zone.rows.push(Rc::new(Row::new(zone.key, kind, &name, Vec::new())));
            }
            zone.rows
        };
        self.zones(cx).into_iter().filter(|z| z.entry.visible).flat_map(rows).collect()
    }

    fn lines(&self, cx: &Cx) -> Vec<String> {
        self.zones(cx).into_iter().filter(|z| z.entry.visible).map(|z| z.entry.key).collect()
    }

    /// Whether a zone with something in it is kept off the page.
    pub(super) fn hides_something(&self, cx: &Cx) -> bool {
        self.hidden(cx).iter().any(|z| z.rows.iter().any(|r| r.len() > 0))
    }

    pub(super) fn hidden(&self, cx: &Cx) -> Vec<Zone> {
        self.zones(cx).into_iter().filter(|z| !z.entry.visible).collect()
    }

    /// The kept layout with every zone offered here in its place.
    fn current(&self, cx: &Cx) -> Vec<ZoneEntry> {
        let offered: Vec<ZoneEntry> = self.zones(cx).into_iter().map(|z| z.entry).collect();
        layout::merge(&self.layout(cx), &offered)
    }

    fn apply(&mut self, cx: &mut Cx, layout: Vec<ZoneEntry>) {
        layout::save(cx, layout);
        self.lay(cx);
    }

    fn hide(&mut self, cx: &mut Cx, key: &str) {
        let mut all = self.current(cx);
        all.iter_mut().filter(|z| z.key == key).for_each(|z| z.visible = false);
        self.apply(cx, all);
    }

    /// "Customize home": its buttons take the button's place, the first one focused.
    pub(super) fn customize(&mut self, cx: &mut Cx) {
        self.mode = Mode::Edit(self.buttons(cx).remove(0));
        self.lay(cx);
    }

    /// Left from a row's first card: its zone's selector.
    pub(super) fn edit_row(&mut self, cx: &mut Cx) {
        self.mode = Mode::Edit(only(layout::zone(self.rows[self.focus.row()].key)));
        self.lay(cx);
    }

    fn leave(&mut self, cx: &mut Cx) {
        self.mode = Mode::Browse;
        self.lay(cx);
        self.go_top();
    }

    /// The row of `zone` the controls are at: the one left for them, else its first.
    pub(super) fn anchor(&self, zone: &str) -> Option<usize> {
        let of = |r: &usize| self.rows.get(*r).is_some_and(|row| layout::zone(row.key) == zone);
        Some(self.focus.row()).filter(of).or_else(|| (0..self.rows.len()).find(of))
    }

    /// Back to the cards of `zone`, or to the top when it has none.
    fn back_to(&mut self, zone: &str, cx: &mut Cx) {
        let key = self.anchor(zone).map(|r| self.rows[r].key);
        self.mode = Mode::Browse;
        self.on_top = false;
        self.lay(cx);
        match self.rows.iter().position(|r| Some(r.key) == key && r.len() > 0) {
            Some(row) => {
                self.focus.set(row, 0);
                self.follow.moved(cx, Self::settle);
            }
            None => self.go_top(),
        }
    }

    pub(super) fn button_key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Ok => self.customize(cx),
            Key::Up => self.mode = Mode::Browse,
            Key::Back => {
                self.mode = Mode::Browse;
                self.go_top();
            }
            _ => {}
        }
    }

    fn buttons(&self, cx: &Cx) -> Vec<At> {
        let add = (!self.hidden(cx).is_empty()).then_some(At::Add);
        let options = layout::synced(cx).map(|_| At::Options);
        add.into_iter().chain(options).chain([At::Reset, At::Done]).collect()
    }

    pub(super) fn edit_key(&mut self, key: Key, at: At, cx: &mut Cx) {
        if at == At::Sync {
            match key {
                Key::Ok => {
                    let current = self.current(cx);
                    layout::set_sync(cx, layout::synced(cx) != Some(true), current);
                    self.lay(cx);
                }
                Key::Back | Key::Menu => self.mode = Mode::Edit(At::Options),
                _ => {}
            }
            return;
        }
        let lines = self.lines(cx);
        if let (Some(held), At::Zone { key: zone, .. }) = (&mut self.held, &at) {
            match key {
                Key::Up | Key::Down => layout::shift(held, zone, key == Key::Up, &lines),
                Key::Ok => {
                    let dropped = self.held.take().unwrap_or_default();
                    if dropped != self.current(cx) {
                        layout::save(cx, dropped);
                    }
                }
                Key::Back | Key::Menu => self.held = None,
                _ => return,
            }
            return self.lay(cx);
        }
        let buttons = self.buttons(cx);
        let to = match (&at, key) {
            (At::Zone { key: zone, .. }, Key::Back) => return self.back_to(zone, cx),
            (_, Key::Back) => return self.leave(cx),
            (At::Zone { key: zone, hide }, _) => {
                let i = lines.iter().position(|l| l == zone).unwrap_or(0);
                match key {
                    Key::Up => lines.get(i.saturating_sub(1)).cloned().map(only),
                    Key::Down => Some(lines.get(i + 1).cloned().map_or_else(|| buttons[0].clone(), only)),
                    Key::Left => Some(At::Zone { key: zone.clone(), hide: true }),
                    Key::Right if *hide => Some(only(zone.clone())),
                    Key::Right => return self.back_to(zone, cx),
                    Key::Ok if *hide => {
                        self.hide(cx, zone);
                        let left = self.lines(cx);
                        Some(left.get(i.min(left.len().saturating_sub(1))).cloned().map_or(At::Add, only))
                    }
                    Key::Ok => {
                        self.held = Some(self.current(cx));
                        None
                    }
                    _ => None,
                }
            }
            (_, Key::Up) => lines.last().cloned().map(only),
            (_, Key::Left | Key::Right) => {
                let i = buttons.iter().position(|b| *b == at).unwrap_or(0);
                let i = if key == Key::Left { i.saturating_sub(1) } else { (i + 1).min(buttons.len() - 1) };
                Some(buttons[i].clone())
            }
            (At::Add, Key::Ok) => {
                let names = self.hidden(cx).iter().map(|z| ChoiceRow { text: self.zone_name(cx, z).into(), ..row() }).collect();
                cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::AddZone, names))));
                None
            }
            (At::Options, Key::Ok) => Some(At::Sync),
            (At::Reset, Key::Ok) => {
                cx.cmds.push(Cmd::AskResetHome);
                None
            }
            (At::Done, Key::Ok) => return self.leave(cx),
            _ => None,
        };
        if let Some(to) = to {
            self.mode = Mode::Edit(to);
        }
    }

    /// Every zone as on a home never arranged, once confirmed.
    pub(super) fn reset(&mut self, cx: &mut Cx) {
        let mut all = self.current(cx);
        all.iter_mut().for_each(|z| z.visible = layout::visible(&[], &z.key));
        let order: Vec<ZoneEntry> = offered(self, cx).iter().map(|r| ZoneEntry { key: layout::zone(r.key), visible: true }).collect();
        let all = layout::arrange(all, &order, |z| z.key.clone());
        self.apply(cx, all);
    }

    /// The zone picked in the list of the hidden ones: shown last, its selector focused.
    pub(super) fn add(&mut self, index: usize, cx: &mut Cx) {
        let Some(key) = self.hidden(cx).into_iter().nth(index).map(|z| z.entry.key) else { return };
        let mut all = self.current(cx);
        all.retain(|z| z.key != key);
        all.push(ZoneEntry { key: key.clone(), visible: true });
        // The queue is not read while hidden.
        let queue = key == layout::zone((Source::Queue, 0));
        self.mode = Mode::Edit(only(key));
        self.apply(cx, all);
        if queue {
            self.load(cx);
        }
    }

    fn zone_name(&self, cx: &Cx, zone: &Zone) -> String {
        let (kind, name) = kind_name(cx, zone);
        let text = |w: crate::AppWindow| w.global::<ZoneName>().invoke_of(kind, name.as_str().into()).to_string();
        cx.window.upgrade().map(text).unwrap_or_default()
    }

    /// The buttons under the rows and the options' dialog.
    pub(super) fn draw_edit(&self, data: &HomeData, at: &At, cx: &Cx) {
        data.set_can_add(!self.hidden(cx).is_empty());
        data.set_sync(layout::synced(cx).map_or(-1, i32::from));
        let button = match at {
            At::Add => 0,
            At::Options => 1,
            At::Reset => 2,
            At::Done => 3,
            At::Sync | At::Zone { .. } => -1,
        };
        data.set_edit_button(if cx.focused { button } else { -1 });
        data.set_options_open(*at == At::Sync);
    }
}

#[cfg(test)]
mod tests {
    use super::super::Item;
    use super::*;
    use fliks_core::models::{Kind, Media};

    fn page(cx: &mut Cx) -> HomePage {
        let mut page = HomePage::new();
        let film = || vec![Item::new(Media { id: 1, kind: Kind::Movie, ..Media::default() })];
        for (key, items) in [((Source::Recent, 0), film()), ((Source::Videos, 3), film()), ((Source::Albums, 3), film())] {
            page.keys.push(key);
            page.parts.push(Some(Rc::new(Row::new(key, 2, "", items))));
        }
        layout::save(cx, with(&[]));
        page.lay(cx);
        page
    }

    /// `first`, then the zones of `page`: a library's is hidden unless chosen.
    fn with(first: &[&str]) -> Vec<ZoneEntry> {
        first.iter().chain(&["recently-added", "library-recent:3"]).map(|&key| ZoneEntry { key: key.into(), visible: true }).collect()
    }

    fn shown(page: &HomePage) -> Vec<Source> {
        page.rows.iter().map(|r| r.key.0).collect()
    }

    fn press(page: &mut HomePage, cx: &mut Cx, keys: &[Key]) {
        keys.iter().for_each(|&key| page.key(key, cx));
    }

    const AS_BEFORE: [Source; 3] = [Source::Recent, Source::Videos, Source::Albums];
    const LIBRARY_FIRST: [Source; 3] = [Source::Videos, Source::Albums, Source::Recent];

    #[test]
    fn a_held_zone_moves_and_is_saved_only_when_dropped() {
        let mut cx = Cx::test();
        let mut page = page(&mut cx);
        assert_eq!(shown(&page), AS_BEFORE);
        // Left on the first card, OK on its zone, then up: the library's two rows move as one.
        press(&mut page, &mut cx, &[Key::Down, Key::Down, Key::Left, Key::Ok, Key::Up]);
        assert_eq!(shown(&page), LIBRARY_FIRST);
        assert_eq!(layout::stored(&cx), with(&[]), "nothing is saved while held");
        press(&mut page, &mut cx, &[Key::Back]);
        assert_eq!(shown(&page), AS_BEFORE);
        assert_eq!(layout::stored(&cx), with(&[]));
        press(&mut page, &mut cx, &[Key::Ok, Key::Up]);
        page.menu(&mut cx);
        assert_eq!(shown(&page), AS_BEFORE, "Menu puts it back too");
        press(&mut page, &mut cx, &[Key::Ok, Key::Up, Key::Ok]);
        assert_eq!(shown(&page), LIBRARY_FIRST);
        let keys: Vec<String> = layout::stored(&cx).into_iter().map(|z| z.key).collect();
        assert_eq!(keys, ["library-recent:3", "recently-added"]);
    }

    #[test]
    fn left_edits_from_a_row_and_right_goes_back_to_it() {
        let mut cx = Cx::test();
        let mut page = page(&mut cx);
        cx.running = true;
        press(&mut page, &mut cx, &[Key::Down, Key::Left]);
        assert_eq!(page.mode, Mode::Browse, "a held arrow opens nothing");
        cx.running = false;
        press(&mut page, &mut cx, &[Key::Left]);
        assert_eq!(page.mode, Mode::Edit(only("recently-added".into())));
        press(&mut page, &mut cx, &[Key::Down, Key::Left, Key::Right]);
        assert_eq!(page.mode, Mode::Edit(only("library-recent:3".into())));
        press(&mut page, &mut cx, &[Key::Right]);
        assert!(page.mode == Mode::Browse && !page.on_top && page.focus.row() == 1);
        // From the second row of a zone, the controls are on that row.
        press(&mut page, &mut cx, &[Key::Down, Key::Left]);
        assert_eq!(page.anchor("library-recent:3"), Some(2));
    }

    #[test]
    fn an_empty_zone_shows_only_while_arranging() {
        let mut cx = Cx::test();
        let mut page = page(&mut cx);
        layout::save(&mut cx, with(&["queue"]));
        let queue = (Source::Queue, 0);
        page.keys.insert(0, queue);
        page.parts.insert(0, Some(empty(queue)));
        page.lay(&mut cx);
        press(&mut page, &mut cx, &[Key::Down, Key::Left]);
        assert_eq!(shown(&page), [Source::Queue, Source::Recent, Source::Videos, Source::Albums]);
        assert_eq!(page.anchor("recently-added"), Some(1), "the focused row is still the focused one");
        press(&mut page, &mut cx, &[Key::Up, Key::Back]);
        assert_eq!(shown(&page), AS_BEFORE);
        assert!(page.on_top && page.mode == Mode::Browse, "an empty zone has no card to go back to");
    }

    #[test]
    fn customize_home_puts_its_buttons_in_the_button_s_place() {
        let mut cx = Cx::test();
        let mut page = page(&mut cx);
        press(&mut page, &mut cx, &[Key::Down, Key::Down, Key::Down, Key::Down, Key::Ok]);
        assert_eq!(page.mode, Mode::Edit(At::Reset));
        press(&mut page, &mut cx, &[Key::Up]);
        assert_eq!(page.mode, Mode::Edit(only("library-recent:3".into())));
    }

    #[test]
    fn a_zone_hidden_from_its_selector_comes_back_last_when_added() {
        let mut cx = Cx::test();
        let mut page = page(&mut cx);
        press(&mut page, &mut cx, &[Key::Down, Key::Left, Key::Left, Key::Ok]);
        assert_eq!(shown(&page), [Source::Videos, Source::Albums]);
        assert_eq!(page.mode, Mode::Edit(only("library-recent:3".into())));
        page.mode = Mode::Edit(At::Add);
        page.chosen(0, &mut cx);
        assert_eq!(shown(&page), LIBRARY_FIRST);
        assert_eq!(page.mode, Mode::Edit(only("recently-added".into())));
    }

    #[test]
    fn a_server_without_layouts_offers_no_options() {
        let mut cx = Cx::test();
        let mut page = page(&mut cx);
        assert_eq!(page.buttons(&cx), [At::Reset, At::Done]);
        page.mode = Mode::Edit(At::Reset);
        press(&mut page, &mut cx, &[Key::Left]);
        assert_eq!(page.mode, Mode::Edit(At::Reset));
    }

    #[test]
    fn reset_asks_first_and_hides_the_queue_and_the_libraries() {
        let mut cx = Cx::test();
        let mut page = page(&mut cx);
        let queue = (Source::Queue, 0);
        page.keys.insert(0, queue);
        page.parts.insert(0, Some(empty(queue)));
        layout::save(&mut cx, with(&["queue"]));
        page.mode = Mode::Edit(At::Reset);
        press(&mut page, &mut cx, &[Key::Ok]);
        assert!(matches!(cx.cmds.pop(), Some(Cmd::AskResetHome)));
        assert!(layout::visible(&layout::stored(&cx), "queue"), "nothing until confirmed");
        page.chosen(0, &mut cx);
        assert!(!layout::visible(&layout::stored(&cx), "queue"));
        assert_eq!(shown(&page), [Source::Recent]);
        assert_eq!(page.mode, Mode::Edit(At::Reset));
    }

    #[test]
    fn with_every_zone_hidden_the_page_still_leads_to_its_arrangement() {
        let mut cx = Cx::test();
        let mut page = page(&mut cx);
        press(&mut page, &mut cx, &[Key::Down, Key::Left, Key::Left, Key::Ok, Key::Left, Key::Ok]);
        assert!(page.rows.is_empty() && page.mode == Mode::Edit(At::Add));
        press(&mut page, &mut cx, &[Key::Back]);
        assert!(page.on_top && page.mode == Mode::Browse);
        press(&mut page, &mut cx, &[Key::Ok]);
        assert_eq!(page.mode, Mode::Edit(At::Add));
    }
}
