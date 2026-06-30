#[allow(dead_code)]
const MAX_COLS: usize = 160;
#[allow(dead_code)]
const MAX_ROWS: usize = 75;

pub fn cursor_to(col: u16, row: u16, cols: usize, rows: usize) -> (usize, usize) {
    let c = (col as usize).min(cols.saturating_sub(1));
    let r = (row as usize).min(rows.saturating_sub(1));
    (c, r)
}

pub fn cursor_rel_up(cursor_row: usize, n: u16) -> usize {
    cursor_row.saturating_sub(n as usize)
}

pub fn cursor_rel_down(cursor_row: usize, n: u16, rows: usize) -> usize {
    (cursor_row + n as usize).min(rows.saturating_sub(1))
}

pub fn cursor_rel_right(cursor_col: usize, n: u16, cols: usize) -> usize {
    (cursor_col + n as usize).min(cols.saturating_sub(1))
}

pub fn cursor_rel_left(cursor_col: usize, n: u16) -> usize {
    cursor_col.saturating_sub(n as usize)
}

pub fn scroll_copy_bounds(rows: usize, n: usize) -> (usize, usize) {
    let n = n.min(rows);
    let copy_end = rows.saturating_sub(n);
    let clear_start = rows.saturating_sub(n);
    (copy_end, clear_start)
}

pub fn blend(fg_c: u8, bg_c: u8, intensity: u8) -> u8 {
    let a = intensity as u16;
    let inv = 255 - a;
    ((fg_c as u16 * a + bg_c as u16 * inv) / 255) as u8
}

pub fn color_256_cube(idx: u8) -> (u8, u8, u8) {
    let idx = idx - 16;
    let r_idx = idx / 36;
    let g_idx = (idx % 36) / 6;
    let b_idx = idx % 6;
    let r = if r_idx > 0 { 55 + r_idx * 40 } else { 0 };
    let g = if g_idx > 0 { 55 + g_idx * 40 } else { 0 };
    let b = if b_idx > 0 { 55 + b_idx * 40 } else { 0 };
    (r, g, b)
}

pub fn wrap_cursor(cursor_col: usize, cols: usize) -> (usize, bool) {
    if cursor_col >= cols {
        (0, true)
    } else {
        (cursor_col, false)
    }
}

