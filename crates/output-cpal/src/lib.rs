//! `nori-engine`'s desktop output over cpal (PipeWire/ALSA, CoreAudio, WASAPI).
//!
//! The device is asked for the stream's rate and channels first so nothing is resampled; otherwise it
//! plays at its own and the engine converts. Paused, the stream is stopped so the device can sleep.
//! The engine is told the current device on open and when the system moves the default stream
//! (not reported on ALSA).

#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", test))]
mod outputs;
#[cfg(target_os = "linux")]
mod pulse;
#[cfg(target_os = "linux")]
mod sink;
#[cfg(any(windows, test))]
mod wasapi;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, Device, DeviceType, ErrorKind, InterfaceType, SampleFormat, SizedSample, Stream, StreamConfig, SupportedStreamConfig,
    SupportedStreamConfigRange,
};
use nori_engine::output::spread;
use nori_engine::{AudioOutput, DeviceWatch, Feed, Heard, OutputFormat, OutputKind};
use parking_lot::Mutex;

#[derive(Default)]
pub struct CpalOutput {
    /// Device name; None is the system default.
    wanted: Option<String>,
    state: State,
    playing: bool,
    /// When what the device took has been heard, on [`clock_us`].
    heard: Arc<Heard>,
    /// Why the stream stopped for good (its device went away), for [`AudioOutput::failed`].
    failed: Arc<Mutex<Option<String>>>,
    watch: Option<Arc<DeviceWatch>>,
    volume: Volume,
}

#[derive(Default)]
enum State {
    #[default]
    Closed,
    Opened(Opened),
    Started {
        opened: Opened,
        /// Taken on failure so even a stream that reroutes keeps silent until the engine closes it.
        feed: Arc<Mutex<Option<Feed>>>,
        stream: Playing,
    },
}

/// What plays: cpal's stream, or one to an output of the sound server cpal has no name for.
enum Playing {
    Cpal(Stream),
    #[cfg(target_os = "linux")]
    Sink(sink::Stream),
}

impl Playing {
    fn play(&self) -> Result<(), String> {
        match self {
            Playing::Cpal(stream) => stream.play().map_err(|e| e.to_string()),
            #[cfg(target_os = "linux")]
            Playing::Sink(stream) => {
                stream.play();
                Ok(())
            }
        }
    }

    fn pause(&self) {
        match self {
            Playing::Cpal(stream) => _ = stream.pause(),
            #[cfg(target_os = "linux")]
            Playing::Sink(stream) => stream.pause(),
        }
    }
}

enum Picked {
    Cpal(Device),
    /// The sound server's output, and whether the server is PipeWire.
    #[cfg(target_os = "linux")]
    Sink(outputs::Sink, bool),
}

/// The device and the stream config chosen for it.
struct Opened {
    device: Picked,
    config: StreamConfig,
    /// The channels the engine feeds, at most the device's ([`fed_channels`]).
    fed: usize,
    format: SampleFormat,
    #[cfg(windows)]
    diagnostics: Arc<wasapi::Diagnostics>,
}

