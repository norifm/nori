//! Sixel protocol implementation, through [`icy_sixel`].

use icy_sixel::{EncodeOptions, sixel_encode};
use ratatui::layout::Size;

use super::{clear_area, tmux_start_escape_end};
use crate::{Result, pixels::Pixels};

#[derive(Default)]
pub(crate) struct Sixel {
    pub data: String,
    pub size: Size,
    pub is_tmux: bool,
}

impl Sixel {
    pub fn encode(&mut self, image: &Pixels, size: Size) -> Result<()> {
        let (start, escape, end) = tmux_start_escape_end(self.is_tmux);
        let sixel = sixel_encode(image.as_raw(), image.width() as usize, image.height() as usize, &EncodeOptions::default())?;

        // The clear sequence must be inside the tmux passthrough since it uses doubled escapes.
        let mut data = String::from(start);
        clear_area(&mut data, escape, size);
        if self.is_tmux {
            // The only escapes are the first byte and the closing `ESC \`.
            data.push_str(&sixel.replace('\x1b', escape));
        } else {
            data.push_str(&sixel);
        }
        data.push_str(end);

        self.data = data;
        self.size = size;
        Ok(())
    }
}
