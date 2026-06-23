#[derive(Clone, Copy, PartialEq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

pub const ANSI_PALETTE: [Rgb; 16] = [
    Rgb::new(0x00, 0x00, 0x00), // 0  black
    Rgb::new(0xAA, 0x00, 0x00), // 1  red
    Rgb::new(0x00, 0xAA, 0x00), // 2  green
    Rgb::new(0xAA, 0x55, 0x00), // 3  yellow/brown
    Rgb::new(0x00, 0x00, 0xAA), // 4  blue
    Rgb::new(0xAA, 0x00, 0xAA), // 5  magenta
    Rgb::new(0x00, 0xAA, 0xAA), // 6  cyan
    Rgb::new(0xAA, 0xAA, 0xAA), // 7  white
    Rgb::new(0x55, 0x55, 0x55), // 8  bright black
    Rgb::new(0xFF, 0x55, 0x55), // 9  bright red
    Rgb::new(0x55, 0xFF, 0x55), // 10 bright green
    Rgb::new(0xFF, 0xFF, 0x55), // 11 bright yellow
    Rgb::new(0x55, 0x55, 0xFF), // 12 bright blue
    Rgb::new(0xFF, 0x55, 0xFF), // 13 bright magenta
    Rgb::new(0x55, 0xFF, 0xFF), // 14 bright cyan
    Rgb::new(0xFF, 0xFF, 0xFF), // 15 bright white
];

pub fn color_256(idx: u8) -> Rgb {
    if idx < 16 {
        return ANSI_PALETTE[idx as usize];
    }
    if idx < 232 {
        let idx = idx - 16;
        let r_idx = idx / 36;
        let g_idx = (idx % 36) / 6;
        let b_idx = idx % 6;
        let r = if r_idx > 0 { 55 + r_idx * 40 } else { 0 };
        let g = if g_idx > 0 { 55 + g_idx * 40 } else { 0 };
        let b = if b_idx > 0 { 55 + b_idx * 40 } else { 0 };
        return Rgb::new(r, g, b);
    }
    let gray = 8 + (idx - 232) * 10;
    Rgb::new(gray, gray, gray)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Color {
    Indexed(u8),
    Rgb(Rgb),
}

impl Color {
    pub fn to_rgb(self) -> Rgb {
        match self {
            Color::Indexed(i) => {
                if i < 16 {
                    ANSI_PALETTE[i as usize]
                } else {
                    color_256(i)
                }
            }
            Color::Rgb(rgb) => rgb,
        }
    }
}

pub const DEFAULT_FG: Color = Color::Indexed(7);
pub const DEFAULT_BG: Color = Color::Indexed(0);
