//! Draw the static score once. Scrolling and the live cursor only move Slint layers.
use nori_words::tr;
use crate::{AppWindow, MixFact, MixPoint, MixTrack, MixValue};
use nori_core::mix_view::{MixAnalysis, MixKey, MixLane, MixMove, MixPage, MixScreen, MixView};
use skia_safe::{paint::Style, AlphaType, Color, ColorType, ImageInfo, Paint, PathBuilder};
use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

pub struct Picture {
    pub screen: MixScreen,
    pixels: Option<SharedPixelBuffer<Rgba8Pixel>>,
    waveform: Option<SharedPixelBuffer<Rgba8Pixel>>,
}

// Keep cue lines on the beat. Move only their hit targets, reserving room
// for every visible neighbor even when several effects start together.
fn marker(marks: &[f32], index: usize, span: f32, start: f32, width: f32) -> f32 {
    let mut left = -13.;
    let mut right = width - 13.;
    for (i, &position) in marks.iter().enumerate() {
        let x = position * span - start;
        if !(0.0..=width).contains(&x) { continue; }
        if i <= index { left = x.max(left + 26.); } else { right -= 26.; }
    }
    left.min(right)
}

fn key_label(key: &MixKey) -> String {
    format!("{} · {}{}", key.note, key.camelot, if key.tentative { "?" } else { "" })
}

fn analysis_rows(screen: &MixScreen) -> ModelRc<MixFact> {
    let (a, b) = match &screen.mix {
        Some(view) => (view.outgoing.analysis.as_ref(), view.incoming.analysis.as_ref()),
        None => (screen.analysis.as_ref(), None),
    };
    let mut rows = Vec::new();
    let mut row = |label: &str, first: Option<String>, second: Option<String>, emphasis, bars: (Option<i32>, Option<i32>)| {
        if first.is_none() && second.is_none() { return; }
        rows.push(MixFact {
            label: label.into(), first: first.as_deref().unwrap_or("—").into(), second: second.as_deref().unwrap_or("—").into(),
            emphasis, first_percent: bars.0.unwrap_or(-1), second_percent: bars.1.unwrap_or(-1),
        });
    };
    let key = |facts: &MixAnalysis| facts.key.as_ref().map(key_label);
    let confidence = |facts: &MixAnalysis| facts.key.as_ref().map(|k| k.confidence);
    let percent = |n: i32| format!("{n}%");
    let tempo = |facts: &MixAnalysis| facts.bpm.map(|v| format!("{v:.1} BPM"));
    let meter = |facts: &MixAnalysis| facts.beats_per_bar.map(|v| v.to_string());
    let loudness = |facts: &MixAnalysis| facts.lufs.map(|v| format!("{v:.1} LUFS"));
    let no_bars = (None, None);
    row(tr("Musical key"), a.and_then(key), b.and_then(key), true, no_bars);
    if let Some(shifted) = b.and_then(|m| m.shifted_key.as_ref()) {
        row(tr("Key in mix"), a.and_then(key), Some(key_label(shifted)), true, no_bars);
    }
    let bars = (a.and_then(confidence), b.and_then(confidence));
    row(tr("Key confidence"), bars.0.map(percent), bars.1.map(percent), false, bars);
    row(tr("Tempo"), a.and_then(tempo), b.and_then(tempo), false, no_bars);
    let bars = (a.and_then(|m| m.tempo_confidence), b.and_then(|m| m.tempo_confidence));
    row(tr("Tempo confidence"), bars.0.map(percent), bars.1.map(percent), false, bars);
    row(tr("Beats per bar"), a.and_then(meter), b.and_then(meter), false, no_bars);
    row(tr("Integrated loudness"), a.and_then(loudness), b.and_then(loudness), false, no_bars);
    let stamp = |ms: i32| {
        let v = (i64::from(ms) + 50) / 100;
        format!("{}:{:02}.{}", v / 600, v / 10 % 60, v % 10)
    };
    let mut time = |label: &str, read: fn(&MixAnalysis) -> Option<i32>| {
        row(label, a.and_then(read).map(stamp), b.and_then(read).map(stamp), false, no_bars);
    };
    time(tr("Intro ends"), |m| m.intro_end_ms);
    time(tr("Drop"), |m| m.drop_ms);
    time(tr("First vocal"), |m| m.first_vocal_ms);
    time(tr("Last vocal"), |m| m.last_vocal_ms);
    time(tr("Outro starts"), |m| m.outro_start_ms);
    ModelRc::new(VecModel::from(rows))
}

