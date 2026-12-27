//! Plays to one named output of the sound server, through the ALSA plugin the default output uses too.
//! cpal opens only what ALSA lists, which has no such outputs. The route is described here and not by the
//! plugin's own `pulse:` or `pipewire:` name, which a Flatpak runtime does not define.
//!
//! One thread owns the PCM and sleeps in `poll` until a period is due, or, paused, until it is told.

use std::ffi::{c_int, CStr, CString};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use alsa_sys::*;
use cpal::ErrorKind;
use nori_engine::OutputFormat;

/// The sound server's plugins, in the order to try them. PipeWire's own saves a hop, and only its server
/// knows the names; a PipeWire that only carries video beside a PulseAudio does not.
fn plugins(pipewire: bool) -> &'static [&'static str] {
    if pipewire { &["type pipewire playback_node", "type pulse device"] } else { &["type pulse device"] }
}

fn check(code: impl Into<i64>) -> Result<i64, Failure> {
    let code = code.into();
    if code < 0 { Err(Failure(code as c_int)) } else { Ok(code) }
}

/// An ALSA error code, negative.
#[derive(Debug, Clone, Copy)]
struct Failure(c_int);

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        // SAFETY: snd_strerror gives a static string for any code.
        f.write_str(&unsafe { CStr::from_ptr(snd_strerror(self.0)) }.to_string_lossy())
    }
}

/// An open PCM and how it was set up.
pub(crate) struct Pcm {
    raw: *mut snd_pcm_t,
    pub format: OutputFormat,
    period: usize,
    can_pause: bool,
}

// SAFETY: the PCM is used by one thread at a time: moved into the writer's, and never shared.
unsafe impl Send for Pcm {}

impl Drop for Pcm {
    fn drop(&mut self) {
        // SAFETY: `raw` came from an open and is closed once.
        unsafe { snd_pcm_close(self.raw) };
    }
}

impl Pcm {
    /// Opens the server's output `sink` for `want`, or as near as it gives.
    pub fn open(sink: &str, pipewire: bool, want: OutputFormat, period_ms: u32) -> Result<Pcm, String> {
        if sink.contains(['"', '\\', '\n']) {
            return Err(format!("unusable output name {sink}"));
        }
        let mut last = String::new();
        for plugin in plugins(pipewire) {
            match route(&format!("pcm.nori {{ {plugin} \"{sink}\" }}")).and_then(|raw| set_up(raw, want, period_ms)) {
                Ok(pcm) => return Ok(pcm),
                Err(e) => last = e.to_string(),
            }
        }
        Err(last)
    }

    fn state(&self) -> snd_pcm_state_t {
        // SAFETY: `raw` is open.
        unsafe { snd_pcm_state(self.raw) }
    }
}

/// Opens the PCM `nori` of `config` without blocking.
fn route(config: &str) -> Result<*mut snd_pcm_t, Failure> {
    let config = CString::new(config).map_err(|_| Failure(-libc::EINVAL))?;
    let (mut tree, mut raw) = (null_mut(), null_mut());
    // SAFETY: the string outlives the calls; the tree is only needed while opening and is freed once.
    unsafe {
        check(snd_config_load_string(&mut tree, config.as_ptr(), 0))?;
        let opened = check(snd_pcm_open_lconf(&mut raw, c"nori".as_ptr(), SND_PCM_STREAM_PLAYBACK, SND_PCM_NONBLOCK, tree));
        snd_config_delete(tree);
        opened?;
    }
    Ok(raw)
}

