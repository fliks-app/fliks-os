use std::rc::Rc;

use fliks_core::api::encode;
use fliks_core::focus::{Focus, Key};
use fliks_core::models::{Genre, List, Media, Page as Paged};
use slint::{ComponentHandle, VecModel};

use super::{Cmd, Cx, MARGIN, Page, Section, title};
use crate::cursor::Cursor;
use crate::draw::{self, slots, sync};
use crate::sheet::{Sheet, row};
use crate::shelf::Follow;
use crate::{AppWindow, Card, GridData, Head, Row, RowKind, Screen, Title};

/// Rows of cells kept alive: those in view and one before, one after.
const ROWS: usize = 5;
const PAGE_SIZE: usize = 60;
const GAP: f32 = 28.0;
/// The title under a poster.
const CAPTION: f32 = 56.0;
/// How much of the screen the rows have, under the first line of the page.
const VIEW: f32 = 784.0;

#[derive(Clone, PartialEq)]
enum Pick {
    Genre(Option<String>),
    Sort(Title),
}

/// Every title of a library.
pub struct GridPage {
    library: i64,
    items: Vec<Media>,
    total: usize,
    pages: usize,
    loading: bool,
    loaded: bool,
    focus: Focus,
    follow: Follow,
    /// Set from the width of the page.
    cols: usize,
    width: f32,
    genres: Vec<String>,
    genre: Option<String>,
    sort: Title,
    /// Focus is on "Sort and filter", or in its list.
    on_filter: bool,
    picking: bool,
    picks: Cursor<Pick>,
    offset: f32,
    cells: Rc<VecModel<Card>>,
    choices: Rc<VecModel<Row>>,
}

/// How many columns fit the page, and how wide they are.
fn columns(room: f32) -> (usize, f32) {
    let cols = ((room + GAP) / 250.0).round().max(1.0);
    (cols as usize, (room - (cols - 1.0) * GAP) / cols)
}

impl GridPage {
    pub fn new(library: i64) -> Self {
        Self {
            library,
            items: Vec::new(),
            total: 0,
            pages: 0,
            loading: false,
            loaded: false,
            focus: Focus::grid(0, 1),
            follow: Follow::default(),
            cols: 1,
            width: 1.0,
            genres: Vec::new(),
            genre: None,
            sort: Title::ByAdded,
            on_filter: false,
            picking: false,
            picks: Cursor::default(),
            offset: 0.0,
            cells: Rc::default(),
            choices: Rc::default(),
        }
    }

    fn query(&self) -> String {
        let order = match self.sort {
            Title::ByTitle => "sortBy=title&sortOrder=ASC",
            Title::ByYear => "sortBy=year&sortOrder=DESC",
            _ => "sortBy=added&sortOrder=DESC",
        };
        let genre = self.genre.as_deref().map(|g| format!("&genre={}", encode(g))).unwrap_or_default();
        format!("/api/media?libraryId={}&{order}{genre}&limit={PAGE_SIZE}&page={}", self.library, self.pages + 1)
    }

    fn add(&mut self, page: Paged<Media>) {
        if self.pages == 0 {
            self.items.clear();
            self.focus = Focus::grid(0, 1);
        }
        self.items.extend(page.data.iter().filter(|m| m.kind.supported()).cloned());
        self.total = if page.data.is_empty() { self.items.len() } else { page.total };
        self.pages += 1;
        self.loading = false;
        self.loaded = true;
        self.focus.resize_grid(self.items.len(), self.cols);
    }

    fn at(&self) -> usize {
        self.focus.row() * self.cols + self.focus.col()
    }

    fn pitch(&self) -> f32 {
        self.width * 1.5 + CAPTION + GAP
    }

    /// The focused row is the first whole one, down to the end of the list.
    fn scroll(&self) -> f32 {
        let end = self.items.len().div_ceil(self.cols) as f32 * self.pitch() - VIEW;
        (self.focus.row() as f32 * self.pitch()).min(end.max(0.0))
    }

    fn pick(&mut self, cx: &mut Cx) {
        match self.picks.current().cloned() {
            Some(Pick::Genre(genre)) => self.genre = genre,
            Some(Pick::Sort(sort)) => self.sort = sort,
            None => return,
        }
        self.pages = 0;
        self.load(cx);
    }

    /// Not before the first titles: they would take the keys from the list.
    fn open_picks(&mut self) {
        (self.on_filter, self.picking) = (self.loaded, self.loaded);
    }

    fn filter_key(&mut self, key: Key, cx: &mut Cx) {
        if self.picking {
            match key {
                Key::Ok => self.pick(cx),
                Key::Back | Key::Left | Key::Right => self.picking = false,
                _ => drop(self.picks.press(key)),
            }
            return;
        }
        match key {
            Key::Ok => self.open_picks(),
            Key::Up => cx.cmds.push(Cmd::OpenBar),
            Key::Down if !self.items.is_empty() => {
                self.on_filter = false;
                self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
            }
            Key::Back => cx.cmds.push(Cmd::Back),
            _ => {}
        }
    }