/// This output's clock for [`Heard`], µs from an arbitrary base.
fn clock_us() -> u64 {
    static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Listener volume, 0 to 1, applied after the engine's chain so ReplayGain, limiter and fades see full
/// scale. Settable from any thread.
#[derive(Clone)]
pub struct Volume(Arc<AtomicU32>);

impl Volume {
    pub fn set(&self, v: f32) {
        self.0.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

impl Default for Volume {
    fn default() -> Self {
        Volume(Arc::new(AtomicU32::new(1.0f32.to_bits())))
    }
}

fn describe(device: &Device) -> Option<nori_engine::Device> {
    let d = device.description().ok()?;
    let kind = match (d.interface_type(), d.device_type()) {
        (InterfaceType::Usb, _) => OutputKind::Usb,
        (InterfaceType::Bluetooth, _) => OutputKind::Bluetooth,
        (InterfaceType::Hdmi | InterfaceType::DisplayPort | InterfaceType::Line | InterfaceType::Spdif, _) => OutputKind::Line,
        (_, DeviceType::Headphones | DeviceType::Headset) => OutputKind::Wired,
        (_, DeviceType::Speaker) | (InterfaceType::BuiltIn, _) => OutputKind::Speaker,
        (_, DeviceType::Dock) => OutputKind::Line,
        _ => OutputKind::Other,
    };
    #[cfg(target_os = "macos")]
    let kind = macos::kind_of(d.name()).unwrap_or(kind);
    let device = nori_engine::Device { kind, name: d.name().to_string() };
    #[cfg(target_os = "linux")]
    if device.name == SYSTEM_DEFAULT {
        return Some(system_output().unwrap_or(device));
    }
    Some(device)
}

/// What cpal calls ALSA's default, whichever sound card the sound server plays on.
#[cfg(target_os = "linux")]
const SYSTEM_DEFAULT: &str = "Default Audio Device";

/// The sound server's default sink: what the music really plays on. Asked as an output opens.
#[cfg(target_os = "linux")]
fn system_output() -> Option<nori_engine::Device> {
    if let Some(sink) = pulse::default_sink() {
        return Some(describe_sink(&sink.name, &sink.description));
    }
    let pactl = |args: &[&str]| {
        let out = std::process::Command::new("pactl").args(args).output().ok().filter(|o| o.status.success())?;
        String::from_utf8(out.stdout).ok()
    };
    sink(&pactl(&["list", "sinks"])?, pactl(&["get-default-sink"])?.trim())
}

/// Sink `name` of what `pactl list sinks` said, as an output: its description without the profile's
/// words, its kind from the name's bus.
#[cfg(any(target_os = "linux", test))]
fn sink(sinks: &str, name: &str) -> Option<nori_engine::Device> {
    let lines = sinks.lines().map(str::trim);
    let description = lines.skip_while(|l| l.strip_prefix("Name: ") != Some(name)).find_map(|l| l.strip_prefix("Description: "))?;
    Some(describe_sink(name, description))
}

#[cfg(any(target_os = "linux", test))]
fn describe_sink(name: &str, description: &str) -> nori_engine::Device {
    let bare = [" Analog ", " Digital ", " Pro"].iter().fold(description, |d, profile| d.split(profile).next().unwrap_or(d));
    let kind = match () {
        _ if name.starts_with("bluez_output.") => OutputKind::Bluetooth,
        _ if name.contains(".usb-") => OutputKind::Usb,
        _ if name.contains(".hdmi") => OutputKind::Line,
        _ => OutputKind::Other,
    };
    nori_engine::Device { kind, name: bare.trim().to_string() }
}

impl CpalOutput {
    /// The system's default output device.
    pub fn new() -> CpalOutput {
        CpalOutput::default()
    }

    /// The output device called `name`, as [`CpalOutput::devices`] lists it.
    pub fn with_device(name: &str) -> CpalOutput {
        CpalOutput { wanted: Some(name.to_string()), ..CpalOutput::default() }
    }

    pub fn volume(&self) -> Volume {
        self.volume.clone()
    }

    /// At the level `volume` sets (a card made again keeps the session's volume).
    pub fn with_volume(self, volume: Volume) -> CpalOutput {
        CpalOutput { volume, ..self }
    }

    /// The outputs to choose from, once each.
    pub fn devices() -> Vec<String> {
        #[cfg(target_os = "linux")]
        if let Some(server) = pulse::sinks().filter(|s| !s.sinks.is_empty()) {
            return outputs::labeled(&server.sinks).into_iter().map(|(label, _)| label).collect();
        }
        cards(&cpal::default_host()).unwrap_or_default().into_iter().map(|(name, _)| name).collect()
    }

    /// The name [`CpalOutput::devices`] has now for the output an older version saved as `name`: empty for
    /// the system's default, None where nothing changed.
    pub fn renamed(name: &str) -> Option<String> {
        #[cfg(target_os = "linux")]
        if let Some(server) = pulse::sinks() {
            let now = match outputs::named(name, &server.sinks)? {
                outputs::Named::SystemDefault => String::new(),
                outputs::Named::Sink(sink) => outputs::labeled(&server.sinks).into_iter().find(|(_, s)| *s == sink)?.0,
            };
            return (now != name).then_some(now);
        }
        let _ = name;
        None
    }

    fn pick(&self) -> Result<Picked, String> {
        let host = cpal::default_host();
        let default = || host.default_output_device().map(Picked::Cpal).ok_or_else(|| "no output device".to_string());
        let Some(name) = &self.wanted else { return default() };
        #[cfg(target_os = "linux")]
        if let Some(server) = pulse::sinks() {
            match outputs::named(name, &server.sinks) {
                Some(outputs::Named::SystemDefault) => return default(),
                Some(outputs::Named::Sink(sink)) => return Ok(Picked::Sink(sink.clone(), server.pipewire)),
                None => {}
            }
        }
        let found = cards(&host)?.into_iter().find(|(shown, _)| shown == name);
        found.map(|(_, device)| Picked::Cpal(device)).ok_or_else(|| format!("no output device called {name}"))
    }
}

/// cpal's output devices by name, each once.
fn cards(host: &cpal::Host) -> Result<Vec<(String, Device)>, String> {
    let devices = host.output_devices().map_err(|e| e.to_string())?;
    let named = devices.filter_map(|d| Some((d.description().ok()?.to_string(), d)));
    #[cfg(target_os = "linux")]
    return Ok(outputs::alsa_outputs(named.filter_map(|(name, d)| Some((d.id().ok()?.id().to_string(), name, d)))));
    #[cfg(not(target_os = "linux"))]
    Ok(named.collect())
}

/// Preference among supported sample formats; None is unsupported.
fn rank(f: SampleFormat) -> Option<u8> {
    match f {
        SampleFormat::F32 => Some(0),
        SampleFormat::I16 => Some(1),
        _ => None,
    }
}

/// The device's config at `rate` and `channels` in the best format nori writes.
fn choose(ranges: &[SupportedStreamConfigRange], rate: u32, channels: usize) -> Option<SupportedStreamConfig> {
    ranges
        .iter()
        .filter(|r| r.channels() as usize == channels && rank(r.sample_format()).is_some())
        .filter_map(|r| r.try_with_sample_rate(rate))
        .min_by_key(|c| rank(c.sample_format()))
}

/// Windows' shared mode takes a stream at any rate and converts it to the device's (cpal lists every
/// rate), but on some systems played it at the device's rate instead: a 44.1 kHz song on a 192 kHz device
/// ran four times too fast (#222). There nori plays at the device's own format and resamples itself.
const SYSTEM_CONVERTS: bool = cfg!(target_os = "windows");

/// The device's config for `want`: `want`'s rate and channels where the device takes them and the system
/// would not convert them, else the device's own (`own`).
fn config(ranges: &[SupportedStreamConfigRange], want: OutputFormat, system_converts: bool, own: impl FnOnce() -> Result<SupportedStreamConfig, String>) -> Result<SupportedStreamConfig, String> {
    match choose(ranges, want.rate, want.channels).filter(|_| !system_converts) {
        Some(c) => Ok(c),
        None => own_config(ranges, own()?),
    }
}

/// The device's own rate and channels (`own`), in a format nori writes: the engine resamples into it.
fn own_config(ranges: &[SupportedStreamConfigRange], own: SupportedStreamConfig) -> Result<SupportedStreamConfig, String> {
    let format = own.sample_format();
    choose(ranges, own.sample_rate(), own.channels() as usize)
        .or(rank(format).map(|_| own))
        .ok_or_else(|| format!("the device only takes {format:?} samples"))
}

/// The channels asked of the engine for a device opened with `device` of them: a mono or stereo song goes to
/// a surround device or a many-channel interface as stereo, which [`spread`] puts on its first two. The
/// engine's resampler makes no more than two, and an interface may offer nothing but eight (#453).
fn fed_channels(want: usize, device: usize) -> usize {
    if want <= 2 { device.min(2) } else { device }
}

/// Keep the output buffer steady while tuning the equalizer. The engine's ring goes shallow,
/// but rebuilding the stream on entering or leaving the equalizer would interrupt playback.
const BUFFER_MS: u32 = 100;

fn buffer_size(rate: u32, periods: Option<(u32, u32)>, wasapi: bool) -> BufferSize {
    let frames = rate * BUFFER_MS / 1000;
    match periods {
        // CPAL reports the WASAPI shared-mode device period as both bounds. It sets the
        // callback cadence, but the endpoint can hold several periods to cover late callbacks.
        Some((min, max)) if wasapi && min == max => BufferSize::Fixed(frames.max(min)),
        Some((min, max)) => BufferSize::Fixed(frames.clamp(min, max)),
        // GetDevicePeriod can fail. CPAL's default asks WASAPI for the minimum buffer.
        None if wasapi => BufferSize::Fixed(frames),
        None => BufferSize::Default,
    }
}

/// Fills a device's buffer from `feed`, scales it by `volume` and records when it is heard: told how long
/// until its first frame is, µs. A failed stream or a contended feed lock plays silence.
fn filler<T: Copy + Default + Send + 'static>(
    opened: &Opened,
    feed: Arc<Mutex<Option<Feed>>>,
    volume: Volume,
    heard: Arc<Heard>,
    pull: fn(&mut Feed, &mut [T]) -> usize,
    scale: fn(T, f32) -> T,
) -> impl FnMut(&mut [T], u64) + Send + 'static {
    let rate = opened.config.sample_rate;
    let (fed, channels) = (opened.fed, opened.config.channels as usize);
    #[cfg(windows)]
    let diagnostics = opened.diagnostics.clone();
    move |data, delay| {
        let mut guard = feed.try_lock();
        let Some(feed) = guard.as_deref_mut().and_then(Option::as_mut) else {
            data.fill(T::default());
            return;
        };
        let frames = data.len() / channels;
        let music = pull(feed, &mut data[..frames * fed]);
        if fed < channels {
            spread(data, fed, channels);
        }
        let now = clock_us();
        #[cfg(windows)]
        diagnostics.callback(now);
        heard.pulled(now + delay, music, rate, feed.taken());
        // A flush wakes the engine before its discarded frames are accounted for here.
        if feed.flushed() {
            feed.wake_engine();
        }
        drop(guard);
        let v = volume.get();
        if v != 1.0 {
            data.iter_mut().for_each(|s| *s = scale(*s, v));
        }
    }
}

/// A paused cpal stream on `device` that `fill` fills.
fn build_stream<T: SizedSample>(device: &Device, config: StreamConfig, mut fill: impl FnMut(&mut [T], u64) + Send + 'static, on_error: impl FnMut(cpal::Error) + Send + 'static) -> Result<Playing, String> {
    let callback = move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
        let t = info.timestamp();
        fill(data, t.playback.saturating_duration_since(t.callback).as_micros() as u64);
    };
    let stream = Playing::Cpal(device.build_output_stream(config, callback, on_error, None).map_err(|e| e.to_string())?);
    stream.pause();
    Ok(stream)
}

