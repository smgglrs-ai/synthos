use crate::color::Rgb;
use crate::grid::{Cell, Grid};
use crate::render_target::RenderTarget;
use noto_sans_mono_bitmap::{get_raster, get_raster_width, FontWeight, RasterHeight};

const RASTER_HEIGHT: RasterHeight = RasterHeight::Size16;
const FONT_WEIGHT: FontWeight = FontWeight::Regular;

pub struct FontRenderer {
    glyph_width: usize,
    glyph_height: usize,
}

impl FontRenderer {
    pub fn new() -> Self {
        let glyph_width = get_raster_width(FONT_WEIGHT, RASTER_HEIGHT);
        let glyph_height = RASTER_HEIGHT.val();
        Self {
            glyph_width,
            glyph_height,
        }
    }

    pub fn glyph_width(&self) -> usize {
        self.glyph_width
    }

    pub fn glyph_height(&self) -> usize {
        self.glyph_height
    }

    pub fn render_cell(&self, target: &RenderTarget, col: usize, row: usize, cell: &Cell) {
        let px = col * self.glyph_width;
        let py = row * self.glyph_height;
        match get_raster(cell.ch as char, FONT_WEIGHT, RASTER_HEIGHT) {
            Some(rc) => {
                let raster = rc.raster();
                for (gy, glyph_row) in raster.iter().enumerate() {
                    for (gx, &intensity) in glyph_row.iter().enumerate() {
                        let (r, g, b) = blend(cell.fg, cell.bg, intensity);
                        target.put_pixel((px + gx) as u32, (py + gy) as u32, r, g, b);
                    }
                }
            }
            None => {
                self.render_blank(target, px, py, cell.bg);
            }
        }
        if cell.underline {
            let uy = py + self.glyph_height - 1;
            for gx in 0..self.glyph_width {
                target.put_pixel((px + gx) as u32, uy as u32, cell.fg.r, cell.fg.g, cell.fg.b);
            }
        }
    }

    pub fn render_cursor(&self, target: &RenderTarget, col: usize, row: usize, cell: &Cell) {
        let px = col * self.glyph_width;
        let py = row * self.glyph_height;
        let cursor_y = py + self.glyph_height - 2;
        for gx in 0..self.glyph_width {
            target.put_pixel(
                (px + gx) as u32,
                cursor_y as u32,
                cell.fg.r,
                cell.fg.g,
                cell.fg.b,
            );
            target.put_pixel(
                (px + gx) as u32,
                (cursor_y + 1) as u32,
                cell.fg.r,
                cell.fg.g,
                cell.fg.b,
            );
        }
    }

    fn render_blank(&self, target: &RenderTarget, px: usize, py: usize, bg: Rgb) {
        for gy in 0..self.glyph_height {
            for gx in 0..self.glyph_width {
                target.put_pixel((px + gx) as u32, (py + gy) as u32, bg.r, bg.g, bg.b);
            }
        }
    }

    pub fn render_dirty_rows(&self, target: &RenderTarget, grid: &mut Grid) {
        let in_scrollback = grid.in_scrollback();
        for row in 0..grid.rows {
            if !grid.dirty[row] {
                continue;
            }
            if in_scrollback {
                let display_row = grid.get_display_row(row);
                for col in 0..grid.cols {
                    self.render_cell(target, col, row, &display_row[col]);
                }
            } else {
                for col in 0..grid.cols {
                    self.render_cell(target, col, row, &grid.cells[row][col]);
                }
            }
            grid.dirty[row] = false;
        }
        if !in_scrollback {
            let cr = grid.cursor_row;
            let cc = grid.cursor_col.min(grid.cols.saturating_sub(1));
            self.render_cursor(target, cc, cr, &grid.cells[cr][cc]);
        }
        target.flush();
    }
}

fn blend(fg: Rgb, bg: Rgb, intensity: u8) -> (u8, u8, u8) {
    let a = intensity as u16;
    let inv = 255 - a;
    let r = ((fg.r as u16 * a + bg.r as u16 * inv) / 255) as u8;
    let g = ((fg.g as u16 * a + bg.g as u16 * inv) / 255) as u8;
    let b = ((fg.b as u16 * a + bg.b as u16 * inv) / 255) as u8;
    (r, g, b)
}
