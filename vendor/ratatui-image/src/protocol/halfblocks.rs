//! Half blocks: `▀` or `▄` with a foreground and a background color, two pixels per cell. Works in all
//! terminals; assumes the font is about twice as high as wide.

use ratatui::{
    buffer::Buffer,
    layout::{Rect, Size},
    style::Color,
};

use crate::pixels::Pixels;

#[derive(Default)]
pub(crate) struct Halfblocks {
    data: Vec<HalfBlock>,
    pub size: Size,
}

struct HalfBlock {
    fg: Color,
    bg: Color,
    char: char,
}

impl HalfBlock {
    fn new(upper: [u8; 3], lower: [u8; 3]) -> HalfBlock {
        let color = |[r, g, b]: [u8; 3]| Color::Rgb(r, g, b);
        let luminance = |[r, g, b]: [u8; 3]| 2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b);
        if upper == lower {
            HalfBlock { fg: color(upper), bg: color(lower), char: ' ' }
        } else if luminance(lower) > luminance(upper) {
            HalfBlock { fg: color(lower), bg: color(upper), char: '▄' }
        } else {
            HalfBlock { fg: color(upper), bg: color(lower), char: '▀' }
        }
    }
}

impl Halfblocks {
    pub fn encode(&mut self, image: &Pixels, size: Size) {
        let image = image.scaled(u32::from(size.width), u32::from(size.height) * 2);
        let pixels = image.as_raw().as_chunks::<4>().0;
        let width = usize::from(size.width);
        self.data = pixels
            .chunks_exact(width * 2)
            .flat_map(|rows| {
                let (upper, lower) = rows.split_at(width);
                upper.iter().zip(lower).map(|(u, l)| HalfBlock::new([u[0], u[1], u[2]], [l[0], l[1], l[2]]))
            })
            .collect();
        self.size = size;
    }

    pub fn render(&self, area: Rect, buf: &mut Buffer) {
        // More cells than a u16 counts fit a large terminal: rows and columns, never one index.
        for (y, row) in (0..area.height).zip(self.data.chunks_exact(usize::from(self.size.width).max(1))) {
            for (x, block) in (0..area.width).zip(row) {
                if let Some(cell) = buf.cell_mut((area.x + x, area.y + y)) {
                    cell.set_fg(block.fg).set_bg(block.bg).set_char(block.char);
                }
            }
        }
    }
}