/// Two periods of `period_ms`, each written when there is room for it: what the default output keeps.
fn set_up(raw: *mut snd_pcm_t, want: OutputFormat, period_ms: u32) -> Result<Pcm, Failure> {
    // Closes the PCM on every way out.
    let mut pcm = Pcm { raw, format: want, period: 0, can_pause: false };
    let (mut rate, mut channels) = (want.rate, want.channels as u32);
    let mut period = (want.rate * period_ms / 1000) as snd_pcm_uframes_t;
    let mut buffer = period * 2;
    let mut hw = null_mut();
    // SAFETY: `raw` is open, and both parameter blocks are allocated before use and freed once.
    unsafe {
        check(snd_pcm_hw_params_malloc(&mut hw))?;
        let set = (|| {
            check(snd_pcm_hw_params_any(raw, hw))?;
            check(snd_pcm_hw_params_set_access(raw, hw, SND_PCM_ACCESS_RW_INTERLEAVED))?;
            check(snd_pcm_hw_params_set_format(raw, hw, SND_PCM_FORMAT_FLOAT))?;
            check(snd_pcm_hw_params_set_channels_near(raw, hw, &mut channels))?;
            check(snd_pcm_hw_params_set_rate_near(raw, hw, &mut rate, null_mut()))?;
            check(snd_pcm_hw_params_set_period_size_near(raw, hw, &mut period, null_mut()))?;
            check(snd_pcm_hw_params_set_buffer_size_near(raw, hw, &mut buffer))?;
            check(snd_pcm_hw_params(raw, hw))?;
            check(snd_pcm_hw_params_get_period_size(hw, &mut period, null_mut()))?;
            check(snd_pcm_hw_params_get_buffer_size(hw, &mut buffer))?;
            pcm.can_pause = snd_pcm_hw_params_can_pause(hw) == 1;
            Ok(())
        })();
        snd_pcm_hw_params_free(hw);
        set?;
        let mut sw = null_mut();
        check(snd_pcm_sw_params_malloc(&mut sw))?;
        let set = (|| {
            check(snd_pcm_sw_params_current(raw, sw))?;
            check(snd_pcm_sw_params_set_avail_min(raw, sw, period))?;
            // The first period starts it.
            check(snd_pcm_sw_params_set_start_threshold(raw, sw, period))?;
            check(snd_pcm_sw_params(raw, sw))
        })();
        snd_pcm_sw_params_free(sw);
        set?;
    }
    pcm.format = OutputFormat { rate, channels: channels as usize, bits: want.bits };
    pcm.period = period as usize;
    Ok(pcm)
}

#[derive(Default)]
struct Wanted {
    playing: AtomicBool,
    closing: AtomicBool,
}

