const MAX_LINE: usize = 128;
const HISTORY_SIZE: usize = 16;

pub struct LineBuffer {
    pub buf: [u8; MAX_LINE],
    pub len: usize,
    pub cursor: usize,
}

impl LineBuffer {
    pub const fn new() -> Self {
        Self {
            buf: [0; MAX_LINE],
            len: 0,
            cursor: 0,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.cursor = 0;
    }

    pub fn set(&mut self, data: &[u8]) {
        let n = data.len().min(MAX_LINE);
        self.buf[..n].copy_from_slice(&data[..n]);
        self.len = n;
        self.cursor = n;
    }

    pub fn insert(&mut self, ch: u8) -> bool {
        if self.len >= MAX_LINE {
            return false;
        }
        let mut i = self.len;
        while i > self.cursor {
            self.buf[i] = self.buf[i - 1];
            i -= 1;
        }
        self.buf[self.cursor] = ch;
        self.cursor += 1;
        self.len += 1;
        true
    }

    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        let mut i = self.cursor;
        while i < self.len - 1 {
            self.buf[i] = self.buf[i + 1];
            i += 1;
        }
        self.len -= 1;
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.cursor >= self.len {
            return false;
        }
        let mut i = self.cursor;
        while i < self.len - 1 {
            self.buf[i] = self.buf[i + 1];
            i += 1;
        }
        self.len -= 1;
        true
    }

    pub fn cursor_left(&mut self) -> bool {
        if self.cursor > 0 {
            self.cursor -= 1;
            true
        } else {
            false
        }
    }

    pub fn cursor_right(&mut self) -> bool {
        if self.cursor < self.len {
            self.cursor += 1;
            true
        } else {
            false
        }
    }
}

pub struct History {
    entries: [[u8; MAX_LINE]; HISTORY_SIZE],
    entry_lens: [usize; HISTORY_SIZE],
    count: usize,
    write_pos: usize,
    browse_pos: usize,
    browsing: bool,
}

impl History {
    pub const fn new() -> Self {
        Self {
            entries: [[0; MAX_LINE]; HISTORY_SIZE],
            entry_lens: [0; HISTORY_SIZE],
            count: 0,
            write_pos: 0,
            browse_pos: 0,
            browsing: false,
        }
    }

    pub fn push(&mut self, cmd: &[u8]) {
        let n = cmd.len().min(MAX_LINE);
        self.entries[self.write_pos][..n].copy_from_slice(&cmd[..n]);
        self.entry_lens[self.write_pos] = n;
        self.write_pos = (self.write_pos + 1) % HISTORY_SIZE;
        if self.count < HISTORY_SIZE {
            self.count += 1;
        }
        self.browsing = false;
    }

    pub fn prev(&mut self) -> Option<&[u8]> {
        if self.count == 0 {
            return None;
        }
        if !self.browsing {
            self.browse_pos = if self.write_pos == 0 {
                self.count - 1
            } else {
                self.write_pos - 1
            };
            self.browsing = true;
        } else {
            let next = if self.browse_pos == 0 {
                HISTORY_SIZE - 1
            } else {
                self.browse_pos - 1
            };
            let oldest = if self.count < HISTORY_SIZE {
                0
            } else {
                self.write_pos
            };
            if next == oldest && self.browse_pos != oldest {
                return None;
            }
            self.browse_pos = next;
        }
        let len = self.entry_lens[self.browse_pos];
        Some(&self.entries[self.browse_pos][..len])
    }

    pub fn next(&mut self) -> Option<&[u8]> {
        if !self.browsing {
            return None;
        }
        let newest = if self.write_pos == 0 {
            self.count - 1
        } else {
            self.write_pos - 1
        };
        if self.browse_pos == newest {
            self.browsing = false;
            return None;
        }
        self.browse_pos = (self.browse_pos + 1) % HISTORY_SIZE;
        let len = self.entry_lens[self.browse_pos];
        Some(&self.entries[self.browse_pos][..len])
    }
}
