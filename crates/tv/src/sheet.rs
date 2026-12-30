//! Places the rows and buttons of a pane or a list page, top to bottom.

use std::rc::Rc;

use slint::VecModel;

use crate::draw::sync;
use crate::{Btn, Head, Row, RowKind, SheetButton, SheetView};

const PITCH: f32 = 112.0;
/// A row without the gap under it.
const BODY: f32 = 104.0;
const GAP: f32 = PITCH - BODY;
/// The second line of a `tall` row's hint.
const LINE: f32 = 32.0;
/// Under a row that stands `apart`.
const APART: f32 = 24.0;
/// Above a header that follows rows: it belongs to those under it.
const SECTION: f32 = 28.0;
/// How far a list fades out where it goes on. The focused row stays clear of it.
const FADE: f32 = 64.0;
/// From the end of a list to the end of the buttons under it.
const BUTTONS: f32 = GAP + 24.0 + 12.0 + 76.0;
const SCREEN: f32 = 1080.0;
/// Between a list with nothing under it and the bottom of the screen.
const MARGIN: f32 = 54.0;

#[derive(Default)]
pub struct Sheet {
    width: f32,
    y: f32,
    pub rows: Vec<Row>,
    /// Those that scroll, from the top of their list.
    pub list: Vec<Row>,
    /// Where the list is, what it shows of itself, from where, and all it has.
    top: f32,
    room: f32,
    offset: f32,
    extent: f32,
    pub buttons: Vec<SheetButton>,
    buttons_y: f32,
}

/// The sheet on screen, whose rows are kept from one drawing to the next.
#[derive(Default)]
pub struct Shown {
    rows: Rc<VecModel<Row>>,
    list: Rc<VecModel<Row>>,
    buttons: Rc<VecModel<SheetButton>>,
}

impl Shown {
    pub fn show(&self, sheet: Sheet) -> SheetView {
        sync(&self.rows, sheet.rows);
        sync(&self.list, sheet.list);
        sync(&self.buttons, sheet.buttons);
        SheetView {
            rows: self.rows.clone().into(),
            list: self.list.clone().into(),
            top: sheet.top,
            height: sheet.room,
            offset: sheet.offset,
            extent: sheet.extent,
            buttons: self.buttons.clone().into(),
            buttons_y: sheet.buttons_y,
        }
    }
}

impl Sheet {
    pub fn new(width: f32) -> Self {
        Self { width, ..Self::default() }
    }

    fn place(&mut self, mut row: Row, x: f32, y: f32, w: f32) {
        (row.x, row.y, row.w) = (x, y, w);
        self.rows.push(row);
    }

    pub fn header(&mut self, head: Head) {
        self.place(Row { kind: RowKind::Header, head, battery: -1, ..Row::default() }, 0.0, self.y, self.width);
        self.y += 52.0;
    }

    /// Information that cannot be focused; `half` is its column of two.
    pub fn card(&mut self, row: Row, half: Option<usize>) {
        let row = Row { kind: RowKind::Card, ..row };
        match half {
            Some(col) => {
                let w = (self.width - 20.0) / 2.0;
                self.place(row, col as f32 * (w + 20.0), self.y, w);
                if col == 1 {
                    self.y += PITCH;
                }
            }
            None => {
                self.place(row, 0.0, self.y, self.width);
                self.y += PITCH;
            }
        }
    }

    /// Focusable rows and their headers, `visible` rows high; `offset` follows the focused one.
    pub fn list(&mut self, rows: Vec<Row>, focus: Option<usize>, visible: usize, offset: &mut f32) {
        let lines = rows.iter().map(|r| body(r) - BODY + apart(r)).sum::<f32>();
        self.scroll(rows, focus, visible as f32 * PITCH - GAP + lines, offset);
    }

    /// A `list` with nothing under it, down to the page's margin. `top` is where the sheet starts.
    pub fn fill(&mut self, rows: Vec<Row>, focus: Option<usize>, top: f32, offset: &mut f32) {
        self.scroll(rows, focus, SCREEN - MARGIN - top - self.y, offset);
    }

    /// The list moves as little as the focused row needs to be clear of both fades.
    fn scroll(&mut self, rows: Vec<Row>, focus: Option<usize>, room: f32, offset: &mut f32) {
        let mut total = 0.0;
        let mut tops = Vec::with_capacity(rows.len());
        for row in &rows {
            if row.kind == RowKind::Header && total > 0.0 {
                total += SECTION;
            }
            tops.push(total);
            total += if row.kind == RowKind::Header { 52.0 } else { body(row) + GAP + apart(row) };
        }
        let end = (total - GAP).max(0.0);
        let height = end.min(room);
        if let Some(focus) = focus.filter(|&f| f < rows.len()) {
            // Its header comes along.
            let first = if focus > 0 && rows[focus - 1].kind == RowKind::Header { focus - 1 } else { focus };
            follow(offset, tops[first], tops[focus] + body(&rows[focus]), end, height);
        }
        *offset = offset.min(end - height).max(0.0);
        for (i, row) in rows.into_iter().enumerate() {
            let kind = if matches!(row.kind, RowKind::Header | RowKind::Plain) { row.kind } else { RowKind::Item };
            self.list.push(Row { kind, focused: focus == Some(i), y: tops[i], w: self.width, ..row });
        }
        (self.top, self.room, self.offset, self.extent) = (self.y, height, *offset, end);
        self.y += height + GAP;
    }

