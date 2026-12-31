//! `nori-cli --script`: a non-interactive player for scripts and renders. Logs in, searches, queues
//! and plays through the core and nori-engine.
//!
//! ```text
//! nori-cli --script --url http://localhost:4533 --user admin --password admin --play "noise" --crossfade 6
//! nori-cli --script ... --search "noise" --songs 2 --start 570 --crossfade 6 --mix-albums --wav out.wav
//! nori-cli --script --provider dev.example.music --play "daft punk" --songs 1 --wav out.wav
//! nori-cli --script --provider dev.example.music --sign-in cookies.txt --home
//! nori-cli --script --data ~/.local/share/nori ... --radio "roygbiv"
//! ```
//!
//! Without `--wav` it plays on the sound card and reads commands from stdin (see `HELP`). With `--wav`
//! it renders the queue to a file and exits at the end.

use std::io::BufRead;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nori_core::cache_policy::{Page, Read};
use nori_host::desktop::Root;
use nori_core::client::{Client, NetProfile};
use nori_core::overrides::Layer;
use nori_core::settings::{AutoMixMode, GainMode, SavedServer, ServerKind, StoredPrefs};
use nori_core::settings_store::{APPLY_AUDIO, APPLY_GAIN, REPLAN, SOUND};
use nori_core::{Core, Song};
use nori_engine::core::{resolving, settings, Analyses, CoreApp, CoreLibrary, CoreQueue, Downloader, Measurer};
use nori_engine::{AudioOutput, Config, Engine, Event, State, Store, WavOutput};
use nori_http::Http;
use nori_output_cpal::CpalOutput;

use crate::backend::{block_on, Audio};
use crate::text::clock;

const HELP: &str = "play, pause, next, prev, seek <s>, crossfade <s>|off, automix off|dj, gain off|track|album|auto, pos, positions on|off, set <name> <value>, tuning on|off, band <i> <dB>, search <q>, queue, quit";

struct Args {
    /// The kind of profile: a server's unless another is named.
    kind: ServerKind,
    /// A file of what the profile's account signs in with (a browser session's cookies).
    sign_in: Option<PathBuf>,
    /// Print the source's own Home's shelves.
    home: bool,
    url: String,
    user: String,
    password: String,
    data: PathBuf,
    search: Option<String>,
    /// Print the radio of the first song this finds, as autoplay draws it.
    radio: Option<String>,
    songs: usize,
    start_s: f64,
    crossfade: Option<i32>,
    automix: AutoMixMode,
    /// Crossfade within an album played in order too (by default albums stay gapless).
    mix_albums: bool,
    replay_gain: Option<GainMode>,
    /// Float output to the device or file.
    hi_res: bool,
    /// Download the songs found before playing them.
    download: bool,
    /// No login and no audio requests; the queue is the downloaded songs.
    offline: bool,
    mpris: bool,
    wav: Option<PathBuf>,
    pace: f64,
    device: Option<String>,
}

fn usage() -> ! {
    eprintln!(
        "usage: nori-cli --script [--provider KIND] --url URL --user USER --password PASSWORD [--search|--play QUERY] [--songs N] [--start SECONDS]\n\
         \x20               [--crossfade SECONDS] [--automix off|dj] [--mix-albums] [--replay-gain off|track|album|auto] [--hi-res]\n\
         \x20               [--download] [--offline] [--mpris]\n\
         \x20               [--wav OUT.wav [--pace X]] [--device NAME] [--devices]\n\
         \x20      nori-cli --script --provider KIND [the same, without the server] [--sign-in FILE] [--home]\n\
         \x20               [--data DIR] [--install-plugin FILE]\n\
         \x20      nori-cli --script [the server or provider] --data DIR --radio QUERY\n\
         The url, user and password may also come from NORI_URL, NORI_USER and NORI_PASSWORD.\n\
         KIND is subsonic (default), jellyfin, or a plugin’s id. --install-plugin installs (or\n\
         updates) a .noriplugin package or plugin folder into DIR and turns it on first. --radio prints the\n\
         radio of the first song QUERY finds, drawn from the library index and settings in DIR (a folder\n\
         nori-cli has synced) as autoplay draws it."
    );
    std::process::exit(2)
}