/// Errors in a row, with no audio pulled between them, after which the stream counts as stopped: cpal's ALSA
/// thread tries a device that keeps failing again at once, without end.
const MOST_ERRORS: u32 = 50;

/// Errors since audio was last pulled.
#[derive(Default)]
struct Errors {
    pulls: u64,
    count: u32,
}

impl Errors {
    /// Counts one, the stream having pulled `pulls` times ([`Heard::pulls`]).
    fn another(&mut self, pulls: u64) -> u32 {
        self.count = if self.pulls == pulls { self.count.saturating_add(1) } else { 1 };
        self.pulls = pulls;
        self.count
    }
}

/// The caller handles default device changes and priority warnings. The remaining WASAPI errors
/// stop playback. Other backends also send notices that leave the stream running, unless one is the
/// `in_a_row`th with no audio between: then it is the last said, and the stream is stopped.
fn stream_failed(wasapi: bool, kind: ErrorKind, in_a_row: u32, detail: String, failed: &Mutex<Option<String>>, wake: impl FnOnce()) {
    if in_a_row > MOST_ERRORS {
        return;
    }
    let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("nori: the output stream failed: {detail}\n"));
    if wasapi || in_a_row == MOST_ERRORS || matches!(kind, ErrorKind::DeviceChanged | ErrorKind::DeviceNotAvailable | ErrorKind::HostUnavailable | ErrorKind::StreamInvalidated) {
        *failed.lock() = Some(detail);
        wake();
    }
}