impl Picture {
    pub fn draw(screen: MixScreen) -> Self {
        let waveform = Self::overview(&screen.waveform);
        let pixels = screen.mix.as_ref().and_then(Self::chart);
        Self { screen, pixels, waveform }
    }

    // One alpha mask for both the played and remaining portions, tinted by Slint.
    fn overview(peaks: &[u8]) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
        if peaks.is_empty() { return None; }
        let mut pixels = SharedPixelBuffer::new(1536, 112);
        let info = ImageInfo::new((1536, 112), ColorType::RGBA8888, AlphaType::Premul, None);
        {
            let mut surface = skia_safe::surfaces::wrap_pixels(&info, pixels.make_mut_bytes(), None, None)?;
            let mut ink = Paint::default();
            ink.set_color(Color::WHITE).set_anti_alias(true);
            for (i, chunk) in peaks.chunks(4).enumerate() {
                let x = (i as f32 + 0.5) * 1536. / peaks.len().div_ceil(4) as f32;
                let h = *chunk.iter().max()? as f32 / 255. * 52.;
                let bar = skia_safe::Rect::new(x - 2., 56. - h, x + 2., 56. + h);
                surface.canvas().draw_round_rect(bar, 2., 2., &ink);
            }
        }
        Some(pixels)
    }

    fn chart(view: &MixView) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
        // The overlap takes the center half, and is what Zoom in enlarges.
        let w = (view.duration_ms / 4).clamp(2560, 4096);
        let h = 480;
        let info = ImageInfo::new((w, h), ColorType::RGBA8888, AlphaType::Premul, None);
        let mut pixels = SharedPixelBuffer::new(w as u32, h as u32);
        {
            let mut surface = skia_safe::surfaces::wrap_pixels(&info, pixels.make_mut_bytes(), None, None)?;
            let canvas = surface.canvas();
            canvas.clear(Color::from_argb(255, 24, 24, 27));
            let (w, h) = (w as f32 / 2., h as f32);
            canvas.translate((w / 2., 0.));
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
                plot(&data.source, (light & 0x00ffffff) | 0x30000000, 0.195, 0., true, false);
                plot(&data.wave, base, 0.195, 0., true, false);
                plot(&data.upper, light, 0.155, 0., true, false);
                plot(&data.volume, 0xfff2f4ff, 0.35, 0.155, false, false);
                plot(&data.bass, 0xffffca59, 0.38, 0.19, false, false);
                plot(&data.filter, 0xff85e3b2, 0.32, 0.14, false, true);
            };
            lane(&view.outgoing, 0.24, 0xffc24764, 0xffff98af);
            lane(&view.incoming, 0.76, 0xff248caa, 0xff79d8ec);
            for (lane, x, mid, color) in [
                (&view.outgoing, -w / 2., 0.24, 0xffff98af),
                (&view.incoming, w, 0.76, 0xff79d8ec),
            ] {
                let step = w / (2. * lane.solo.len().max(1) as f32);
                ink.set_color(Color::new(color)).set_stroke_width(step.max(1.));
                for (i, &v) in lane.solo.iter().enumerate() {
                    let x = x + (i as f32 + 0.5) * step;
                    let amp = v as f32 * h * 0.18 / 255.;
                    canvas.draw_line((x, mid * h - amp), (x, mid * h + amp), &ink);
                }
            }
            ink.set_color(Color::from_argb(90, 255, 255, 255)).set_stroke_width(2.);
            for x in [0., w] { canvas.draw_line((x, 0.), (x, h), &ink); }
        }
        Some(pixels)
    }

    /// Shows the mix itself, with no Details under it. Not when it comes too late: the plan went, the player
    /// was left, or another dialog opened.
    pub fn open(self, ui: &AppWindow) {
        if self.screen.mix.is_none() || !ui.get_full_player() || ui.get_dialog_open() { return; }
        self.show(ui);
        ui.set_mix_open(true);
        ui.set_details_open(true);
    }

    pub fn show(self, ui: &AppWindow) {
        let track = |song: &nori_core::mix_view::MixSong, bpm, key: Option<&MixKey>, readings| MixTrack {
            title: song.title.as_str().into(),
            artist: song.artist.as_str().into(),
            art: song.cover_art.as_deref().unwrap_or_default().into(),
            key: key.map(key_label).unwrap_or_default().into(),
            bpm, readings,
        };
        // Keep inspection during takeover. A new pair or the start of live
        // playback resets it, even when two transitions have the same length.
        let phase = match &self.screen.mix {
            Some(v) => format!("{}:{}:{}", v.from_seq, v.to_seq, self.screen.page == MixPage::Live),
            None => self.screen.seq.to_string(),
        };
        if !ui.get_mix_open() || ui.get_mix_phase() != phase {
            ui.set_mix_analysis(self.screen.page == MixPage::Analysis);
            ui.set_mix_phase(phase.into());
        }
        ui.set_mix_facts(analysis_rows(&self.screen));
        let current = self.screen.analysis.as_ref();
        let bpm = current.and_then(|a| a.bpm).map_or(0, |v| v.round() as i32);
        ui.set_mix_current(track(&self.screen.song, bpm, current.and_then(|a| a.key.as_ref()), Default::default()));
        ui.set_mix_wave(self.waveform.map(Image::from_rgba8_premultiplied).unwrap_or_default());
        ui.set_mix_picture(self.pixels.map(Image::from_rgba8_premultiplied).unwrap_or_default());
        ui.set_mix_ready(true);
        let Some(v) = self.screen.mix else {
            ui.set_mix_length(0);
            ui.set_mix_points(Default::default());
            return;
        };
        let deck = |lane: &MixLane| {
            let values = lane.readings.iter().map(|r| MixValue {
                time: r.song_ms.unwrap_or(-1),
                gain: r.gain_db.map_or_else(|| "−∞ dB".into(), |db| format!("{db} dB").into()),
            }).collect::<Vec<_>>();
            let key = lane.analysis.as_ref().and_then(|a| a.shifted_key.as_ref().or(a.key.as_ref()));
            track(&lane.song, lane.bpm, key, ModelRc::new(VecModel::from(values)))
        };
        ui.set_mix_before(deck(&v.outgoing));
        ui.set_mix_after(deck(&v.incoming));
        ui.set_mix_bass(!v.outgoing.bass.is_empty());
        ui.set_mix_filter(!v.outgoing.filter.is_empty() || !v.incoming.filter.is_empty());
        ui.set_mix_length(v.duration_ms);
        ui.set_mix_start(v.start_ms as i32);
        let marks: Vec<_> = v.cues.iter().map(|cue| cue.at_ms as f32 / v.duration_ms as f32).collect();
        ui.on_mix_marker(move |i, span, start, width| marker(&marks, i as usize, span, start, width));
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
            let title = match (cue.from_hz, cue.to_hz) {
                (Some(a), Some(b)) if a != b => format!("{name} · {a} → {b} Hz"),
                (Some(a), _) => format!("{name} · {a} Hz"),
                _ => name.to_owned(),
            };
            let highlight_until = if cue.end_ms > cue.at_ms { cue.end_ms } else {
                v.cues.iter().find(|other| other.at_ms > cue.at_ms).map_or(i32::MAX, |other| other.at_ms)
            };
            MixPoint {
                at: cue.at_ms, end: cue.end_ms, highlight_until, name: title.into(), info: detail.into(),
                letter: ((b'A' + i as u8) as char).to_string().into(),
                ink: slint::Color::from_argb_encoded(ink),
            }
        }).collect::<Vec<_>>();
        ui.set_mix_points(ModelRc::new(VecModel::from(cues)));
    }
}

#[test]
fn see_mix_keeps_coincident_markers_separate_at_both_ends_and_when_zoomed() {
    let points = [0., 0., 0., 0.99, 1.];
    let x = |i| marker(&points, i, 400., 0., 400.);
    assert_eq!([x(0), x(1), x(2), x(3), x(4)], [13., 39., 65., 361., 387.]);
    assert_eq!(marker(&points, 3, 1200., 800., 400.), 361.);
}
