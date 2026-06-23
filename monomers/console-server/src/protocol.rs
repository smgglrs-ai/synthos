pub const CMD_WRITE: u8 = 1;
pub const CMD_STYLE: u8 = 2;
pub const CMD_CURSOR_TO: u8 = 3;
pub const CMD_CURSOR_REL: u8 = 4;
pub const CMD_ERASE: u8 = 5;
pub const CMD_SCROLL: u8 = 6;
pub const CMD_READ_KEY: u8 = 7;
pub const CMD_GET_SIZE: u8 = 8;
pub const CMD_FILL: u8 = 9;
pub const CMD_WRITE_STYLED: u8 = 10;
pub const CMD_CURSOR_SAVE: u8 = 11;
pub const CMD_CURSOR_RESTORE: u8 = 12;
pub const CMD_CLEAR: u8 = 13;
pub const CMD_KERNEL_WRITE: u8 = 14;

pub const STYLE_BOLD: u8 = 1 << 0;
pub const STYLE_DIM: u8 = 1 << 1;
pub const STYLE_UNDERLINE: u8 = 1 << 2;

pub const DIR_UP: u8 = 0;
pub const DIR_DOWN: u8 = 1;
pub const DIR_RIGHT: u8 = 2;
pub const DIR_LEFT: u8 = 3;

pub const ERASE_SCREEN: u8 = 0;
pub const ERASE_LINE_TO_END: u8 = 1;
pub const ERASE_LINE_TO_START: u8 = 2;
pub const ERASE_LINE_ALL: u8 = 3;

pub const SCROLL_UP: u8 = 0;
pub const SCROLL_DOWN: u8 = 1;
