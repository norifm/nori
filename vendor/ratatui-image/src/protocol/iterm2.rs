//! ITerm2 protocol implementation.
//!
//! Delivers the picture as a PNG.

use std::fmt::Write;

use base64::{Engine, prelude::BASE64_STANDARD};
use ratatui::layout::Size;

use super::{clear_area, tmux_start_escape_end};
use crate::{Result, pixels::Pixels};

#[derive(Default)]
pub(crate) struct Iterm2 {
    pub data: String,
    pub size: Size,
    pub is_tmux: bool,
}

impl Iterm2 {
    pub fn encode(&mut self, image: &Pixels, size: Size) -> Result<()> {
        let png = png(image)?;
        let (start, escape, end) = tmux_start_escape_end(self.is_tmux);

        let mut seq = String::from(start);
        clear_area(&mut seq, escape, size);
        write!(
            seq,
            "{escape}]1337;File=inline=1;size={};width={}px;height={}px;doNotMoveCursor=1:",
            png.len(),
            image.width(),
            image.height(),
        )
        .unwrap();
        BASE64_STANDARD.encode_string(&png, &mut seq);
        write!(seq, "\x07{end}").unwrap();

        self.data = seq;
        self.size = size;
        Ok(())
    }
}

fn png(image: &Pixels) -> Result<Vec<u8>> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, image.width(), image.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_filter(png::Filter::Adaptive);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(image.as_raw())?;
    writer.finish()?;
    Ok(png)
}