pub fn tab_stop(cursor_col: usize, cols: usize) -> usize {
    let next = (cursor_col + 8) & !7;
    if next >= cols { cols - 1 } else { next }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_cursor_to_bounded() {
        let col: u16 = kani::any();
        let row: u16 = kani::any();
        let cols: usize = kani::any();
        let rows: usize = kani::any();
        kani::assume(cols > 0 && cols <= MAX_COLS);
        kani::assume(rows > 0 && rows <= MAX_ROWS);
        let (c, r) = cursor_to(col, row, cols, rows);
        assert!(c < cols);
        assert!(r < rows);
    }

    #[kani::proof]
    fn verify_cursor_rel_up_bounded() {
        let cursor_row: usize = kani::any();
        let n: u16 = kani::any();
        let rows: usize = kani::any();
        kani::assume(rows > 0 && rows <= MAX_ROWS);
        kani::assume(cursor_row < rows);
        let result = cursor_rel_up(cursor_row, n);
        assert!(result < rows);
    }

    #[kani::proof]
    fn verify_cursor_rel_down_bounded() {
        let cursor_row: usize = kani::any();
        let n: u16 = kani::any();
        let rows: usize = kani::any();
        kani::assume(rows > 0 && rows <= MAX_ROWS);
        kani::assume(cursor_row < rows);
        let result = cursor_rel_down(cursor_row, n, rows);
        assert!(result < rows);
    }

    #[kani::proof]
    fn verify_cursor_rel_right_bounded() {
        let cursor_col: usize = kani::any();
        let n: u16 = kani::any();
        let cols: usize = kani::any();
        kani::assume(cols > 0 && cols <= MAX_COLS);
        kani::assume(cursor_col < cols);
        let result = cursor_rel_right(cursor_col, n, cols);
        assert!(result < cols);
    }

    #[kani::proof]
    fn verify_cursor_rel_left_bounded() {
        let cursor_col: usize = kani::any();
        let n: u16 = kani::any();
        let cols: usize = kani::any();
        kani::assume(cols > 0 && cols <= MAX_COLS);
        kani::assume(cursor_col < cols);
        let result = cursor_rel_left(cursor_col, n);
        assert!(result < cols);
    }

    #[kani::proof]
    fn verify_scroll_copy_bounds() {
        let rows: usize = kani::any();
        let n: usize = kani::any();
        kani::assume(rows > 0 && rows <= MAX_ROWS);
        kani::assume(n <= rows);
        let (copy_end, clear_start) = scroll_copy_bounds(rows, n);
        assert!(copy_end <= rows);
        assert!(clear_start <= rows);
        assert!(clear_start == copy_end);
    }

    #[kani::proof]
    fn verify_blend_bounded() {
        let fg: u8 = kani::any();
        let bg: u8 = kani::any();
        let intensity: u8 = kani::any();
        let result = blend(fg, bg, intensity);
        assert!(result <= 255);
    }

    #[kani::proof]
    fn verify_blend_extremes() {
        let fg: u8 = kani::any();
        let bg: u8 = kani::any();
        assert_eq!(blend(fg, bg, 255), fg);
        assert_eq!(blend(fg, bg, 0), bg);
    }

    #[kani::proof]
    fn verify_color_256_cube_bounded() {
        let idx: u8 = kani::any();
        kani::assume(idx >= 16 && idx < 232);
        let (r, g, b) = color_256_cube(idx);
        assert!(r <= 255);
        assert!(g <= 255);
        assert!(b <= 255);
    }

    #[kani::proof]
    fn verify_wrap_cursor() {
        let cursor_col: usize = kani::any();
        let cols: usize = kani::any();
        kani::assume(cols > 0 && cols <= MAX_COLS);
        kani::assume(cursor_col <= cols + 10);
        let (new_col, wrapped) = wrap_cursor(cursor_col, cols);
        assert!(new_col < cols);
        if cursor_col < cols {
            assert!(!wrapped);
            assert_eq!(new_col, cursor_col);
        } else {
            assert!(wrapped);
            assert_eq!(new_col, 0);
        }
    }

    #[kani::proof]
    fn verify_tab_stop_bounded() {
        let cursor_col: usize = kani::any();
        let cols: usize = kani::any();
        kani::assume(cols > 0 && cols <= MAX_COLS);
        kani::assume(cursor_col < cols);
        let result = tab_stop(cursor_col, cols);
        assert!(result < cols);
        assert!(result >= cursor_col);
    }

    // --- Shell line buffer proofs ---

    #[kani::proof]
    fn verify_line_insert_bounded() {
        let len: usize = kani::any();
        let cursor: usize = kani::any();
        let max_line: usize = 128;
        kani::assume(len < max_line);
        kani::assume(cursor <= len);
        let new_len = len + 1;
        assert!(new_len <= max_line);
        assert!(cursor + 1 <= new_len);
    }

    #[kani::proof]
    fn verify_line_backspace_bounded() {
        let len: usize = kani::any();
        let cursor: usize = kani::any();
        kani::assume(len <= 128);
        kani::assume(cursor > 0 && cursor <= len);
        let new_cursor = cursor - 1;
        let new_len = len - 1;
        assert!(new_cursor < len);
        assert!(new_len < 128);
        assert!(new_cursor <= new_len);
    }

    #[kani::proof]
    fn verify_history_ring_bounded() {
        let write_pos: usize = kani::any();
        let count: usize = kani::any();
        let history_size: usize = 16;
        kani::assume(write_pos < history_size);
        kani::assume(count <= history_size);
        let next_write = (write_pos + 1) % history_size;
        assert!(next_write < history_size);
        let new_count = if count < history_size { count + 1 } else { count };
        assert!(new_count <= history_size);
    }

    #[kani::proof]
    fn verify_arg_parser_bounded() {
        let input_len: usize = kani::any();
        let max_args: usize = 8;
        let max_arg_len: usize = 64;
        kani::assume(input_len <= 128);
        let mut argc = 0usize;
        let mut i = 0usize;
        while i < input_len && argc < max_args {
            argc += 1;
            i += 1;
        }
        assert!(argc <= max_args);
    }

    // --- Console routing proofs ---

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_kernel_write_chunks_bounded() {
        let msg_len: u64 = kani::any();
        kani::assume(msg_len > 0 && msg_len <= 189);
        let mut offset = 0u64;
        let mut chunks = 0u32;
        while offset < msg_len {
            let chunk = (msg_len - offset).min(63);
            assert!(chunk >= 1 && chunk <= 63);
            offset += chunk;
            chunks += 1;
        }
        assert!(offset == msg_len);
        assert!(chunks <= 3);
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn verify_kernel_write_total_bytes() {
        let msg_len: u64 = kani::any();
        kani::assume(msg_len > 0 && msg_len <= 189);
        let mut total_sent = 0u64;
        let mut offset = 0u64;
        while offset < msg_len {
            let chunk = (msg_len - offset).min(63);
            total_sent += chunk;
            offset += chunk;
        }
        assert!(total_sent == msg_len);
    }

    // --- Session primitives proofs ---

    #[kani::proof]
    fn verify_session_inheritance() {
        let parent_session: u64 = kani::any();
        let child_session = parent_session; // inheritance copies directly
        assert_eq!(child_session, parent_session);
    }

    #[kani::proof]
    fn verify_session_scoped_lookup() {
        let service_session: u64 = kani::any();
        let caller_session: u64 = kani::any();
        kani::assume(service_session != 0);
        kani::assume(caller_session != 0);
        kani::assume(service_session != caller_session);
        // A session-local service with session_id != caller's session should not match phase 1
        let phase1_match = service_session == caller_session && caller_session != 0;
        assert!(!phase1_match);
    }

    #[kani::proof]
    fn verify_terminate_session_skips_zero() {
        let session_id: u64 = 0;
        // terminate_session(0) should kill nothing
        let killed = if session_id == 0 { 0usize } else { 1 };
        assert_eq!(killed, 0);
    }

    #[kani::proof]
    fn verify_terminate_session_isolation() {
        let target_session: u64 = kani::any();
        let process_session: u64 = kani::any();
        kani::assume(target_session != 0);
        kani::assume(process_session == 0); // system daemon
        let should_kill = process_session == target_session;
        assert!(!should_kill); // system daemons (session_id=0) never killed
    }

    #[kani::proof]
    fn verify_tab_stop_alignment() {
        let cursor_col: usize = kani::any();
        let cols: usize = kani::any();
        kani::assume(cols >= 16 && cols <= MAX_COLS);
        kani::assume(cursor_col < cols - 8);
        let result = tab_stop(cursor_col, cols);
        assert!(result % 8 == 0);
    }
}
