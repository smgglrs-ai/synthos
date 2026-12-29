use crate::color::Rgb;

pub const MAX_COLS: usize = 160;
pub const MAX_ROWS: usize = 75;
pub const SCROLLBACK_LINES: usize = 200;

#[derive(Clone, Copy)]
pub struct Cell {
    pub ch: u8,
    pub fg: Rgb,
    pub bg: Rgb,
    pub underline: bool,
}

impl Cell {
    pub const fn blank() -> Self {
        Self {
            ch: b' ',
            fg: Rgb::new(0xAA, 0xAA, 0xAA),
            bg: Rgb::new(0, 0, 0),
            underline: false,
        }
    }

    pub const fn styled(ch: u8, fg: Rgb, bg: Rgb, underline: bool) -> Self {
        Self {
            ch,
            fg,
            bg,
            underline,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Style {
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub dim: bool,
    pub underline: bool,
}

impl Style {
    pub const fn default() -> Self {
        Self {
            fg: Rgb::new(0xAA, 0xAA, 0xAA),
            bg: Rgb::new(0, 0, 0),
            bold: false,
            dim: false,
            underline: false,
        }
    }

    pub fn effective_fg(&self) -> Rgb {
        if self.dim {
            Rgb::new(self.fg.r / 2, self.fg.g / 2, self.fg.b / 2)
        } else if self.bold {
            Rgb::new(
                self.fg.r.saturating_add(50),
                self.fg.g.saturating_add(50),
                self.fg.b.saturating_add(50),
            )
        } else {
            self.fg
        }
    }
}

// Scrollback stored as raw bytes in BSS (zero-initialized).
// Each line is MAX_COLS * size_of::<Cell>() bytes.
const CELL_SIZE: usize = core::mem::size_of::<Cell>();
const SCROLLBACK_BYTES: usize = SCROLLBACK_LINES * MAX_COLS * CELL_SIZE;
static mut SCROLLBACK_BUF: [u8; SCROLLBACK_BYTES] = [0u8; SCROLLBACK_BYTES];

pub struct Grid {
    pub cells: [[Cell; MAX_COLS]; MAX_ROWS],
    pub cols: usize,
    pub rows: usize,
    pub cursor_col: usize,
    pub cursor_row: usize,
    pub style: Style,
    pub dirty: [bool; MAX_ROWS],
    saved_col: usize,
    saved_row: usize,
    scrollback_head: usize,
    scrollback_count: usize,
    pub scrollback_offset: usize,
}

impl Grid {
    pub const fn new() -> Self {
        Self {
            cells: [[Cell::blank(); MAX_COLS]; MAX_ROWS],
            cols: 80,
            rows: 25,
            cursor_col: 0,
            cursor_row: 0,
            style: Style::default(),
            dirty: [true; MAX_ROWS],
            saved_col: 0,
            saved_row: 0,
            scrollback_head: 0,
            scrollback_count: 0,
            scrollback_offset: 0,
        }
    }

    pub fn set_size(&mut self, cols: usize, rows: usize) {
        self.cols = if cols > MAX_COLS { MAX_COLS } else { cols };
        self.rows = if rows > MAX_ROWS { MAX_ROWS } else { rows };
        self.mark_all_dirty();
    }

    pub fn write_text(&mut self, text: &[u8]) {
        if self.scrollback_offset > 0 {
            self.scrollback_offset = 0;
            self.mark_all_dirty();
        }
        let fg = self.style.effective_fg();
        let bg = self.style.bg;
        let ul = self.style.underline;
        for &ch in text {
            match ch {
                0x0A => {
                    self.cursor_col = 0;
                    self.advance_row();
                }
                0x0D => {
                    self.cursor_col = 0;
                }
                0x08 => {
                    if self.cursor_col > 0 {
                        self.cursor_col -= 1;
                    }
                }
                0x09 => {
                    let next = (self.cursor_col + 8) & !7;
                    self.cursor_col = if next >= self.cols {
                        self.cols - 1
                    } else {
                        next
                    };
                }
                0x20..=0x7E => {
                    if self.cursor_col >= self.cols {
                        self.cursor_col = 0;
                        self.advance_row();
                    }
                    self.cells[self.cursor_row][self.cursor_col] = Cell::styled(ch, fg, bg, ul);
                    self.dirty[self.cursor_row] = true;
                    self.cursor_col += 1;
                }
                _ => {}
            }
        }
    }

    pub fn write_styled_at(
        &mut self,
        col: u16,
        row: u16,
        fg: Rgb,
        bg: Rgb,
        flags: u8,
        text: &[u8],
    ) {
        let r = (row as usize).min(self.rows.saturating_sub(1));
        let mut c = (col as usize).min(self.cols.saturating_sub(1));
        let ul = flags & crate::protocol::STYLE_UNDERLINE != 0;
        let eff_fg = if flags & crate::protocol::STYLE_DIM != 0 {
            Rgb::new(fg.r / 2, fg.g / 2, fg.b / 2)
        } else if flags & crate::protocol::STYLE_BOLD != 0 {
            Rgb::new(
                fg.r.saturating_add(50),
                fg.g.saturating_add(50),
                fg.b.saturating_add(50),
            )
        } else {
            fg
        };
        for &ch in text {
            if c >= self.cols {
                break;
            }
            if ch >= 0x20 && ch <= 0x7E {
                self.cells[r][c] = Cell::styled(ch, eff_fg, bg, ul);
                c += 1;
            }
        }
        self.dirty[r] = true;
    }

    pub fn set_style(&mut self, fg: Rgb, bg: Rgb, flags: u8) {
        self.style.fg = fg;
        self.style.bg = bg;
        self.style.bold = flags & crate::protocol::STYLE_BOLD != 0;
        self.style.dim = flags & crate::protocol::STYLE_DIM != 0;
        self.style.underline = flags & crate::protocol::STYLE_UNDERLINE != 0;
    }

    pub fn cursor_to(&mut self, col: u16, row: u16) {
        self.cursor_col = (col as usize).min(self.cols.saturating_sub(1));
        self.cursor_row = (row as usize).min(self.rows.saturating_sub(1));
    }

    pub fn cursor_rel(&mut self, direction: u8, count: u16) {
        let n = count as usize;
        match direction {
            crate::protocol::DIR_UP => {
                self.cursor_row = self.cursor_row.saturating_sub(n);
            }
            crate::protocol::DIR_DOWN => {
                self.cursor_row = (self.cursor_row + n).min(self.rows.saturating_sub(1));
            }
            crate::protocol::DIR_RIGHT => {
                self.cursor_col = (self.cursor_col + n).min(self.cols.saturating_sub(1));
            }
            crate::protocol::DIR_LEFT => {
                self.cursor_col = self.cursor_col.saturating_sub(n);
            }
            _ => {}
        }
    }

    pub fn save_cursor(&mut self) {
        self.saved_col = self.cursor_col;
        self.saved_row = self.cursor_row;
    }

    pub fn restore_cursor(&mut self) {
        self.cursor_col = self.saved_col.min(self.cols.saturating_sub(1));
        self.cursor_row = self.saved_row.min(self.rows.saturating_sub(1));
    }

    pub fn erase(&mut self, mode: u8) {
        match mode {
            crate::protocol::ERASE_SCREEN => {
                for row in 0..self.rows {
                    self.clear_row(row);
                }
                self.cursor_col = 0;
                self.cursor_row = 0;
            }
            crate::protocol::ERASE_LINE_TO_END => {
                for col in self.cursor_col..self.cols {
                    self.cells[self.cursor_row][col] = Cell::blank();
                }
                self.dirty[self.cursor_row] = true;
            }
            crate::protocol::ERASE_LINE_TO_START => {
                let end = self.cursor_col.min(self.cols - 1);
                for col in 0..=end {
                    self.cells[self.cursor_row][col] = Cell::blank();
                }
                self.dirty[self.cursor_row] = true;
            }
            crate::protocol::ERASE_LINE_ALL => {
                self.clear_row(self.cursor_row);
            }
            _ => {}
        }
    }

    pub fn scroll(&mut self, direction: u8, count: u16) {
        match direction {
            crate::protocol::SCROLL_UP => self.scroll_up(count),
            crate::protocol::SCROLL_DOWN => self.scroll_down(count),
            _ => {}
        }
    }

    pub fn fill(&mut self, col: u16, row: u16, w: u16, h: u16, ch: u8, fg: Rgb, bg: Rgb) {
        let r0 = (row as usize).min(self.rows);
        let c0 = (col as usize).min(self.cols);
        let r1 = (r0 + h as usize).min(self.rows);
        let c1 = (c0 + w as usize).min(self.cols);
        for r in r0..r1 {
            for c in c0..c1 {
                self.cells[r][c] = Cell::styled(ch, fg, bg, false);
            }
            self.dirty[r] = true;
        }
    }

    pub fn scrollback_page_up(&mut self) {
        if self.scrollback_count == 0 {
            return;
        }
        let page = self.rows.saturating_sub(1);
        let new_offset = self.scrollback_offset + page;
        self.scrollback_offset = new_offset.min(self.scrollback_count);
        self.mark_all_dirty();
    }

    pub fn scrollback_page_down(&mut self) {
        if self.scrollback_offset == 0 {
            return;
        }
        let page = self.rows.saturating_sub(1);
        if page >= self.scrollback_offset {
            self.scrollback_offset = 0;
        } else {
            self.scrollback_offset -= page;
        }
        self.mark_all_dirty();
    }

    pub fn in_scrollback(&self) -> bool {
        self.scrollback_offset > 0
    }

    pub fn get_display_row(&self, screen_row: usize) -> [Cell; MAX_COLS] {
        if self.scrollback_offset == 0 || screen_row >= self.rows {
            return self.cells[screen_row];
        }

        let total_history = self.scrollback_count + self.rows;
        let view_start = total_history.saturating_sub(self.scrollback_offset + self.rows);
        let line_idx = view_start + screen_row;

        if line_idx < self.scrollback_count {
            let ring_idx = if self.scrollback_count < SCROLLBACK_LINES {
                line_idx
            } else {
                (self.scrollback_head + line_idx) % SCROLLBACK_LINES
            };
            self.read_scrollback_line(ring_idx)
        } else {
            let grid_row = line_idx - self.scrollback_count;
            if grid_row < self.rows {
                self.cells[grid_row]
            } else {
                self.cells[self.rows - 1]
            }
        }
    }

    fn read_scrollback_line(&self, line_idx: usize) -> [Cell; MAX_COLS] {
        let mut row = [Cell::blank(); MAX_COLS];
        let byte_offset = line_idx * MAX_COLS * CELL_SIZE;
        unsafe {
            let src = SCROLLBACK_BUF.as_ptr().add(byte_offset) as *const Cell;
            for col in 0..MAX_COLS {
                row[col] = *src.add(col);
            }
        }
        row
    }

    fn push_scrollback(&mut self, row: usize) {
        let dest_line = if self.scrollback_count < SCROLLBACK_LINES {
            let idx = self.scrollback_count;
            self.scrollback_count += 1;
            idx
        } else {
            let idx = self.scrollback_head;
            self.scrollback_head = (self.scrollback_head + 1) % SCROLLBACK_LINES;
            idx
        };
        let byte_offset = dest_line * MAX_COLS * CELL_SIZE;
        unsafe {
            let dst = SCROLLBACK_BUF.as_mut_ptr().add(byte_offset) as *mut Cell;
            for col in 0..MAX_COLS {
                *dst.add(col) = self.cells[row][col];
            }
        }
    }

    fn advance_row(&mut self) {
        if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        } else {
            self.scroll_up(1);
        }
    }

    fn scroll_up(&mut self, n: u16) {
        let n = (n as usize).min(self.rows);
        for i in 0..n {
            self.push_scrollback(i);
        }
        for dst in 0..self.rows.saturating_sub(n) {
            let src = dst + n;
            for col in 0..self.cols {
                self.cells[dst][col] = self.cells[src][col];
            }
        }
        for row in self.rows.saturating_sub(n)..self.rows {
            self.clear_row(row);
        }
        self.mark_all_dirty();
    }

    fn scroll_down(&mut self, n: u16) {
        let n = (n as usize).min(self.rows);
        for dst in (n..self.rows).rev() {
            let src = dst - n;
            for col in 0..self.cols {
                self.cells[dst][col] = self.cells[src][col];
            }
        }
        for row in 0..n {
            self.clear_row(row);
        }
        self.mark_all_dirty();
    }

    fn clear_row(&mut self, row: usize) {
        for col in 0..self.cols {
            self.cells[row][col] = Cell::blank();
        }
        self.dirty[row] = true;
    }

    pub fn mark_all_dirty(&mut self) {
        for i in 0..self.rows {
            self.dirty[i] = true;
        }
    }
}