    /// A `fill` that leaves room for a `gap` and `buttons`.
    pub fn fill_above_buttons(&mut self, rows: Vec<Row>, focus: Option<usize>, top: f32, offset: &mut f32) {
        self.fill(rows, focus, top + BUTTONS, offset);
    }

    /// A `fill` that leaves room for a `gap`, one card and `buttons`.
    pub fn fill_above_question(&mut self, rows: Vec<Row>, focus: Option<usize>, top: f32, offset: &mut f32) {
        self.fill_above_buttons(rows, focus, top + PITCH, offset);
    }

    #[cfg(test)]
    pub fn buttons_y(&self) -> f32 {
        self.buttons_y
    }

    pub fn gap(&mut self) {
        self.y += APART;
    }

    pub fn buttons(&mut self, labels: &[Btn], focus: Option<Btn>) {
        self.buttons_y = self.y + 12.0;
        self.buttons = labels.iter().map(|&label| SheetButton { label, focused: focus == Some(label) }).collect();
    }
}

fn body(row: &Row) -> f32 {
    if row.tall { BODY + LINE } else { BODY }
}

fn apart(row: &Row) -> f32 {
    if row.apart { APART } else { 0.0 }
}

/// Moves `offset` as little as what goes from `top` to `bottom` needs to be clear of both fades.
pub fn follow(offset: &mut f32, top: f32, bottom: f32, end: f32, height: f32) {
    *offset = offset.min(top - FADE).max(bottom + FADE - height).min(end - height).max(0.0);
}

/// A row without a place yet.
pub fn row() -> Row {
    Row { battery: -1, ..Row::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_section_stands_apart_from_the_one_before() {
        let header = || Row { kind: RowKind::Header, ..row() };
        let mut sheet = Sheet::new(100.0);
        sheet.list(vec![header(), row(), header(), row()], None, 7, &mut 0.0);
        let tops: Vec<f32> = sheet.list.iter().map(|r| r.y).collect();
        assert_eq!(tops, [0.0, 52.0, 52.0 + PITCH + SECTION, 104.0 + PITCH + SECTION]);
        assert_eq!(sheet.y, 104.0 + 2.0 * PITCH + SECTION);
    }

    #[test]
    fn the_focused_row_is_clear_of_both_fades() {
        let header = || Row { kind: RowKind::Header, ..row() };
        for sections in [1, 2, 3, 12] {
            let rows: Vec<Row> = (0..12).flat_map(|i| (i % sections == 0).then(header).into_iter().chain([row()])).collect();
            let stops: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].kind != RowKind::Header).collect();
            for visible in 3..8 {
                let mut offset = 0.0;
                let bottom = visible as f32 * PITCH - GAP;
                for &focus in stops.iter().chain(stops.iter().rev()) {
                    let mut sheet = Sheet::new(100.0);
                    sheet.list(rows.clone(), Some(focus), visible, &mut offset);
                    assert_eq!(sheet.room, bottom);
                    let (on, last) = (sheet.list[focus].y - offset, sheet.list.last().unwrap().y - offset);
                    assert!(on >= 0.0 && on + BODY <= bottom, "whole");
                    assert!(offset == 0.0 || on >= FADE, "clear of the fade above");
                    assert!(last + BODY == bottom || on + BODY <= bottom - FADE, "and of the one below");
                }
            }
        }
    }

    #[test]
    fn the_buttons_under_a_long_list_stop_at_the_margin() {
        let mut sheet = Sheet::new(100.0);
        sheet.fill_above_buttons(vec![row(); 12], None, 250.0, &mut 0.0);
        sheet.gap();
        sheet.buttons(&[Btn::Done], None);
        assert_eq!(250.0 + sheet.buttons_y + 76.0, SCREEN - MARGIN);
    }

    #[test]
    fn a_list_with_nothing_under_it_stops_at_the_margin() {
        let mut sheet = Sheet::new(100.0);
        sheet.fill(vec![row(); 12], Some(11), 178.0, &mut 0.0);
        assert_eq!(178.0 + sheet.list[11].y - sheet.offset + BODY, SCREEN - MARGIN);
    }

    #[test]
    fn a_tall_row_moves_the_next_ones_down() {
        let mut sheet = Sheet::new(100.0);
        sheet.list(vec![Row { tall: true, ..row() }, row()], Some(1), 2, &mut 0.0);
        assert!(sheet.list.len() == 2 && sheet.list[1].y == PITCH + LINE && sheet.y == 2.0 * PITCH + LINE);
    }

    #[test]
    fn a_list_that_fits_is_whole() {
        let mut sheet = Sheet::new(100.0);
        sheet.list(vec![row(), row(), row()], Some(2), 3, &mut 0.0);
        assert!(sheet.list.len() == 3 && sheet.offset == 0.0 && sheet.room == sheet.extent);
    }
}