fn stop_stream(feed: &Mutex<Option<Feed>>) {
    if let Some(feed) = feed.lock().take() {
        feed.wake_engine();
    }
}

impl CpalOutput {
    /// The stream stopped for good: the engine is told ([`AudioOutput::failed`]) and woken to hear it.
    fn fail(&self, why: String) {
        *self.failed.lock() = Some(why);
        if let State::Started { feed, .. } = &self.state {
            stop_stream(feed);
        }
    }

    /// Finds what the sound server's output `sink` gives for `want`: the stream opens it as it starts.
    #[cfg(target_os = "linux")]
    fn open_sink(&mut self, sink: outputs::Sink, pipewire: bool, want: OutputFormat) -> Result<OutputFormat, String> {
        let got = sink::Pcm::open(&sink.name, pipewire, want, BUFFER_MS)?.format;
        let config = StreamConfig { channels: got.channels as u16, sample_rate: got.rate, buffer_size: BufferSize::Default };
        let fed = fed_channels(want.channels, got.channels);
        if let Some(w) = &self.watch {
            w(describe_sink(&sink.name, &sink.description));
        }
        self.state = State::Opened(Opened { device: Picked::Sink(sink, pipewire), config, fed, format: SampleFormat::F32 });
        Ok(OutputFormat { rate: got.rate, channels: fed, bits: 0 })
    }