fn auto_mix_mode(v: &str) -> Option<AutoMixMode> {
    match v {
        "off" => Some(AutoMixMode::Off),
        "dj" | "smooth" => Some(AutoMixMode::Dj), // Keep older scripts working.
        _ => None,
    }
}

fn auto_mix_name(mode: AutoMixMode) -> &'static str {
    match mode {
        AutoMixMode::Off => "off",
        AutoMixMode::Dj => "dj",
    }
}

fn gain_mode(v: &str) -> Option<GainMode> {
    [("off", GainMode::Off), ("track", GainMode::Track), ("album", GainMode::Album), ("auto", GainMode::Auto)].into_iter().find(|(n, _)| *n == v).map(|(_, m)| m)
}

fn args(argv: Vec<String>) -> (Args, Root, nori_host::desktop::folder::Opened) {
    let env = |k: &str| std::env::var(k).ok();
    let mut a = Args {
        kind: ServerKind::Subsonic,
        sign_in: None,
        home: false,
        url: env("NORI_URL").unwrap_or_default(),
        user: env("NORI_USER").unwrap_or_default(),
        password: env("NORI_PASSWORD").unwrap_or_default(),
        data: std::env::temp_dir().join("nori-cli"),
        search: None,
        radio: None,
        songs: usize::MAX,
        start_s: 0.0,
        crossfade: None,
        automix: AutoMixMode::Off,
        mix_albums: false,
        replay_gain: None,
        hi_res: false,
        download: false,
        offline: false,
        mpris: false,
        wav: None,
        pace: 16.0,
        device: None,
    };
    let mut install = None;
    let mut it = argv.into_iter();
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| usage());
        match k.as_str() {
            "--provider" => a.kind = ServerKind::from_id(&v()).unwrap_or_else(|| usage()),
            "--sign-in" => a.sign_in = Some(v().into()),
            "--home" => a.home = true,
            "--url" => a.url = v(),
            "--user" => a.user = v(),
            "--password" => a.password = v(),
            "--data" => a.data = v().into(),
            "--install-plugin" => install = Some(PathBuf::from(v())),
            "--search" | "--play" => a.search = Some(v()),
            "--radio" => a.radio = Some(v()),
            "--songs" => a.songs = v().parse().unwrap_or_else(|_| usage()),
            "--start" => a.start_s = v().parse().unwrap_or_else(|_| usage()),
            "--crossfade" => a.crossfade = Some(v().parse().unwrap_or_else(|_| usage())),
            "--automix" => a.automix = auto_mix_mode(&v()).unwrap_or_else(|| usage()),
            "--mix-albums" => a.mix_albums = true,
            "--replay-gain" => a.replay_gain = Some(gain_mode(&v()).unwrap_or_else(|| usage())),
            "--hi-res" => a.hi_res = true,
            "--download" => a.download = true,
            "--offline" => a.offline = true,
            "--mpris" => a.mpris = true,
            "--wav" => a.wav = Some(v().into()),
            "--pace" => a.pace = v().parse().unwrap_or_else(|_| usage()),
            "--device" => a.device = Some(v()),
            "--devices" => {
                for d in CpalOutput::devices() {
                    println!("{d}");
                }
                std::process::exit(0)
            }
            _ => usage(),
        }
    }
    // Held as the full-screen client holds its folder, until the script ends.
    let held = crate::held_or_said(nori_host::desktop::folder::claimed(&a.data, nori_host::desktop::folder::Client::Terminal));
    let root = Root::new(&a.data);
    if let Some(file) = install {
        root.install_plugin(&file).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1)
        });
    }
    if (a.kind == ServerKind::Jellyfin && !a.offline && a.user.trim().is_empty()) || !root.plugins().kinds.server_ready(a.profile()) {
        usage();
    }
    (a, root, held)
}