/// A stream being played by its own thread, paused until [`Stream::play`]. Dropped, it stops.
pub(crate) struct Stream {
    wanted: Arc<Wanted>,
    bell: UnixStream,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Stream {
    /// `fill` writes a period, told how long until its first frame is heard, µs. `failed` hears of an
    /// error and says whether to go on.
    pub fn start(pcm: Pcm, fill: impl FnMut(&mut [f32], u64) + Send + 'static, failed: impl FnMut(ErrorKind, String) -> bool + Send + 'static) -> Result<Stream, String> {
        let (bell, heard) = UnixStream::pair().map_err(|e| e.to_string())?;
        // A second ring before the first is heard adds nothing.
        bell.set_nonblocking(true).and_then(|_| heard.set_nonblocking(true)).map_err(|e| e.to_string())?;
        let wanted = Arc::new(Wanted::default());
        let told = wanted.clone();
        let thread = std::thread::Builder::new().name("nori-sink".into()).spawn(move || Writer { pcm, wanted: told, heard }.run(fill, failed)).map_err(|e| e.to_string())?;
        Ok(Stream { wanted, bell, thread: Some(thread) })
    }

    fn ring(&self) {
        let _ = (&self.bell).write(&[1]);
    }

    pub fn play(&self) {
        self.wanted.playing.store(true, Ordering::Release);
        self.ring();
    }

    pub fn pause(&self) {
        self.wanted.playing.store(false, Ordering::Release);
        self.ring();
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.wanted.closing.store(true, Ordering::Release);
        self.ring();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Writer {
    pcm: Pcm,
    wanted: Arc<Wanted>,
    heard: UnixStream,
}

impl Writer {
    fn run(mut self, mut fill: impl FnMut(&mut [f32], u64), mut failed: impl FnMut(ErrorKind, String) -> bool) {
        let channels = self.pcm.format.channels;
        let mut samples = vec![0.0f32; self.pcm.period * channels];
        // SAFETY: the PCM is open and set up; `fds` has room for the count it gives.
        let count = unsafe { snd_pcm_poll_descriptors_count(self.pcm.raw) }.max(0) as usize;
        let mut fds = vec![libc::pollfd { fd: self.heard.as_raw_fd(), events: libc::POLLIN, revents: 0 }; 1 + count];
        // SAFETY: as above.
        unsafe { snd_pcm_poll_descriptors(self.pcm.raw, fds[1..].as_mut_ptr().cast(), count as _) };
        let mut playing = false;
        loop {
            let watched = if playing { fds.len() } else { 1 };
            // SAFETY: `watched` descriptors are in `fds`.
            if unsafe { libc::poll(fds.as_mut_ptr(), watched as _, -1) } < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted || failed(ErrorKind::Other, e.to_string()) {
                    continue;
                }
                return;
            }
            if fds[0].revents != 0 {
                while (&self.heard).read(&mut [0; 16]).is_ok_and(|n| n == 16) {}
                if self.wanted.closing.load(Ordering::Acquire) {
                    return;
                }
                let want = self.wanted.playing.load(Ordering::Acquire);
                if want != playing {
                    playing = want;
                    self.hold(!playing);
                }
                continue;
            }
            let mut events = 0;
            // SAFETY: the same descriptors `poll` just filled.
            unsafe { snd_pcm_poll_descriptors_revents(self.pcm.raw, fds[1..].as_mut_ptr().cast(), count as _, &mut events) };
            if events as i32 & (libc::POLLHUP | libc::POLLNVAL) as i32 != 0 || self.pcm.state() == SND_PCM_STATE_DISCONNECTED {
                failed(ErrorKind::DeviceNotAvailable, "the output went away".into());
                return;
            }
            if events == 0 {
                continue;
            }
            if let Err(e) = self.write_period(&mut samples, &mut fill) {
                // An underrun: set up again, it starts with the next period.
                // SAFETY: the PCM is open.
                let recovered = check(unsafe { snd_pcm_recover(self.pcm.raw, e.0, 1) }).is_ok();
                if !(recovered && e.0 == -libc::EPIPE) && !failed(ErrorKind::Other, e.to_string()) {
                    return;
                }
            }
        }
    }

    /// Pauses with what the device holds kept, where it can; else it plays out and starts again.
    fn hold(&mut self, on: bool) {
        // SAFETY: the PCM is open.
        unsafe {
            match (on, self.pcm.state()) {
                (true, SND_PCM_STATE_RUNNING) if self.pcm.can_pause => _ = snd_pcm_pause(self.pcm.raw, 1),
                (false, SND_PCM_STATE_PAUSED) => _ = snd_pcm_pause(self.pcm.raw, 0),
                _ => {}
            }
        }
    }

    fn write_period(&mut self, samples: &mut [f32], fill: &mut impl FnMut(&mut [f32], u64)) -> Result<(), Failure> {
        let (mut room, mut held) = (0, 0);
        // SAFETY: the PCM is open.
        check(unsafe { snd_pcm_avail_delay(self.pcm.raw, &mut room, &mut held) })?;
        if room < self.pcm.period as snd_pcm_sframes_t {
            return Ok(());
        }
        fill(samples, held.max(0) as u64 * 1_000_000 / self.pcm.format.rate as u64);
        let channels = self.pcm.format.channels;
        let mut left = &samples[..];
        while !left.is_empty() {
            // SAFETY: `left` holds that many interleaved frames in the format set.
            let wrote = check(unsafe { snd_pcm_writei(self.pcm.raw, left.as_ptr().cast(), (left.len() / channels) as _) })?;
            left = &left[wrote as usize * channels..];
        }
        Ok(())
    }
}
