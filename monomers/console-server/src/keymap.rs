pub struct KeyEvent {
    pub keycode: u16,
    pub pressed: bool,
    pub ascii: u8,
}

static KEYMAP_LOWER: [u8; 128] = {
    let mut map = [0u8; 128];
    map[2] = b'1';
    map[3] = b'2';
    map[4] = b'3';
    map[5] = b'4';
    map[6] = b'5';
    map[7] = b'6';
    map[8] = b'7';
    map[9] = b'8';
    map[10] = b'9';
    map[11] = b'0';
    map[12] = b'-';
    map[13] = b'=';
    map[14] = 0x08; // backspace
    map[15] = 0x09; // tab
    map[16] = b'q';
    map[17] = b'w';
    map[18] = b'e';
    map[19] = b'r';
    map[20] = b't';
    map[21] = b'y';
    map[22] = b'u';
    map[23] = b'i';
    map[24] = b'o';
    map[25] = b'p';
    map[26] = b'[';
    map[27] = b']';
    map[28] = 0x0D; // enter
    map[30] = b'a';
    map[31] = b's';
    map[32] = b'd';
    map[33] = b'f';
    map[34] = b'g';
    map[35] = b'h';
    map[36] = b'j';
    map[37] = b'k';
    map[38] = b'l';
    map[39] = b';';
    map[40] = b'\'';
    map[41] = b'`';
    map[43] = b'\\';
    map[44] = b'z';
    map[45] = b'x';
    map[46] = b'c';
    map[47] = b'v';
    map[48] = b'b';
    map[49] = b'n';
    map[50] = b'm';
    map[51] = b',';
    map[52] = b'.';
    map[53] = b'/';
    map[57] = b' ';
    map
};

static KEYMAP_UPPER: [u8; 128] = {
    let mut map = [0u8; 128];
    map[2] = b'!';
    map[3] = b'@';
    map[4] = b'#';
    map[5] = b'$';
    map[6] = b'%';
    map[7] = b'^';
    map[8] = b'&';
    map[9] = b'*';
    map[10] = b'(';
    map[11] = b')';
    map[12] = b'_';
    map[13] = b'+';
    map[14] = 0x08;
    map[15] = 0x09;
    map[16] = b'Q';
    map[17] = b'W';
    map[18] = b'E';
    map[19] = b'R';
    map[20] = b'T';
    map[21] = b'Y';
    map[22] = b'U';
    map[23] = b'I';
    map[24] = b'O';
    map[25] = b'P';
    map[26] = b'{';
    map[27] = b'}';
    map[28] = 0x0D;
    map[30] = b'A';
    map[31] = b'S';
    map[32] = b'D';
    map[33] = b'F';
    map[34] = b'G';
    map[35] = b'H';
    map[36] = b'J';
    map[37] = b'K';
    map[38] = b'L';
    map[39] = b':';
    map[40] = b'"';
    map[41] = b'~';
    map[43] = b'|';
    map[44] = b'Z';
    map[45] = b'X';
    map[46] = b'C';
    map[47] = b'V';
    map[48] = b'B';
    map[49] = b'N';
    map[50] = b'M';
    map[51] = b'<';
    map[52] = b'>';
    map[53] = b'?';
    map[57] = b' ';
    map
};

// Special keycodes (not printable ASCII)
pub const KEY_ESC: u16 = 1;
pub const KEY_BACKSPACE: u16 = 14;
pub const KEY_TAB: u16 = 15;
pub const KEY_ENTER: u16 = 28;
pub const KEY_LEFT_CTRL: u16 = 29;
pub const KEY_LEFT_SHIFT: u16 = 42;
pub const KEY_RIGHT_SHIFT: u16 = 54;
pub const KEY_LEFT_ALT: u16 = 56;
pub const KEY_CAPSLOCK: u16 = 58;
pub const KEY_F1: u16 = 59;
pub const KEY_F12: u16 = 88;
pub const KEY_HOME: u16 = 102;
pub const KEY_UP: u16 = 103;
pub const KEY_PAGEUP: u16 = 104;
pub const KEY_LEFT: u16 = 105;
pub const KEY_RIGHT: u16 = 106;
pub const KEY_END: u16 = 107;
pub const KEY_DOWN: u16 = 108;
pub const KEY_PAGEDOWN: u16 = 109;
pub const KEY_INSERT: u16 = 110;
pub const KEY_DELETE: u16 = 111;

pub fn keycode_to_ascii(keycode: u16, shift: bool) -> u8 {
    if keycode >= 128 {
        return 0;
    }
    if shift {
        KEYMAP_UPPER[keycode as usize]
    } else {
        KEYMAP_LOWER[keycode as usize]
    }
}

pub fn is_modifier(keycode: u16) -> bool {
    matches!(
        keycode,
        KEY_LEFT_SHIFT | KEY_RIGHT_SHIFT | KEY_LEFT_CTRL | KEY_LEFT_ALT | KEY_CAPSLOCK
    )
}