impl Args {
    /// The profile the options name.
    fn profile(&self) -> SavedServer {
        SavedServer { kind: self.kind.clone(), url: self.url.clone(), user: self.user.clone(), password: self.password.clone(), ..Default::default() }
    }
}

/// The media controls over the script's engine and its songs.
struct Keys {
    core: Arc<Core>,
    engine: Arc<Engine>,
    songs: Arc<Mutex<Vec<Song>>>,
}

impl nori_mpris::Controls for Keys {
    fn play(&self) {
        self.engine.play();
    }
    fn pause(&self) {
        self.engine.pause();
    }
    fn toggle(&self) {
        self.engine.toggle();
    }
    fn next(&self) {
        self.engine.next();
    }
    fn previous(&self) {
        self.engine.previous();
    }
    fn seek(&self, ms: i64) {
        self.engine.seek(ms);
    }
    fn park_next(&self, shown: &nori_mpris::Now) {
        if let Some(next) = self.core.session.next_after(shown.index, shown.queue) {
            self.engine.skip_to(next, 0);
        }
    }
    fn now(&self) -> nori_mpris::Now {
        let s = self.engine.status();
        let song = s.index.and_then(|i| self.songs.lock().unwrap_or_else(|e| e.into_inner()).get(i).cloned()).unwrap_or_default();
        nori_mpris::Now {
            playing: s.state == State::Playing,
            loaded: s.state == State::Paused,
            index: s.index,
            queue: self.core.session.playlist(|p| p.list_rev()),
            title: song.title,
            artist: song.artist,
            album: song.album,
            length_ms: song.duration as i64 * 1000,
            position_ms: s.position_now(),
            starred: song.starred,
            art: None,
            art_file: None,
        }
    }
}

struct Cli {
    core: Arc<Core>,
    client: Arc<Client>,
    prefs: StoredPrefs,
    engine: Arc<Engine>,
    /// The queue as last set, shared with the event printer and MPRIS for titles.
    songs: Arc<Mutex<Vec<Song>>>,
    downloader: Arc<Downloader>,
}

/// The library songs `query` finds on the server.
fn search(client: &Client, query: &str) -> Result<Vec<Song>, String> {
    let read = Read::Search { query: query.into(), songs: 50, albums: 0, artists: 0 };
    let songs = match block_on(client.read_now(read)).map_err(|e| e.to_string())? {
        Page::Found { v } => v.songs,
        _ => Vec::new(),
    };
    // Provider songs (octo-fiesta) are downloaded by the server when requested: never queued from a search.
    Ok(songs.into_iter().filter(|s| !s.is_provider()).collect())
}

/// Prints the radio of the first song `query` finds: what "Start radio" plays, drawn as autoplay draws.
fn print_radio(client: &Client, core: &Core, query: &str) {
    let seed = match search(client, query) {
        Ok(found) => found.into_iter().next(),
        Err(e) => return println!("search failed: {e}"),
    };
    let Some(seed) = seed else { return println!("nothing found") };
    println!("index: {} songs", core.index_size().map_or(0, |s| s.songs));
    match block_on(client.radio(seed.id)) {
        Ok(songs) => print_songs(&songs),
        Err(e) => println!("radio failed: {e}"),
    }
}

impl Cli {
    fn search(&self, query: &str) -> Result<Vec<Song>, String> {
        search(&self.client, query)
    }

    fn queue(&mut self, songs: Vec<Song>, start_ms: i64) {
        self.core.session.register(songs.clone());
        self.core.session.set(songs.iter().map(nori_core::Keyed::key).collect(), Some(0), false, None);
        *self.songs.lock().unwrap_or_else(|e| e.into_inner()) = songs;
        self.engine.queue_changed();
        self.engine.play_at(0, start_ms);
    }

