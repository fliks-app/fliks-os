//! Places the rows and buttons of a pane or a list page, top to bottom.

use crate::{Btn, Head, Row, RowKind, SheetButton};

const PITCH: f32 = 112.0;
/// A row without the gap under it.
const BODY: f32 = 104.0;
/// Above a header that follows rows: it belongs to those under it.
const SECTION: f32 = 28.0;
/// What shows, at least, of the row a list goes on with.
const PEEK: f32 = 56.0;
/// What is cut from it, at least.
const CUT: f32 = 16.0;
const SCREEN: f32 = 1080.0;
/// Between the last row and the bottom of the screen.
const MARGIN: f32 = 54.0;

#[derive(Default)]
pub struct Sheet {
    width: f32,
    y: f32,
    pub rows: Vec<Row>,
    pub buttons: Vec<SheetButton>,
    pub buttons_y: f32,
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
        let row = Row { kind: RowKind::Header, head, shown: true, battery: -1, ..Row::default() };
        self.place(row, 0.0, self.y, self.width);
        self.y += 52.0;
    }

    /// Information that cannot be focused; `half` is its column of two.
    pub fn card(&mut self, row: Row, half: Option<usize>) {
        let row = Row { kind: RowKind::Card, shown: true, ..row };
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
    /// Where the list goes on, up or down, its next row is cut and fades out.
    pub fn list(&mut self, rows: Vec<Row>, focus: Option<usize>, visible: usize, offset: &mut f32) {
        self.scroll(rows, focus, visible as f32 * PITCH, 0.0, offset);
    }

    /// A `list` with nothing under it: it goes on to the bottom of the screen. `top` is where the sheet starts.
    pub fn fill(&mut self, rows: Vec<Row>, focus: Option<usize>, top: f32, offset: &mut f32) {
        self.scroll(rows, focus, SCREEN - top - self.y, MARGIN - (PITCH - BODY), offset);
    }

    /// `rest` stays empty under the last row; without it, something follows the list.
    fn scroll(&mut self, rows: Vec<Row>, focus: Option<usize>, room: f32, rest: f32, offset: &mut f32) {
        let tall = |row: &Row| if row.kind == RowKind::Header { 52.0 } else { PITCH };
        let mut total = 0.0;
        let mut tops = Vec::with_capacity(rows.len());
        for row in &rows {
            if row.kind == RowKind::Header && total > 0.0 {
                total += SECTION;
            }
            tops.push(total);
            total += tall(row);
        }
        let height = (total + rest).min(room);
        let last = total + rest - height;
        *offset = offset.min(last).max(0.0);
        // Only a row is cut, never a header.
        let items: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].kind != RowKind::Header).collect();
        let focus = focus.filter(|&f| f < rows.len());
        if let Some(focus) = focus {
            let before = items.iter().rfind(|&&i| i < focus).map_or(0.0, |&i| tops[i] + BODY - PEEK);
            let after = items.iter().find(|&&i| i > focus).map_or(total + rest, |&i| tops[i] + PEEK);
            *offset = offset.min(before).max(after - height).min(tops[focus]).min(last).max(0.0);
        }
        // The first row in sight touches the top: any room left goes to the bottom.
        if let Some(&i) = items.iter().find(|&&i| tops[i] + BODY - PEEK >= *offset).filter(|_| *offset > 0.0) {
            *offset = offset.max(tops[i] + CUT).min(focus.map_or(f32::MAX, |f| tops[f]));
        }
        let (start, mut end) = (*offset, *offset + height);
        // The screen cuts anywhere; above something else, enough of the row has to show.
        let peek = if rest > 0.0 { 0.0 } else { PEEK };
        if let Some(&i) = items.iter().rfind(|&&i| tops[i] + peek <= end).filter(|_| end < total - (PITCH - BODY)) {
            let header = rest > 0.0 && end > tops[i] + PITCH + SECTION;
            end = if header { end } else { end.min(tops[i] + BODY - CUT) };
        }
        // A list too short for both keeps the focused row whole.
        if let Some(focus) = focus {
            end = end.max(tops[focus] + BODY);
        }
        let top = self.y;
        for (i, row) in rows.into_iter().enumerate() {
            let at = tops[i] - *offset;
            let body = if row.kind == RowKind::Header { 36.0 } else { BODY };
            let (above, below) = ((start - tops[i]).clamp(0.0, body), (tops[i] + body - end).clamp(0.0, body));
            let shown = above < body && below < body;
            let kind = if matches!(row.kind, RowKind::Header | RowKind::Plain) { row.kind } else { RowKind::Item };
            let row = Row { kind, focused: focus == Some(i), shown, above, below, ..row };
            self.place(row, 0.0, top + at, self.width);
        }
        self.y = top + height;
    }

    pub fn height(&self) -> f32 {
        self.y
    }

    pub fn gap(&mut self) {
        self.y += 24.0;
    }

    pub fn buttons(&mut self, labels: &[Btn], focus: Option<Btn>) {
        self.buttons_y = self.y + 12.0;
        self.buttons = labels.iter().map(|&label| SheetButton { label, focused: focus == Some(label) }).collect();
    }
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
        let tops: Vec<f32> = sheet.rows.iter().map(|r| r.y).collect();
        assert_eq!(tops, [0.0, 52.0, 52.0 + PITCH + SECTION, 104.0 + PITCH + SECTION]);
        assert_eq!(sheet.height(), 104.0 + 2.0 * PITCH + SECTION);
    }

    #[test]
    fn a_list_that_goes_on_shows_a_part_of_its_next_row() {
        let header = || Row { kind: RowKind::Header, ..row() };
        for sections in [1, 2, 3, 12] {
            let rows: Vec<Row> = (0..12).flat_map(|i| (i % sections == 0).then(header).into_iter().chain([row()])).collect();
            let stops: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].kind != RowKind::Header).collect();
            for visible in 4..8 {
                let mut offset = 0.0;
                for &focus in stops.iter().chain(stops.iter().rev()) {
                    let mut sheet = Sheet::new(100.0);
                    sheet.list(rows.clone(), Some(focus), visible, &mut offset);
                    let shown: Vec<&Row> = sheet.rows.iter().filter(|r| r.shown).collect();
                    let (first, last) = (shown[0], shown[shown.len() - 1]);
                    let on = &sheet.rows[focus];
                    assert!(on.shown && on.above == 0.0 && on.below == 0.0, "the focused row is whole");
                    assert!(first.y + first.above < 1.0, "nothing empty at the top");
                    assert_eq!(first.above > 0.0, !sheet.rows[0].shown || sheet.rows[0].above > 0.0);
                    assert_eq!(last.below > 0.0, focus != stops[11] && !sheet.rows.last().is_some_and(|r| r.shown && r.below == 0.0));
                    assert!(shown.iter().all(|r| r.kind != RowKind::Header || r.above + r.below == 0.0), "a header is whole");
                    assert!(shown.iter().all(|r| BODY - r.above - r.below >= PEEK), "enough of a row to see it");
                    assert!(shown.iter().all(|r| r.y + r.above >= 0.0 && r.y - r.below + 36.0 <= sheet.height()));
                }
            }
        }
    }

    #[test]
    fn a_list_with_nothing_under_it_reaches_the_bottom_of_the_screen() {
        let header = || Row { kind: RowKind::Header, ..row() };
        let rows: Vec<Row> = (0..12).flat_map(|i| (i % 3 == 0).then(header).into_iter().chain([row()])).collect();
        let stops: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].kind != RowKind::Header).collect();
        for top in [178.0, 250.0] {
            let mut offset = 0.0;
            for &focus in stops.iter().chain(stops.iter().rev()) {
                let mut sheet = Sheet::new(100.0);
                sheet.fill(rows.clone(), Some(focus), top, &mut offset);
                let on = &sheet.rows[focus];
                assert!(on.shown && on.above == 0.0 && on.below == 0.0, "the focused row is whole");
                let last = sheet.rows.iter().rfind(|r| r.shown).unwrap();
                let end = top + last.y + if last.kind == RowKind::Header { 36.0 } else { BODY } - last.below;
                let done = sheet.rows.last().is_some_and(|r| r.shown && r.below == 0.0);
                assert!(done || end >= SCREEN - (CUT + PITCH - BODY + SECTION), "focus {focus}: ends at {end}");
                assert!(focus != stops[11] || done);
            }
        }
    }

    #[test]
    fn a_list_that_fits_is_whole() {
        let mut sheet = Sheet::new(100.0);
        sheet.list(vec![row(), row(), row()], Some(2), 3, &mut 0.0);
        assert!(sheet.rows.iter().all(|r| r.shown && r.above == 0.0 && r.below == 0.0));
    }
}
