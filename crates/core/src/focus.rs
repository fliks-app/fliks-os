//! Arrow-key focus over rows of items. The UI only draws the focused cell.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Home,
    Menu,
    PlayPause,
    Rewind,
    Forward,
    VolumeUp,
    VolumeDown,
    Mute,
    Power,
    Play,
    Pause,
    Stop,
    /// The TV's own channels.
    Channels,
}

/// What Rewind and Forward move by where the list does not count its own.
pub const SCREEN: usize = 6;

/// Where focus lands when it changes row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vertical {
    /// Each row goes back to the item it was left on.
    Remember,
    /// The item at the same place on screen, for grids and keyboards.
    Align,
}

#[derive(Clone, Copy, Debug, Default)]
struct Row {
    len: usize,
    col: usize,
}

#[derive(Clone, Debug)]
pub struct Focus {
    rows: Vec<Row>,
    row: usize,
    vertical: Vertical,
}

impl Focus {
    pub fn new(lens: &[usize], vertical: Vertical) -> Self {
        let mut focus = Self { rows: Vec::new(), row: 0, vertical };
        focus.resize(lens);
        focus
    }

    /// A list of `total` items, `cols` per row.
    pub fn grid(total: usize, cols: usize) -> Self {
        Self::new(&Self::grid_lens(total, cols), Vertical::Align)
    }

    pub fn resize_grid(&mut self, total: usize, cols: usize) {
        self.resize(&Self::grid_lens(total, cols));
    }

    fn grid_lens(total: usize, cols: usize) -> Vec<usize> {
        (0..total.div_ceil(cols)).map(|r| cols.min(total - r * cols)).collect()
    }

    /// New row lengths after a reload: focus stays put, or moves to the nearest item left.
    pub fn resize(&mut self, lens: &[usize]) {
        self.rows.resize(lens.len(), Row::default());
        for (row, &len) in self.rows.iter_mut().zip(lens) {
            row.len = len;
            row.col = row.col.min(len.saturating_sub(1));
        }
        self.row = self.row.min(lens.len().saturating_sub(1));
        if self.rows.get(self.row).is_some_and(|r| r.len == 0)
            && let Some(row) = self.next_row(true).or_else(|| self.next_row(false))
        {
            self.row = row;
        }
    }

    pub fn row(&self) -> usize {
        self.row
    }

    pub fn col(&self) -> usize {
        self.col_of(self.row)
    }

    pub fn col_of(&self, row: usize) -> usize {
        self.rows.get(row).map_or(0, |r| r.col)
    }

    pub fn is_empty(&self) -> bool {
        self.rows.iter().all(|r| r.len == 0)
    }

    pub fn set(&mut self, row: usize, col: usize) {
        if let Some(r) = self.rows.get_mut(row).filter(|r| r.len > 0) {
            r.col = col.min(r.len - 1);
            self.row = row;
        }
    }

    /// Returns false when the key leads nowhere, so the caller can leave the area.
    pub fn press(&mut self, key: Key) -> bool {
        let Some(&Row { len, col }) = self.rows.get(self.row) else { return false };
        match key {
            Key::Left if col > 0 => self.rows[self.row].col -= 1,
            Key::Right if col + 1 < len => self.rows[self.row].col += 1,
            Key::Up | Key::Down => {
                let Some(next) = self.next_row(key == Key::Down) else { return false };
                if self.vertical == Vertical::Align {
                    self.rows[next].col = self.aligned(len, col, self.rows[next].len);
                }
                self.row = next;
            }
            Key::Rewind | Key::Forward if len > 1 => {
                let to = if key == Key::Rewind { col.saturating_sub(SCREEN) } else { (col + SCREEN).min(len - 1) };
                self.rows[self.row].col = to;
                return to != col;
            }
            Key::Rewind | Key::Forward => return self.jump(key, SCREEN),
            _ => return false,
        }
        true
    }