    fn download(&self, songs: &[Song]) {
        match self.core.download_queue(songs.to_vec()) {
            Ok(q) => {
                println!("downloading {} ({} asked again)", q.fresh.len(), q.again.len());
                self.downloader.start_queued(nori_core::transfers::DOWNLOADS_AT_ONCE, &q, nori_engine::core::MobileData::Unapproved);
            }
            Err(e) => println!("download failed: {e}"),
        }
    }

    /// The stored settings; a device's own sound may have been loaded since the last put.
    fn kept(&self) -> StoredPrefs {
        self.core.session.settings.current().unwrap_or_else(|| self.prefs.clone())
    }

    fn put(&mut self, prefs: StoredPrefs) {
        self.apply(self.core.session.settings.put(prefs));
    }

    /// Reloads the stored settings and applies `effect` to the engine.
    fn apply(&mut self, effect: u32) {
        self.prefs = self.kept();
        if effect & (APPLY_AUDIO | SOUND) != 0 {
            self.engine.set_settings(settings(&self.prefs, Layer::default()));
        }
        if effect & APPLY_GAIN != 0 {
            self.engine.gain_changed();
        }
        if effect & REPLAN != 0 {
            self.engine.replan();
        }
    }
}

fn title(songs: &[Song], index: usize) -> String {
    songs.get(index).map_or_else(|| format!("#{index}"), |s| format!("{} - {} ({})", s.artist, s.title, nori_core::numbers::clock(s.duration as i64, false)))
}

fn print_songs(songs: &[Song]) {
    for i in 0..songs.len() {
        println!("  {i}: {}", title(songs, i));
    }
}

