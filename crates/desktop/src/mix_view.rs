//! Draw the static score once. Scrolling and the live cursor only move Slint layers.
use crate::i18n_gen::tr;
use crate::{AppWindow, MixPoint, MixTrack};
use nori_core::mix_view::{MixLane, MixMove, MixView};
use skia_safe::{paint::Style, AlphaType, Color, ColorType, ImageInfo, Paint, PathBuilder};
use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

pub struct Picture {
    pub view: MixView,
    pixels: SharedPixelBuffer<Rgba8Pixel>,
}

impl Picture {
    pub fn draw(view: MixView) -> Option<Self> {
        let w = (view.duration_ms / 8).clamp(1280, 4096);
        let h = 480;
        let info = ImageInfo::new((w, h), ColorType::RGBA8888, AlphaType::Premul, None);
        let mut pixels = SharedPixelBuffer::new(w as u32, h as u32);
        {
            let mut surface = skia_safe::surfaces::wrap_pixels(&info, pixels.make_mut_bytes(), None, None)?;
            let canvas = surface.canvas();
            canvas.clear(Color::from_argb(255, 24, 24, 27));
            let (w, h) = (w as f32, h as f32);
            let mut ink = Paint::default();
            ink.set_anti_alias(true).set_color(Color::from_argb(30, 255, 255, 255)).set_stroke_width(1.5);
            for &at in &view.beats_ms {
                let x = w * at as f32 / view.duration_ms as f32;
                canvas.draw_line((x, 0.), (x, h), &ink);
            }
            let mut lane = |data: &MixLane, mid: f32, base, light| {
                let mut plot = |values: &[u8], color, amplitude: f32, shift: f32, fill, gaps| {
                    if values.len() < 2 { return; }
                    let mut path = PathBuilder::new();
                    let step = w / (values.len() - 1) as f32;
                    let axis = h * (mid + shift);
                    let height = |v| v as f32 * h * amplitude / 255.;
                    let mut open = false;
                    for (i, &v) in values.iter().enumerate() {
                        if gaps && v == 0 { open = false; continue; }
                        let point = (i as f32 * step, axis - height(v));
                        if open { path.line_to(point); } else { path.move_to(point); }
                        open = true;
                    }
                    if fill {
                        for (i, &v) in values.iter().enumerate().rev() {
                            path.line_to((i as f32 * step, axis + height(v)));
                        }
                        path.close();
                    }
                    let path = path.detach();
                    if !fill {
                        ink.set_style(Style::Stroke).set_stroke_width(6.).set_color(Color::from_argb(115, 0, 0, 0));
                        canvas.draw_path(&path, &ink);
                    }
                    ink.set_style(if fill { Style::Fill } else { Style::Stroke }).set_color(Color::new(color)).set_stroke_width(3.5);
                    canvas.draw_path(&path, &ink);
                };
                plot(&data.wave, base, 0.195, 0., true, false);
                plot(&data.upper, light, 0.135, 0., true, false);
                plot(&data.volume, 0xfff2f4ff, 0.35, 0.155, false, false);
                plot(&data.bass, 0xffffca59, 0.38, 0.19, false, false);
                plot(&data.filter, 0xff85e3b2, 0.32, 0.14, false, true);
            };
            lane(&view.outgoing, 0.26, 0xffbd3f65, 0xffff89a8);
            lane(&view.incoming, 0.74, 0xff277e99, 0xff6ed6ed);
        }
        Some(Self { view, pixels })
    }

    pub fn show(self, ui: &AppWindow) {
        let track = |lane: &MixLane| MixTrack {
            title: lane.song.title.as_str().into(),
            artist: lane.song.artist.as_str().into(),
            art: lane.song.cover_art.as_deref().unwrap_or_default().into(),
            bpm: lane.bpm,
        };
        let v = self.view;
        ui.set_mix_before(track(&v.outgoing));
        ui.set_mix_after(track(&v.incoming));
        ui.set_mix_bass(!v.outgoing.bass.is_empty());
        ui.set_mix_filter(!v.outgoing.filter.is_empty() || !v.incoming.filter.is_empty());
        ui.set_mix_length(v.duration_ms);
        let cues = v.cues.iter().enumerate().map(|(i, cue)| {
            use MixMove::*;
            let (name, detail) = match cue.action {
                Blend => (tr("Blend in"), tr("The next song fades in.")),
                Roll => (tr("Roll"), tr("The beat repeats in shorter slices.")),
                Filter => (tr("Filter"), tr("The filter changes the tone.")),
                RollFilter => (tr("Roll & filter"), tr("The beat repeats as the filter sweeps.")),
                BassSwap => (tr("Bass swap"), tr("The bass moves to the next song.")),
                Handoff => (tr("Handoff"), tr("The next song takes over.")),
                Echo => (tr("Echo"), tr("The outgoing song echoes away.")),
                Reverb => (tr("Reverb"), tr("The sound trails off into reverb.")),
                Brake => (tr("Brake"), tr("The outgoing song slows to a stop.")),
                Loop => (tr("Loop"), tr("A section repeats to keep the beat.")),
            };
            let ink = match cue.action { Blend => 0xfff2f4ff, BassSwap | Handoff => 0xffffca59, _ => 0xff85e3b2 };
            MixPoint {
                at: cue.at_ms, name: name.into(), info: detail.into(),
                letter: ((b'A' + i as u8) as char).to_string().into(),
                ink: slint::Color::from_argb_encoded(ink),
            }
        }).collect::<Vec<_>>();
        ui.set_mix_points(ModelRc::new(VecModel::from(cues)));
        ui.set_mix_picture(Image::from_rgba8_premultiplied(self.pixels));
    }
}
