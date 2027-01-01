//! Protocol backends for the widget.

use std::{fmt::Write, num::NonZeroU16};

use ratatui::{
    buffer::{Buffer, CellDiffOption},
    layout::{Rect, Size},
};

use self::{halfblocks::Halfblocks, iterm2::Iterm2, kitty::StatefulKitty, sixel::Sixel};
use crate::{FontSize, Result, pixels::Pixels};

pub mod halfblocks;
pub mod iterm2;
pub mod kitty;
pub mod sixel;

const UNIT_WIDTH: CellDiffOption = CellDiffOption::ForcedWidth(NonZeroU16::new(1).unwrap());

/// A picture, and its encoding for the size it was last drawn at.
pub struct StatefulProtocol {
    image: Pixels,
    font_size: FontSize,
    /// An encoding has succeeded.
    encoded: bool,
    protocol_type: StatefulProtocolType,
    last_encoding_result: Option<Result<()>>,
}

pub(crate) enum StatefulProtocolType {
    Halfblocks(Halfblocks),
    Sixel(Sixel),
    Kitty(StatefulKitty),
    ITerm2(Iterm2),
}

impl StatefulProtocol {
    pub(crate) fn new(image: Pixels, font_size: FontSize, protocol_type: StatefulProtocolType) -> Self {
        Self { image, font_size, encoded: false, protocol_type, last_encoding_result: None }
    }

    /// The latest encoding's result, `None` if there was no encoding since the last call.
    pub fn last_encoding_result(&mut self) -> Option<Result<()>> {
        self.last_encoding_result.take()
    }

    /// The cells to encode the picture for before it is drawn in `area`, `None` while its encoding fits.
    pub fn needs_resize(&self, area: Size) -> Option<Size> {
        let (width, height) = self.image.fit(
            u32::from(area.width) * u32::from(self.font_size.width),
            u32::from(area.height) * u32::from(self.font_size.height),
        );
        let cells = |pixels: u32, font: u16| (pixels as f32 / f32::from(font)).ceil() as u16;
        let size = Size::new(cells(width, self.font_size.width), cells(height, self.font_size.height));
        (!self.encoded || size != self.encoded_size()).then_some(size)
    }

    fn encoded_size(&self) -> Size {
        match &self.protocol_type {
            StatefulProtocolType::Halfblocks(p) => p.size,
            StatefulProtocolType::Sixel(p) => p.size,
            StatefulProtocolType::Kitty(p) => p.size,
            StatefulProtocolType::ITerm2(p) => p.size,
        }
    }

    pub(crate) fn resize_encode(&mut self, size: Size) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        let image = self.image.contained(
            u32::from(size.width) * u32::from(self.font_size.width),
            u32::from(size.height) * u32::from(self.font_size.height),
        );
        let result = match &mut self.protocol_type {
            StatefulProtocolType::Halfblocks(p) => {
                p.encode(&image, size);
                Ok(())
            }
            StatefulProtocolType::Sixel(p) => p.encode(&image, size),
            StatefulProtocolType::Kitty(p) => {
                p.encode(&image, size);
                Ok(())
            }
            StatefulProtocolType::ITerm2(p) => p.encode(&image, size),
        };
        self.encoded |= result.is_ok();
        self.last_encoding_result = Some(result);
    }

    pub(crate) fn render(&mut self, area: Rect, buf: &mut Buffer) {
        match &mut self.protocol_type {
            StatefulProtocolType::Halfblocks(p) => p.render(area, buf),
            StatefulProtocolType::Sixel(p) => render_in_first_cell(&p.data, p.size, area, buf),
            StatefulProtocolType::Kitty(p) => p.render(area, buf),
            StatefulProtocolType::ITerm2(p) => render_in_first_cell(&p.data, p.size, area, buf),
        }
    }
}

/// Puts `data` in the first cell and has ratatui skip the others the picture covers. Draws nothing in an
/// area smaller than the picture: regular text would then be written over it.
fn render_in_first_cell(data: &str, size: Size, area: Rect, buf: &mut Buffer) {
    if size.width > area.width || size.height > area.height {
        return;
    }
    for (i, position) in Rect::new(area.x, area.y, size.width, size.height).positions().enumerate() {
        if let Some(cell) = buf.cell_mut(position) {
            if i == 0 {
                cell.set_symbol(data).set_diff_option(UNIT_WIDTH);
            } else {
                cell.set_diff_option(CellDiffOption::Skip);
            }
        }
    }
}

/// What starts a sequence, each escape in it, and what ends it: under tmux a passthrough to the terminal.
pub(crate) fn tmux_start_escape_end(is_tmux: bool) -> (&'static str, &'static str, &'static str) {
    match is_tmux {
        false => ("", "\x1b", ""),
        true => ("\x1bPtmux;", "\x1b\x1b", "\x1b\\"),
    }
}

// Transparency needs explicit erasing of stale characters, or they stay behind the rendered
// image due to skipping of the following characters _in the terminal buffer_.
// DECERA does not work in WezTerm, however ECH and and cursor CUD and CUU do.
// For each line, erase `width` characters, then move back and place image.
fn clear_area(data: &mut String, escape: &str, size: Size) {
    let Size { width, height } = size;
    if height == 1 {
        // If the image is a single row then we don't need to move the cursor around at all.
        write!(data, "{escape}[{width}X").unwrap();
    } else {
        for _ in 0..height {
            write!(data, "{escape}[{width}X{escape}[1B").unwrap();
        }
        write!(data, "{escape}[{height}A").unwrap();
    }
}