pub fn main(argv: Vec<String>) {
    let (a, root, _held) = args(argv);
    let db = a.data.join("nori.db").to_string_lossy().into_owned();
    let core = Core::new(db.clone(), "cli".into(), root.app.clone()).unwrap_or_else(|e| panic!("the database: {e}"));
    let http = Http::new();
    let kinds = root.plugins().kinds.clone();
    kinds.set_transport(http.clone());
    core.use_kinds(kinds.clone());
    let profile = match a.offline {
        true => a.profile(),
        false => block_on(kinds.check_profile(http.clone(), a.profile())).unwrap_or_else(|e| {
            eprintln!("login failed: {e}");
            std::process::exit(1)
        }),
    };
    core.configure_profile(profile).unwrap_or_else(|e| panic!("the server: {e}"));
    let client = Client::new(core.clone(), http.clone(), Default::default());
    client.set_profile(NetProfile { url: a.url.clone(), ..Default::default() });
    if let Some(path) = &a.sign_in {
        let answer = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        println!("{}", crate::text::sign_in(&crate::text::provider_of(&kinds, &a.kind).name, &block_on(client.sign_in(answer))));
    }
    if a.home {
        match block_on(client.read_now(Read::HomeFeed)) {
            Ok(Page::Feed { v }) => v.iter().for_each(|f| println!("{}", crate::text::feed_shelf(f))),
            Ok(_) => {}
            Err(e) => println!("home failed: {e}"),
        }
    }
    if (a.sign_in.is_some() || a.home) && a.search.is_none() && a.radio.is_none() {
        return;
    }
    let mut prefs = root.app.settings.open(&db).unwrap_or_else(|e| panic!("the settings: {e}"));
    if let Some(query) = &a.radio {
        return print_radio(&client, &core, query);
    }
    prefs.crossfade_sec = a.crossfade.unwrap_or(prefs.crossfade_sec);
    prefs.auto_mix = a.automix;
    prefs.crossfade_keep_albums = !a.mix_albums;
    prefs.replay_gain = a.replay_gain.unwrap_or(prefs.replay_gain);
    prefs.hi_res = a.hi_res;
    root.app.settings.put(prefs.clone());

    let output: Box<dyn AudioOutput> = match (&a.wav, &a.device) {
        (Some(path), _) if a.hi_res => Box::new(WavOutput::new(path, a.pace).in_float()),
        (Some(path), _) => Box::new(WavOutput::new(path, a.pace)),
        (None, Some(name)) => Box::new(CpalOutput::with_device(name)),
        (None, None) => Box::new(CpalOutput::new()),
    };
    let (tx, events): (_, Receiver<Event>) = channel();
    let store = Store::open_for(nori_host::music_dir(&a.data), root.app.settings.clone()).unwrap_or_else(|e| panic!("the music directory: {e}"));
    let audio = Arc::new(Audio::new(http.clone(), a.offline));
    let bytes = resolving(&client, audio.clone());
    let analyses = Analyses::of(client.clone());
    let downloader = Downloader::new(client.clone(), bytes.clone(), store.clone(), analyses.clone());
    let app = CoreApp::new(core.session.clone(), analyses.clone()).measuring(Measurer::new(analyses.clone(), store.clone())).per_device(core.clone());
    let library = CoreLibrary { client: client.clone(), bytes, store: Some(store), analyses };
    let engine = Engine::start(library, app, CoreQueue(core.session.clone()), output, None, Config { memory_mb: 256, settings: settings(&prefs, Layer::default()), ..Config::default() }, move |e| {
        let _ = tx.send(e);
    });
    let mut cli = Cli { core, client, prefs, engine: Arc::new(engine), songs: Arc::default(), downloader };
    let how = if a.offline { "offline" } else { "logged in" };
    let to = if a.url.is_empty() { crate::text::provider_of(&kinds, &a.kind).name } else { format!("{} as {}", a.url, a.user) };
    println!("{how} to {to}; crossfade {} s, AutoMix {}", cli.prefs.crossfade_sec, auto_mix_name(cli.prefs.auto_mix));

    let found = match (&a.search, a.offline) {
        (_, true) => Ok(cli.core.downloads(true).unwrap_or_default()),
        (Some(q), false) => cli.search(q),
        (None, false) => Ok(Vec::new()),
    };
    match found {
        Ok(found) if !found.is_empty() => {
            let found: Vec<Song> = found.into_iter().take(a.songs).collect();
            print_songs(&found);
            if a.download {
                cli.download(&found);
                cli.downloader.wait();
            }
            cli.queue(found, (a.start_s * 1000.0) as i64);
        }
        Ok(_) if a.search.is_some() || a.offline => {
            println!("nothing found");
            cli.engine.stop();
            return;
        }
        Ok(_) => {}
        Err(e) => println!("search failed: {e}"),
    }

    let songs = cli.songs.clone();
    let title_at = move |i: usize| title(&songs.lock().unwrap_or_else(|e| e.into_inner()), i);
    if a.wav.is_some() {
        // Render: follow the engine to the end of the queue.
        loop {
            match events.recv_timeout(Duration::from_secs(600)) {
                Ok(Event::Song { index, .. }) => println!("now: {}", title_at(index)),
                Ok(Event::Error { id, kind, .. }) => println!("error: {} {}", id.map(|k| k.to_string()).unwrap_or_default(), crate::text::playback_error(kind)),
                Ok(Event::State(State::Ended)) => break,
                Ok(Event::State(State::Idle)) if cli.songs.lock().unwrap_or_else(|e| e.into_inner()).is_empty() => break,
                Ok(_) => {}
                Err(_) => {
                    println!("timed out");
                    break;
                }
            }
        }
        let s = cli.engine.status();
        println!("ended; underruns {}; audio requests {}", s.underruns, audio.requests.load(Ordering::Relaxed));
        cli.engine.stop();
        return;
    }

    let mpris = a.mpris.then(|| {
        let songs = cli.songs.clone();
        let controls = Arc::new(Keys { core: cli.core.clone(), engine: cli.engine.clone(), songs });
        let m = nori_mpris::Mpris::start("").map_err(|e| println!("no media controls: {e}")).ok()?;
        m.serve(Some(controls));
        Some(m)
    });
    let mpris = mpris.flatten();
    let shown = title_at.clone();
    std::thread::spawn(move || {
        for e in events {
            if matches!(e, Event::Song { .. } | Event::State(_)) {
                if let Some(m) = &mpris {
                    m.changed();
                }
            }
            match e {
                Event::Song { index, .. } => println!("now: {}", shown(index)),
                Event::State(s) => println!("{s:?}"),
                Event::Position { index, ms, .. } => println!("  {} at {}", shown(index), clock(ms)),
                Event::Error { id, kind, .. } => println!("error: {} {}", id.map(|k| k.to_string()).unwrap_or_default(), crate::text::playback_error(kind)),
                Event::Output { name } => println!("output: {name}"),
                Event::Stopped { .. } => println!("stopped"),
                Event::Buffering(on) => println!("{}", if on { "buffering" } else { "playing again" }),
                Event::Looped { index, .. } => println!("again: {}", shown(index)),
                Event::Title(t) => println!("on air: {}", t.title),
                // No offline bridge here: the error rules stop playback.
                Event::Bridge { .. } => println!("stopped: the network is gone"),
                Event::Waiting(on) => println!("{}", if on { "waiting for the network" } else { "trying again" }),
                Event::Mixing(on) => println!("{}", if on { "mixing" } else { "mixed" }),
                Event::Mixes { out: Some(m), .. } => println!("  mixes out at {} for {} ms", clock(m.start_ms), m.length_ms),
                Event::Mixes { .. } => {}
                Event::Placed { index, ms } => println!("  {} at {} (another path)", shown(index), clock(ms)),
                Event::Awake(_) | Event::Following(_) | Event::OutputPlaying { .. } | Event::Left { .. } | Event::LongPause | Event::Focus { .. } => {}
            }
        }
    });
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let (cmd, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        match cmd {
            "play" => {
                cli.engine.play();
            }
            "pause" => cli.engine.pause(),
            "p" | "toggle" => cli.engine.toggle(),
            "next" | "n" => {
                cli.engine.next();
            }
            "prev" | "previous" => {
                cli.engine.previous();
            }
            "seek" => match rest.parse::<f64>() {
                Ok(s) => cli.engine.seek((s * 1000.0) as i64),
                Err(_) => println!("seek <seconds>"),
            },
            "crossfade" => {
                let secs = if rest == "off" { 0 } else { rest.parse().unwrap_or(6) };
                cli.put(StoredPrefs { crossfade_sec: secs, ..cli.kept() });
                println!("crossfade {secs} s");
            }
            "gain" => match gain_mode(rest) {
                Some(m) => {
                    cli.put(StoredPrefs { replay_gain: m, ..cli.kept() });
                    println!("ReplayGain {rest}");
                }
                None => println!("gain off|track|album|auto"),
            },
            "automix" => match auto_mix_mode(rest) {
                Some(m) => {
                    cli.put(StoredPrefs { auto_mix: m, ..cli.kept() });
                    println!("AutoMix {}", auto_mix_name(cli.prefs.auto_mix));
                }
                None => println!("automix off|dj"),
            },
            "pos" => {
                let s = cli.engine.status();
                let name = s.index.map_or_else(|| "nothing".into(), &title_at);
                println!("{:?}: {} at {}{}; underruns {}", s.state, name, clock(s.position_now()), if s.mixing { " (mixing)" } else { "" }, s.underruns);
            }
            // Any setting by name, as the settings screen sets it: `set eq true`.
            "set" => {
                let (name, value) = rest.split_once(' ').unwrap_or((rest, ""));
                match cli.core.session.settings.edit_by_name(name, value) {
                    Some(c) => {
                        cli.apply(c.effect);
                        if c.server {
                            if let Some(s) = c.prefs.active_server() {
                                cli.client.set_profile(nori_host::net(s));
                            }
                        }
                        println!("{name} = {value}");
                    }
                    None => println!("{name}: not a setting"),
                }
            }
            // The equalizer screen's low-latency buffer.
            "tuning" => cli.engine.set_shallow(rest != "off"),
            "band" => {
                let mut it = rest.split_whitespace();
                let (Some(Ok(i)), Some(Ok(db))) = (it.next().map(str::parse::<u32>), it.next().map(str::parse::<f32>)) else {
                    println!("band <index> <dB>");
                    continue;
                };
                let Some(b) = cli.kept().eq_bands.get(i as usize).copied() else {
                    println!("no band {i}");
                    continue;
                };
                if let Some((effect, _)) = cli.core.session.settings.edit_band(i, nori_core::settings::SoundBand { gain_db: db, ..b }) {
                    cli.apply(effect);
                }
            }
            "positions" => cli.engine.position_updates((rest != "off").then(|| Duration::from_secs(1))),
            "search" => match cli.search(rest) {
                Ok(found) if !found.is_empty() => {
                    print_songs(&found);
                    cli.queue(found, 0);
                }
                Ok(_) => println!("nothing found"),
                Err(e) => println!("search failed: {e}"),
            },
            "download" => {
                let songs = cli.songs.lock().unwrap_or_else(|e| e.into_inner()).clone();
                cli.download(&songs);
            }
            "queue" => print_songs(&cli.songs.lock().unwrap_or_else(|e| e.into_inner())),
            "q" | "quit" | "exit" => break,
            "" => {}
            _ => println!("{HELP}"),
        }
    }
    cli.engine.stop();
}