    /// A paused stream on `opened` pulling `feed`.
    fn build(&self, opened: &Opened, feed: &Arc<Mutex<Option<Feed>>>) -> Result<Playing, String> {
        #[cfg(windows)]
        let diagnostics = opened.diagnostics.clone();
        // Only follows the default device; a named device stays put.
        let follows_default = self.wanted.is_none();
        let watch = self.watch.clone();
        let (failed, stopped, pulls, mut errors) = (self.failed.clone(), feed.clone(), self.heard.clone(), Errors::default());
        let (from, volume, heard) = (feed.clone(), self.volume.clone(), self.heard.clone());
        #[cfg(not(target_os = "linux"))]
        let Picked::Cpal(device) = &opened.device;
        #[cfg(target_os = "linux")]
        let device = match &opened.device {
            Picked::Cpal(device) => device,
            Picked::Sink(sink, pipewire) => {
                let want = OutputFormat { rate: opened.config.sample_rate, channels: opened.config.channels as usize, bits: 0 };
                let pcm = sink::Pcm::open(&sink.name, *pipewire, want, BUFFER_MS)?;
                if pcm.format != want {
                    return Err("the output changed its format".into());
                }
                let fill = filler(opened, from, volume, heard, Feed::pull, |s, v| s * v);
                let stream = sink::Stream::start(pcm, fill, move |kind, detail| {
                    let in_a_row = errors.another(pulls.pulls());
                    stream_failed(false, kind, in_a_row, detail, &failed, || stop_stream(&stopped));
                    in_a_row < MOST_ERRORS
                })?;
                return Ok(Playing::Sink(stream));
            }
        };
        let on_error = move |e: cpal::Error| match e.kind() {
            #[cfg(windows)]
            _ if diagnostics.priority_warning(&e) => {}
            ErrorKind::DeviceChanged if follows_default => {
                if let (Some(w), Some(d)) = (&watch, cpal::default_host().default_output_device().as_ref().and_then(describe)) {
                    w(d);
                }
            }
            kind => stream_failed(cfg!(target_os = "windows"), kind, errors.another(pulls.pulls()), e.to_string(), &failed, || stop_stream(&stopped)),
        };
        match opened.format {
            SampleFormat::F32 => build_stream(device, opened.config, filler(opened, from, volume, heard, Feed::pull, |s, v| s * v), on_error),
            _ => build_stream(device, opened.config, filler(opened, from, volume, heard, Feed::pull_i16, |s, v| (s as f32 * v) as i16), on_error),
        }
    }
}

