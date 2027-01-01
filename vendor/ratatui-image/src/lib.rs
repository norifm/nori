//! Pictures in the terminal: kitty graphics, sixel, iTerm2 or half blocks. nori's copy of ratatui-image
//! (NORI.md).

use ratatui::{buffer::Buffer, layout::Rect, widgets::StatefulWidget};

pub mod errors;
pub mod picker;
pub mod pixels;
pub mod protocol;

use protocol::StatefulProtocol;

type Result<T> = std::result::Result<T, errors::Errors>;

/// The terminal's font size in pixels.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FontSize {
    pub width: u16,
    pub height: u16,
}

impl FontSize {
    pub const fn new(width: u16, height: u16) -> Self {
        Self { width, height }
    }
}

/// Widget that scales a [`StatefulProtocol`]'s picture to its area, keeping the proportions.
///
/// The picture is scaled and encoded in the first render at each size, on the calling thread.
pub struct StatefulImage;

impl StatefulWidget for StatefulImage {
    type State = StatefulProtocol;
    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        if let Some(size) = state.needs_resize(area.as_size()) {
            state.resize_encode(size);
        }
        state.render(area, buf);
    }
}