#[test]
fn script_automix_accepts_the_old_name_as_dj() {
    assert_eq!(auto_mix_mode("off"), Some(AutoMixMode::Off));
    assert_eq!(auto_mix_mode("dj"), Some(AutoMixMode::Dj));
    assert_eq!(auto_mix_mode("smooth"), Some(AutoMixMode::Dj));
    assert_eq!(auto_mix_mode("unknown"), None);
}

#[test]
fn a_script_download_leaves_previous_failures_alone() {
    #[derive(Default)]
    struct Refused(Mutex<Vec<String>>);

    impl nori_engine::ByteSource for Refused {
        fn open(&self, url: &str, _: u64) -> Result<nori_engine::Body, nori_engine::OpenError> {
            self.0.lock().unwrap().push(url.to_owned());
            Err(nori_engine::OpenError::Status(404))
        }
    }

    let dir = nori_testdir::TempDir::new("script-download");
    let core = Core::new(String::new(), "cli".into(), Default::default()).unwrap();
    core.configure(nori_core::ServerConfig { url: "http://music.test".into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
    let client = Client::new(core.clone(), Http::new(), Default::default());
    let store = Store::open(dir.join("music"), 1 << 20).unwrap();
    let bytes = Arc::new(Refused::default());
    let analyses = Analyses::of(client.clone());
    let downloader = Downloader::new(client.clone(), bytes.clone(), store.clone(), analyses.clone());
    let app = CoreApp::new(core.session.clone(), analyses.clone());
    let library = CoreLibrary { client: client.clone(), bytes: bytes.clone(), store: Some(store), analyses };
    let output = Box::new(WavOutput::new(dir.join("out.wav"), 1.0));
    let engine = Engine::start(library, app, CoreQueue(core.session.clone()), output, None, Config::default(), |_| {});
    let cli = Cli { core, client, prefs: StoredPrefs::default(), engine: Arc::new(engine), songs: Arc::default(), downloader };
    for id in ["a", "b"] {
        cli.download(&[Song { id: id.into(), duration: 1, ..Default::default() }]);
        cli.downloader.wait();
    }
    cli.engine.stop();
    let requests = bytes.0.lock().unwrap();
    assert_eq!(requests.len(), 2, "submitting b must not retry a");
    assert!(requests[0].contains("id=a") && requests[1].contains("id=b"));
}