impl AudioOutput for CpalOutput {
    fn select_output(&mut self, device: Option<&str>) -> bool {
        if self.wanted.as_deref() == device {
            return false;
        }
        self.wanted = device.map(str::to_owned);
        true
    }

    fn open(&mut self, want: OutputFormat) -> Result<OutputFormat, String> {
        #[cfg(not(target_os = "linux"))]
        let Picked::Cpal(device) = self.pick()?;
        #[cfg(target_os = "linux")]
        let device = match self.pick()? {
            Picked::Cpal(device) => device,
            Picked::Sink(sink, pipewire) => return self.open_sink(sink, pipewire, want),
        };
        let ranges: Vec<_> = device.supported_output_configs().map_err(|e| e.to_string())?.collect();
        let chosen = config(&ranges, want, SYSTEM_CONVERTS, || device.default_output_config().map_err(|e| e.to_string()))?;
        let format = chosen.sample_format();
        let periods = match *chosen.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max } if max >= min => Some((min, max)),
            _ => None,
        };
        let buffer_size = buffer_size(chosen.sample_rate(), periods, cfg!(target_os = "windows"));
        let config = StreamConfig { channels: chosen.channels(), sample_rate: chosen.sample_rate(), buffer_size };
        let fed = fed_channels(want.channels, config.channels as usize);
        let got = OutputFormat { rate: config.sample_rate, channels: fed, bits: 0 };
        if let (Some(w), Some(d)) = (&self.watch, describe(&device)) {
            w(d);
        }
        self.state = State::Opened(Opened {
            device: Picked::Cpal(device), config, fed, format,
            #[cfg(windows)]
            diagnostics: Arc::new(wasapi::Diagnostics::new(config.sample_rate, buffer_size)),
        });
        Ok(got)
    }

    fn start(&mut self, feed: Feed) -> Result<(), String> {
        let opened = match std::mem::take(&mut self.state) {
            State::Closed => return Err("not open".into()),
            State::Opened(opened) | State::Started { opened, .. } => opened,
        };
        #[cfg(windows)]
        opened.diagnostics.resume();
        self.heard.follow(feed.pulled());
        let feed = Arc::new(Mutex::new(Some(feed)));
        let built = self.build(&opened, &feed).and_then(|stream| {
            if self.playing {
                stream.play()?;
            }
            Ok(stream)
        });
        match built {
            Ok(stream) => {
                self.state = State::Started { opened, feed, stream };
                Ok(())
            }
            Err(e) => {
                self.state = State::Opened(opened);
                Err(e)
            }
        }
    }

    fn pause(&mut self) {
        self.playing = false;
        if let State::Started { stream, .. } = &self.state {
            stream.pause();
        }
    }

    fn resume(&mut self) {
        #[cfg(windows)]
        if !self.playing {
            if let State::Started { opened, .. } = &self.state {
                opened.diagnostics.resume();
            }
        }
        self.playing = true;
        if let State::Started { stream, .. } = &self.state {
            if let Err(e) = stream.play() {
                self.fail(e);
            }
        }
    }

    fn watch(&mut self, changed: DeviceWatch) {
        self.watch = Some(Arc::new(changed));
    }

    fn latency_us(&self) -> u64 {
        self.heard.left_us(clock_us())
    }

    fn holding(&self) -> bool {
        self.latency_us() > 0
    }

    #[cfg(windows)]
    fn take_warning(&mut self) -> Option<String> {
        match &self.state {
            State::Started { opened, .. } => opened.diagnostics.take_warning(),
            _ => None,
        }
    }

    fn failed(&mut self) -> Option<String> {
        self.failed.lock().take()
    }

    fn takes_float(&mut self) -> bool {
        let device = match self.pick() {
            Ok(Picked::Cpal(device)) => device,
            #[cfg(target_os = "linux")]
            Ok(Picked::Sink(..)) => return true,
            Err(_) => return false,
        };
        device.supported_output_configs().is_ok_and(|mut c| c.any(|r| r.sample_format() == SampleFormat::F32))
    }

    fn close(&mut self) {
        self.state = State::Closed;
        self.playing = false;
        // A late error or latency reading from the old stream belongs only to it.
        self.failed = Arc::default();
        self.heard = Arc::default();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_default_sink_names_what_plays() {
        const SINKS: &str = "Sink #65\n\tState: RUNNING\n\tName: alsa_output.usb-Realtek_HECATE_G30_S-00.analog-stereo\n\tDescription: HECATE G30 S  Analog Stereo\n\nSink #88\n\tName: bluez_output.58_18_62_25_85_CB.1\n\tDescription: WH-1000XM6\n\nSink #90\n\tName: alsa_output.pci-0000_07_00.1.hdmi-stereo\n\tDescription: GM206 High Definition Audio Controller Digital Stereo (HDMI)\n";
        for (name, kind, words) in [
            ("alsa_output.usb-Realtek_HECATE_G30_S-00.analog-stereo", OutputKind::Usb, "HECATE G30 S"),
            ("bluez_output.58_18_62_25_85_CB.1", OutputKind::Bluetooth, "WH-1000XM6"),
            ("alsa_output.pci-0000_07_00.1.hdmi-stereo", OutputKind::Line, "GM206 High Definition Audio Controller"),
        ] {
            let d = sink(SINKS, name).unwrap();
            assert_eq!((d.kind, d.name.as_str()), (kind, words), "{name}");
        }
        assert!(sink(SINKS, "gone").is_none());
    }

    use super::*;

    #[test]
    fn switching_devices_keeps_the_session_volume_and_leaves_old_errors_behind() {
        let level = Volume::default();
        level.set(0.25);
        let mut output = CpalOutput::with_device("phones").with_volume(level.clone());
        let previous = output.failed.clone();
        assert!(!output.select_output(Some("phones")));
        assert!(output.select_output(None));
        output.close();
        *previous.lock() = Some("old stream".into());
        assert!(output.failed().is_none());
        assert_eq!(output.wanted, None);
        assert_eq!(output.volume().get(), 0.25);
        assert!(output.select_output(Some("dac")));
        assert_eq!(output.wanted.as_deref(), Some("dac"));
        level.set(0.5);
        assert_eq!(output.volume().get(), 0.5);
    }

    #[test]
    fn a_device_without_the_rate_plays_at_its_own() {
        use cpal::SupportedBufferSize::Unknown;
        let ranges = [
            SupportedStreamConfigRange::new(2, 48_000, 48_000, Unknown, SampleFormat::I32),
            SupportedStreamConfigRange::new(2, 48_000, 48_000, Unknown, SampleFormat::I16),
        ];
        assert_eq!(choose(&ranges, 44_100, 2), None);
        let own = SupportedStreamConfig::new(2, 48_000, Unknown, SampleFormat::I32);
        assert_eq!(own_config(&ranges, own), Ok(SupportedStreamConfig::new(2, 48_000, Unknown, SampleFormat::I16)));
        assert!(own_config(&ranges[..1], own).is_err(), "only I32");
    }

    /// Where the system converts every rate (Windows), a song plays at the device's own rate, resampled by
    /// nori; elsewhere at its own where the device takes it.
    #[test]
    fn where_the_system_converts_the_device_plays_at_its_own_rate() {
        use cpal::SupportedBufferSize::Unknown;
        let ranges: Vec<_> = [44_100, 48_000, 192_000].map(|rate| SupportedStreamConfigRange::new(2, rate, rate, Unknown, SampleFormat::F32)).into();
        let own = || Ok(SupportedStreamConfig::new(2, 192_000, Unknown, SampleFormat::F32));
        let song = OutputFormat { rate: 44_100, channels: 2, bits: 0 };
        let rate = |converts| config(&ranges, song, converts, own).map(|c| c.sample_rate());
        assert_eq!(rate(true), Ok(192_000));
        assert_eq!(rate(false), Ok(44_100));
    }

    /// An interface that takes only eight channels (an SSL 12) is fed stereo on its first two: the eight
    /// filled from a stereo ring played a song four times too fast (#453).
    #[test]
    fn a_device_of_many_channels_plays_stereo_on_its_first_two() {
        use cpal::SupportedBufferSize::Unknown;
        let ranges = [44_100, 48_000].map(|rate| SupportedStreamConfigRange::new(8, rate, rate, Unknown, SampleFormat::F32));
        let own = || Ok(SupportedStreamConfig::new(8, 48_000, Unknown, SampleFormat::F32));
        let opened = config(&ranges, OutputFormat { rate: 44_100, channels: 2, bits: 0 }, false, own).unwrap();
        assert_eq!((opened.channels(), opened.sample_rate()), (8, 48_000));
        assert_eq!([(1, 8), (2, 8), (1, 2), (2, 2), (2, 1), (1, 1), (6, 8), (6, 6)].map(|(want, device)| fed_channels(want, device)), [2, 2, 2, 2, 1, 1, 8, 6]);
        // Two frames of eight: the engine filled the first four samples.
        let mut data = [1, 2, 3, 4, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9];
        spread(&mut data, 2, 8);
        assert_eq!(data, [1, 2, 0, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0, 0, 0, 0]);
        let mut three = [1, 2, 3, 4, 5, 6, 9, 9, 9];
        spread(&mut three, 2, 3);
        assert_eq!(three, [1, 2, 0, 3, 4, 0, 5, 6, 0]);
    }

    #[test]
    fn wasapi_keeps_a_buffer_without_a_device_period() {
        assert_eq!(buffer_size(48_000, None, true), BufferSize::Fixed(4_800));
        assert_eq!(buffer_size(192_000, None, true), BufferSize::Fixed(19_200));
        assert_eq!(buffer_size(48_000, None, false), BufferSize::Default);
    }

    #[test]
    fn wasapi_device_period_does_not_cap_the_playback_buffer() {
        let period = Some((480, 480));
        assert_eq!(buffer_size(48_000, period, true), BufferSize::Fixed(4_800));
        assert_eq!(buffer_size(48_000, period, false), BufferSize::Fixed(480));
        assert_eq!(buffer_size(48_000, Some((240, 960)), true), BufferSize::Fixed(960));
    }

    #[test]
    fn a_dead_stream_wakes_the_engine() {
        let failed = Mutex::new(None);
        for (wasapi, kind, stops) in [
            (false, ErrorKind::DeviceChanged, true),
            (false, ErrorKind::DeviceNotAvailable, true),
            (false, ErrorKind::HostUnavailable, true),
            (false, ErrorKind::DeviceBusy, false),
            (false, ErrorKind::StreamInvalidated, true),
            (false, ErrorKind::BackendError, false),
            (true, ErrorKind::BackendError, true),
            (true, ErrorKind::DeviceBusy, true),
        ] {
            let mut woke = false;
            stream_failed(wasapi, kind, 1, "gone".into(), &failed, || woke = true);
            assert_eq!((failed.lock().take().is_some(), woke), (stops, stops), "{kind:?}, WASAPI: {wasapi}");
        }
    }

    /// Underruns with music between them never stop it, however many.
    #[test]
    fn a_stream_that_only_fails_stops() {
        let failed = Mutex::new(None);
        let mut errors = Errors::default();
        let mut woken = 0;
        for pulls in 1..200 {
            assert_eq!(errors.another(pulls), 1, "music between underruns breaks the streak");
        }
        // One more pull just before the stream would stop buys it another full streak.
        for count in 2..50 {
            assert_eq!(errors.another(199), count);
        }
        for count in 1..=200 {
            let streak = errors.another(200);
            assert_eq!(streak, count);
            // Each notice goes to stderr. Check the first, the last recoverable one and every error from then on.
            if count == 1 || count >= 49 {
                stream_failed(false, ErrorKind::Xrun, streak, "underrun".into(), &failed, || woken += 1);
                assert_eq!(failed.lock().take().as_deref(), (count == 50).then_some("underrun"), "underrun {count}");
                assert_eq!(woken, u32::from(count >= 50), "underrun {count}");
            }
        }
    }
}