    /// The list under "Sort and filter".
    fn draw_choices(&mut self, data: &GridData) {
        let genres = std::iter::once(None).chain(self.genres.iter().cloned().map(Some)).map(Pick::Genre);
        let sorts = [Title::ByAdded, Title::ByTitle, Title::ByYear].map(Pick::Sort);
        let picks: Vec<Pick> = sorts.into_iter().chain(genres.filter(|_| !self.genres.is_empty())).collect();
        self.picks.set(picks.clone(), Vec::new());
        let head = |head| Row { kind: RowKind::Header, head, ..row() };
        let (mut rows, mut focus) = (Vec::new(), None);
        for pick in &picks {
            match pick {
                Pick::Genre(None) => rows.push(head(Head::Genre)),
                Pick::Sort(Title::ByAdded) => rows.push(head(Head::Sort)),
                _ => {}
            }
            if self.picking && self.picks.current() == Some(pick) {
                focus = Some(rows.len());
            }
            rows.push(match pick {
                Pick::Genre(None) => Row { title: Title::EveryGenre, check: self.genre.is_none(), ..row() },
                Pick::Genre(Some(g)) => Row { text: g.as_str().into(), check: self.genre.as_ref() == Some(g), ..row() },
                Pick::Sort(sort) => Row { title: *sort, check: self.sort == *sort, ..row() },
            });
        }
        let mut sheet = Sheet::new(480.0);
        sheet.list(rows, focus, 7, &mut self.offset);
        data.set_choices_height(sheet.height());
        sync(&self.choices, sheet.rows);
        data.set_choices(self.choices.clone().into());
    }
}

impl Page for GridPage {
    fn screen(&self) -> Screen {
        Screen::Grid
    }

    fn section(&self) -> Option<Section> {
        Some(Section::Library(self.library))
    }

    fn load(&mut self, cx: &mut Cx) {
        self.loading = true;
        let path = self.query();
        let asked = path.clone();
        cx.fetch(
            move |c| c.get::<Paged<Media>>(&path),
            move |page: &mut Self, _, found| {
                // An answer to an older choice is stale.
                if page.query() == asked {
                    page.add(found);
                }
            },
        );
        if self.genres.is_empty() {
            let path = format!("/api/media/genres?libraryId={}", self.library);
            cx.spawn(
                move |c| c.get::<List<Genre>>(&path),
                |page: &mut Self, _, found| page.genres = found.map(|l| l.0.into_iter().map(|g| g.genre).collect()).unwrap_or_default(),
            );
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if self.on_filter || self.items.is_empty() {
            return self.filter_key(key, cx);
        }
        match key {
            Key::Ok => {
                if let Some(media) = self.items.get(self.at()) {
                    cx.cmds.push(Cmd::Open(title(media.clone())));
                }
            }
            Key::Back if self.focus.row() > 0 => self.focus.set(0, 0),
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Up if self.focus.row() == 0 => self.on_filter = true,
            _ => {
                if self.focus.press(key) {
                    self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
                }
                let near_end = (self.focus.row() + 4) * self.cols >= self.items.len();
                if near_end && !self.loading && self.items.len() < self.total {
                    self.load(cx);
                }
            }
        }
    }

    fn at_top(&self) -> bool {
        self.focus.row() == 0
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<GridData>();
        let (cols, width) = columns(cx.size().0 - 2.0 * MARGIN);
        self.width = width;
        if cols != self.cols {
            self.cols = cols;
            self.focus.resize_grid(self.items.len(), cols);
        }
        let on_filter = self.on_filter || self.items.is_empty();
        let at = self.at();
        if self.follow.rested()
            && let Some(media) = self.items.get(at)
        {
            // Ready when its page opens.
            draw::behind(media, cx.size()).and_then(|spec| cx.images.get(spec));
        }
        let first = self.focus.row().saturating_sub(2) * cols;
        let cells = slots(first, self.items.len(), ROWS * cols).into_iter().map(|index| {
            let Some((i, media)) = index.and_then(|i| Some((i, self.items.get(i)?))) else { return Card::default() };
            let (image, loaded) = draw::ready(&mut cx.images, draw::poster(media, width.round() as u32));
            Card {
                title: media.title.as_str().into(),
                image,
                loaded,
                x: (i % cols) as f32 * (width + GAP),
                row: (i / cols) as i32,
                shown: true,
                focused: cx.focused && !on_filter && i == at,
                ..Card::default()
            }
        });
        sync(&self.cells, cells.collect());
        data.set_cells(self.cells.clone().into());
        data.set_cell_width(width);
        data.set_pitch_y(self.pitch());
        data.set_scroll(self.scroll());
        data.set_loaded(self.loaded);
        data.set_count(self.total as i32);
        data.set_genre(self.genre.as_deref().unwrap_or_default().into());
        data.set_sort(self.sort);
        data.set_filter_focused(on_filter && cx.focused && !self.picking);
        data.set_picking(self.picking);
        self.draw_choices(&data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_columns_fill_the_page() {
        for (room, count) in [(1728.0, 7), (2388.0, 10)] {
            let (cols, width) = columns(room);
            assert_eq!(cols, count);
            assert!((cols as f32 * (width + GAP) - GAP - room).abs() < 0.01);
        }
    }

    #[test]
    fn the_sort_list_waits_for_the_first_titles() {
        let mut page = GridPage::new(1);
        page.open_picks();
        assert!(!page.picking && !page.on_filter);
        page.add(Paged { data: Vec::new(), total: 0 });
        page.open_picks();
        assert!(page.picking && page.on_filter);
    }
}
