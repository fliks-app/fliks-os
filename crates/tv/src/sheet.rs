//! Places the rows and buttons of a pane or a list page, top to bottom.

use crate::{Btn, Head, Row, RowKind, SheetButton};

const PITCH: f32 = 112.0;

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
    pub fn list(&mut self, rows: Vec<Row>, focus: Option<usize>, visible: usize, offset: &mut f32) {
        let tall = |row: &Row| if row.kind == RowKind::Header { 52.0 } else { PITCH };
        let tops: Vec<f32> = rows.iter().scan(0.0, |y, row| Some(std::mem::replace(y, *y + tall(row)))).collect();
        let total: f32 = rows.iter().map(tall).sum();
        let height = total.min(visible as f32 * PITCH);
        *offset = offset.min(total - height).max(0.0);
        if let Some(focus) = focus.filter(|&f| f < rows.len()) {
            // Its header comes along.
            let above = if focus > 0 && rows[focus - 1].kind == RowKind::Header { focus - 1 } else { focus };
            *offset = offset.min(tops[above]).max(tops[focus] + PITCH - height);
        }
        let top = self.y;
        for (i, row) in rows.into_iter().enumerate() {
            let at = tops[i] - *offset;
            let shown = at > -1.0 && at + tall(&row) < height + 1.0;
            let kind = if matches!(row.kind, RowKind::Header | RowKind::Plain) { row.kind } else { RowKind::Item };
            let row = Row { kind, focused: focus == Some(i), shown, ..row };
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
