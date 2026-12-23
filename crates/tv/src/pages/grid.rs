use std::rc::Rc;

use fliks_core::focus::{Focus, Key};
use fliks_core::models::{Kind, Media, Page as Paged};
use slint::{ComponentHandle, VecModel};

use super::{Cmd, Cx, Page, Section, title};
use crate::draw::{self, scroll, slots, sync};
use crate::images::Spec;
use crate::{AppWindow, Card, GridData, Screen};

/// Rows of cells kept alive: those in view and one before, one after.
const ROWS: usize = 5;
const PAGE_SIZE: usize = 60;

/// Every movie, or every show.
pub struct GridPage {
    kind: Kind,
    items: Vec<Media>,
    total: usize,
    pages: usize,
    loading: bool,
    loaded: bool,
    focus: Focus,
    /// Set from the width of the page.
    cols: usize,
    top: usize,
    cells: Rc<VecModel<Card>>,
}

impl GridPage {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            items: Vec::new(),
            total: 0,
            pages: 0,
            loading: false,
            loaded: false,
            focus: Focus::grid(0, 1),
            cols: 1,
            top: 0,
            cells: Rc::default(),
        }
    }

    fn add(&mut self, page: Paged<Media>) {
        self.total = if page.data.is_empty() { self.items.len() } else { page.total };
        self.items.extend(page.data);
        self.pages += 1;
        self.loading = false;
        self.loaded = true;
        self.focus.resize_grid(self.items.len(), self.cols);
    }
}

impl Page for GridPage {
    fn screen(&self) -> Screen {
        Screen::Grid
    }

    fn section(&self) -> Option<Section> {
        Some(if self.kind == Kind::Series { Section::Shows } else { Section::Movies })
    }

    fn load(&mut self, cx: &mut Cx) {
        self.loading = true;
        let kind = if self.kind == Kind::Series { "series" } else { "movie" };
        let path = format!("/api/media?type={kind}&sortBy=title&sortOrder=ASC&page={}&limit={PAGE_SIZE}", self.pages + 1);
        cx.fetch(move |c| c.get::<Paged<Media>>(&path), |page: &mut Self, _, found| page.add(found));
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Ok => {
                if let Some(media) = self.items.get(self.focus.row() * self.cols + self.focus.col()) {
                    cx.cmds.push(Cmd::Open(title(media.clone())));
                }
            }
            Key::Back => cx.cmds.push(Cmd::Back),
            _ => {
                if !self.focus.press(key) && key == Key::Left {
                    return cx.cmds.push(Cmd::OpenRail);
                }
                self.top = scroll(self.top, self.focus.row(), 2);
                let near_end = (self.focus.row() + 4) * self.cols >= self.items.len();
                if near_end && !self.loading && self.items.len() < self.total {
                    self.load(cx);
                }
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) -> Option<Spec> {
        let data = window.global::<GridData>();
        let cols = cx.across(216.0, 216.0, 32.0);
        if cols != self.cols {
            self.cols = cols;
            self.focus.resize_grid(self.items.len(), cols);
            self.top = scroll(self.top, self.focus.row(), 2);
        }
        // The columns share what is left of the width.
        data.set_pitch((cx.size().0 - 216.0 + 32.0) / cols as f32);
        let at = self.focus.row() * self.cols + self.focus.col();
        let first = self.top.saturating_sub(1) * self.cols;
        let cells = slots(first, self.items.len(), ROWS * cols).into_iter().map(|index| {
            let Some((i, media)) = index.and_then(|i| Some((i, self.items.get(i)?))) else { return Card::default() };
            let mut cell = draw::poster(&mut cx.images, media, i % cols, true, 216, cx.focused && i == at);
            cell.row = (i / cols) as i32;
            cell
        });
        sync(&self.cells, cells.collect());
        data.set_cells(self.cells.clone().into());
        data.set_kind(i32::from(self.kind == Kind::Series));
        data.set_top(self.top as i32);
        data.set_loaded(self.loaded);
        data.set_empty(self.loaded && self.items.is_empty());
        None
    }
}