    /// Rewind and Forward by `rows` rows of one item, as in a list; a row of several stops it.
    pub fn jump(&mut self, key: Key, rows: usize) -> bool {
        let from = self.row;
        for _ in 0..rows {
            let Some(next) = self.next_row(key == Key::Forward).filter(|&r| self.rows[r].len == 1) else { break };
            self.row = next;
        }
        self.row != from
    }

    fn next_row(&self, down: bool) -> Option<usize> {
        if down {
            (self.row + 1..self.rows.len()).find(|&r| self.rows[r].len > 0)
        } else {
            (0..self.row).rev().find(|&r| self.rows[r].len > 0)
        }
    }

    /// Rows are centred on each other, except the short last row of a grid, which starts at the left.
    fn aligned(&self, from: usize, col: usize, to: usize) -> usize {
        let grid = self.rows[..self.rows.len() - 1].iter().all(|r| r.len == self.rows[0].len) && self.rows.len() > 1;
        if grid { col.min(to - 1) } else { ((2 * col + 1) * to / (2 * from)).min(to - 1) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(f: &Focus) -> (usize, usize) {
        (f.row(), f.col())
    }

    #[test]
    fn rows_remember_their_item_and_empty_rows_are_skipped() {
        let mut f = Focus::new(&[8, 0, 20], Vertical::Remember);
        assert!(f.press(Key::Right) && f.press(Key::Right));
        assert!(f.press(Key::Down));
        assert_eq!(at(&f), (2, 0));
        assert!(f.press(Key::Right));
        assert!(!f.press(Key::Down));
        assert!(f.press(Key::Up));
        assert_eq!(at(&f), (0, 2));
        f.set(0, 0);
        assert!(!f.press(Key::Left));
    }

    #[test]
    fn rewind_and_forward_move_by_a_screen_and_stop_at_the_ends() {
        let mut list = Focus::new(&[3, 1, 1, 1, 1, 1, 1, 1, 1], Vertical::Remember);
        list.set(2, 0);
        assert!(list.press(Key::Forward));
        assert_eq!(at(&list), (8, 0));
        assert!(!list.press(Key::Forward));
        assert!(list.press(Key::Rewind) && list.press(Key::Rewind));
        assert_eq!(at(&list), (1, 0), "not onto the buttons above");
        let mut row = Focus::new(&[10], Vertical::Remember);
        assert!(row.press(Key::Forward) && row.press(Key::Forward) && !row.press(Key::Forward));
        assert_eq!(at(&row), (0, 9));
        assert!(row.press(Key::Rewind));
        assert_eq!(at(&row), (0, 3));
    }

    #[test]
    fn a_reload_never_loses_focus() {
        let mut f = Focus::new(&[3, 5], Vertical::Remember);
        f.set(1, 4);
        f.resize(&[3, 2]);
        assert_eq!(at(&f), (1, 1));
        f.resize(&[3, 0]);
        assert_eq!(at(&f), (0, 0));
        f.resize(&[]);
        assert!(f.is_empty() && !f.press(Key::Down));
        f.resize(&[0, 4]);
        assert_eq!(at(&f), (1, 0));
    }

    #[test]
    fn a_grid_keeps_the_column_and_ends_on_the_last_item() {
        let mut f = Focus::grid(16, 7);
        f.set(1, 5);
        assert!(f.press(Key::Down));
        assert_eq!(at(&f), (2, 1));
        assert!(!f.press(Key::Right));
        f.resize_grid(30, 7);
        assert!(f.press(Key::Right));
        assert_eq!(at(&f), (2, 2));
    }

    #[test]
    fn keyboard_rows_line_up_by_place_on_screen() {
        let mut f = Focus::new(&[4, 28, 1], Vertical::Align);
        f.set(1, 27);
        assert!(f.press(Key::Up));
        assert_eq!(at(&f), (0, 3));
        f.set(1, 0);
        assert!(f.press(Key::Down));
        assert_eq!(at(&f), (2, 0));
        assert!(f.press(Key::Up));
        assert_eq!(at(&f), (1, 14));
    }
}
