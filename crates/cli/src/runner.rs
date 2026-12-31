//! The event loop: terminal input, engine events and worker results arrive on one channel; the screen
//! is drawn only after something arrived or a timer (`App::next_wake`) fired. Idle, it blocks.

use crate::i18n_gen::tr;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;

use nori_host::desktop::{Opened, Opening, Output, ProfileRemoved, Root};
use std::time::Instant;

use nori_core::remote::wire::Op;
use nori_core::providers::flow::{AddDo, AddEvent, SignInEvent, SignInWhy};
use nori_core::providers::AfterAdding;
use nori_core::remote::JamStart;
use nori_core::settings::{SavedServer, ServerKind};
use nori_host::player::{Playback, QueueShown};
use nori_host::remote::Elsewhere;
use nori_plugins::ItemKind;
use ratatui::crossterm::event::{self, Event as TermEvent};
use ratatui_image::picker::Picker;

use crate::app::{App, Cmd, Now, Panel, View};
use crate::art::{protocol_name, Art, Colors, COVER_PX};
use crate::backend::{block_on, own, Msg, Open, Session};
use crate::Options;

/// Forwards terminal input from a dedicated thread.
fn read_input(tx: Sender<Msg>) {
    let _ = std::thread::Builder::new().name("nori-input".into()).spawn(move || {
        let mut replies = Replies::default();
        loop {
        let msg = match event::read() {
            Ok(TermEvent::Key(k)) if replies.swallows(&k, Instant::now()) => continue,
            Ok(TermEvent::Key(k)) => Msg::Key(k),
            Ok(TermEvent::Mouse(m)) => Msg::Mouse(m, Instant::now()),
            Ok(TermEvent::Paste(p)) => Msg::Paste(p),
            Ok(TermEvent::Resize(..)) => Msg::Resize,
            Ok(TermEvent::FocusGained) => Msg::Focus(true),
            Ok(TermEvent::FocusLost) => Msg::Focus(false),
            Err(_) => return,
        };
        if tx.send(msg).is_err() {
            return;
        }
        }
    });
}

/// Closes nori when its terminal goes and no signal ended it (`nohup`, a shell that ignores SIGHUP).
/// crossterm reads a terminal that is gone without end, so [`read_input`] would never say so and would keep
/// a core busy. The thread sleeps in `poll` for as long as the terminal is there.
#[cfg(unix)]
fn watch_terminal(tx: Sender<Msg>) {
    use std::io::IsTerminal;
    use std::os::fd::AsRawFd;
    // Input that is no terminal has crossterm read /dev/tty.
    let tty = match std::io::stdin().is_terminal() {
        true => None,
        false => match std::fs::File::open("/dev/tty") {
            Ok(tty) => Some(tty),
            Err(_) => return,
        },
    };
    let _ = std::thread::Builder::new().name("nori-tty".into()).spawn(move || {
        if hung_up(tty.as_ref().map_or(0, |t| t.as_raw_fd())) {
            let _ = tx.send(Msg::HungUp);
        }
    });
}

/// Waits until terminal `fd` is gone; false when it can't be waited on.
#[cfg(all(unix, not(target_vendor = "apple")))]
fn hung_up(fd: std::os::fd::RawFd) -> bool {
    loop {
        // No events asked for: only those always told, a hang-up and an error, end the wait.
        let mut waited = libc::pollfd { fd, events: 0, revents: 0 };
        // SAFETY: one valid pollfd for the call.
        let n = unsafe { libc::poll(&mut waited, 1, -1) };
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return n > 0 && waited.revents & libc::POLLNVAL == 0 && waited.revents & (libc::POLLHUP | libc::POLLERR) != 0;
    }
}

/// Waits until terminal `fd` is gone; false when it can't be waited on (/dev/tty). Its `poll` tells of a
/// hang-up only to one that also waits for input, which would be told of every key without end.
#[cfg(target_vendor = "apple")]
fn hung_up(fd: std::os::fd::RawFd) -> bool {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    // SAFETY: a new descriptor, owned here, or -1.
    let queue = match unsafe { libc::kqueue() } {
        -1 => return false,
        queue => unsafe { OwnedFd::from_raw_fd(queue) },
    };
    // Told once of each input that comes (`EV_CLEAR`), which it passes over.
    let mut event = libc::kevent { ident: fd as usize, filter: libc::EVFILT_READ, flags: libc::EV_ADD | libc::EV_CLEAR, fflags: 0, data: 0, udata: std::ptr::null_mut() };
    // SAFETY: one valid event for each call.
    if unsafe { libc::kevent(queue.as_raw_fd(), &event, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
        return false;
    }
    loop {
        let n = unsafe { libc::kevent(queue.as_raw_fd(), std::ptr::null(), 0, &mut event, 1, std::ptr::null()) };
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if n < 1 || event.flags & libc::EV_ERROR != 0 {
            return false;
        }
        if event.flags & libc::EV_EOF != 0 {
            return true;
        }
    }
}

/// Drops terminal query replies that arrive after the query timed out (common over ssh). crossterm reads
/// them (APC `ESC _ … ESC \`, DCS `ESC P … ESC \`, OSC `ESC ] … BEL`) as alt+_ followed by keys that
/// would trigger bindings. A reply is dropped from its opener to its terminator, 300 ms, or 512 keys.
#[derive(Default)]
pub(crate) struct Replies {
    since: Option<(Instant, usize)>,
}

impl Replies {
    /// Whether `k`, read at `at`, belongs to a reply.
    pub(crate) fn swallows(&mut self, k: &ratatui::crossterm::event::KeyEvent, at: Instant) -> bool {
        use ratatui::crossterm::event::{KeyCode, KeyModifiers};
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if let Some((since, n)) = &mut self.since {
            *n += 1;
            let over = at.saturating_duration_since(*since) > std::time::Duration::from_millis(300) || *n > 512;
            let end = (alt && k.code == KeyCode::Char('\\')) || k.code == KeyCode::Char('\x07') || (k.code == KeyCode::Char('g') && k.modifiers.contains(KeyModifiers::CONTROL));
            if end || over {
                self.since = None;
            }
            return !over || end;
        }
        if alt && matches!(k.code, KeyCode::Char('_' | 'P' | ']')) {
            self.since = Some((at, 0));
            return true;
        }
        false
    }
}

/// Graphics query timeout; longer over ssh.
fn query_ms() -> i32 {
    if std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some() {
        2500
    } else {
        1000
    }
}

/// Queries the terminal's graphics protocol and cell size (ratatui-image). Returns whether tmux itself
/// keeps the pictures.
///
/// After a timeout, replies may still come: they are waited for briefly and drained, or they would be
/// read as keys.
///
/// Under tmux, tmux is queried directly when it renders sixel ([`crate::term::tmux_draws_sixel`]):
/// it then keeps and redraws pictures itself. Otherwise pictures pass through and are resent when the
/// pane returns ([`crate::term::tmux_focus_events`]).
fn query_picker() -> (Picker, bool) {
    let t0 = Instant::now();
    let query = || {
        let o = ratatui_image::picker::cap_parser::QueryStdioOptions { timeout_ms: query_ms(), ..Default::default() };
        Picker::from_query_stdio_with_options(o).unwrap_or_else(|_| Picker::halfblocks())
    };
    let tmux_sixel = (crate::term::in_tmux() && crate::term::tmux_draws_sixel())
        .then(|| crate::term::not_tmux(query))
        .filter(|p| p.protocol_type() == ratatui_image::picker::ProtocolType::Sixel);
    let kept_by_tmux = tmux_sixel.is_some();
    let picker = tmux_sixel.unwrap_or_else(query);
    // The query rounds its wait down, so it may give up just before.
    if t0.elapsed().as_millis() as i32 >= query_ms() - 10 {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    while event::poll(std::time::Duration::from_millis(30)).unwrap_or(false) {
        let _ = event::read();
    }
    let by = if kept_by_tmux { " (by tmux)" } else { "" };
    crate::term::debug!("pictures drawn with {:?}{by}, cells {:?} px, in {:?}", picker.protocol_type(), picker.font_size(), t0.elapsed());
    (picker, kept_by_tmux)
}

/// What follows once a profile opening on its own thread is open.
struct OpenThen {
    added: Option<AfterAdding>,
    view: View,
    /// The settings cursor and facts as they were, when the group in use opens again where it was.
    here: Option<(crate::app::Sel, crate::settings_view::Facts)>,
    /// Signed in from the welcome, as a profile of this kind.
    welcomed: Option<nori_core::settings::ServerKind>,
}

/// How long the clock runs over one frame: the whole screen then follows the session again.
const CLOCK_ALONE: std::time::Duration = std::time::Duration::from_secs(10);

struct Runner {
    o: Options,
    root: Arc<Root>,
    tx: Sender<Msg>,
    session: Option<Session>,
    /// The profile in use while its plugin doesn't run here, opened once it does.
    waiting: Option<SavedServer>,
    /// The profile opening on a thread of its own, and what follows once it is open.
    opening: Option<Opening<Msg, OpenThen>>,
    /// The lyrics panel was shown when last told to the session ([`Session::lyrics_view`]).
    lyrics_viewed: bool,
    /// Join a jam is open: sync looks for jams nearby.
    jams_looked: bool,
    /// Media controls for the process; each session drives them while open.
    mpris: Option<Arc<nori_mpris::Mpris>>,
    openings: Arc<nori_host::desktop::Openings<Session>>,
    art: Option<Art>,
    picker: Option<Picker>,
    /// Pending cover requests; dropping a ticket cancels the fetch.
    tickets: Vec<nori_covers::loader::Ticket>,
    /// Id of the audible song last shown.
    heard: Option<nori_core::ItemKey>,
    /// The clock written over the last frame, and when that frame was drawn.
    clock: (crate::term::Clock, Instant),
    /// Rewrite the whole screen, pictures included, at the next draw.
    repaint: bool,
    /// A cover arrived while unfocused: repaint when focus returns.
    unseen_cover: bool,
    /// The Support page is shown.
    supporting: bool,
    /// Whose playback the player shows, as last read: this computer's, the device playing while it is
    /// another one (its controls go there), or a guest's jam.
    playback: Playback,
    /// The queue shown, as last read.
    queue: Option<QueueShown>,
    /// The provider's sign-in page, while it is open.
    #[cfg(feature = "sign-in-window")]
    sign_in_window: Option<nori_sign_in_window::SignInWindow>,
    /// The code sign-in running while the account sheet shows its code, with its number; and how many
    /// have run.
    code: Option<(u32, Arc<nori_core::providers::code::CodeSignIn>)>,
    codes: u32,
    /// The account the account sheet signs in when not the session's own: a group member's whose plugin
    /// asked for its sign-in page (`Handle::sign_in_account`).
    member: Option<nori_host::account::Account>,
    /// Pairing and profile sync; runs nothing unless this computer is paired with sync on.
    sync: Arc<nori_core::sync::Syncing>,
    /// A nori link opened before its profile was: looked up once that is.
    shared_waiting: Option<String>,
    /// A visitor's profile was put in use for the link being looked up.
    visiting: bool,
    /// Install on Your devices is under way.
    installing: bool,
    /// A backup restored here had a pairing, which it doesn't bring: Your devices says so.
    not_restored: bool,
    /// The notice after the update, shown in Your devices this run; asked for once.
    moved_asked: bool,
}

/// The account sheet over `profile`, as its provider has the account, opened by `offer`.
fn offer_sign_in_of(app: &mut App, profile: nori_core::settings::SavedServer, offer: SignInEvent) {
    let Some(ways) = app.settings.own.kinds.providers().into_iter().find(|i| i.kind == profile.kind).map(|i| i.sign_in).filter(|w| !w.is_empty()) else { return };
    let mut flow = nori_core::providers::flow::SignInFlow::default();
    flow.on(offer);
    // Ended or refused, the name the profile keeps is no one signed in.
    let out = matches!(flow.shown, nori_core::providers::flow::SignInShown::Offered { why: SignInWhy::Ended | SignInWhy::Blocked });
    let user = if out { String::new() } else { profile.user };
    app.overlay = Some(crate::app::Overlay::Account { kind: profile.kind, ways, user, pasting: false, text: String::new(), flow, no_window: None });
    app.dirty = true;
}

fn copy(app: &mut App, text: String, copied: &str) {
    use ratatui::crossterm::clipboard::CopyToClipboard;
    let result = ratatui::crossterm::execute!(std::io::stdout(), CopyToClipboard::to_clipboard_from(text));
    app.say(if result.is_ok() { crate::i18n_gen::tr_dyn(copied) } else { crate::i18n_gen::tr("Couldn’t copy to the clipboard") }, result.is_err());
}

pub fn run(o: Options) -> Result<(), String> {
    crate::term::stderr_to(&o.data.join("nori.log"));
    crate::term::hook_panics();
    let root = Arc::new(Root::new(&o.data));
    let ran = run_with(o, &root);
    root.closed();
    ran
}

fn run_with(o: Options, root: &Arc<Root>) -> Result<(), String> {
    let mut prefs = root.open_settings().map_err(|e| format!("the settings: {e}"))?;
    if root.visit_over() {
        prefs = root.app.settings.current().unwrap_or_default();
    }
    crate::i18n_gen::set_language(prefs.language.resolve(&nori_core::settings::system_locale_from_env()));
    // A server given on the command line is added (or found) and made active. Jellyfin
    // exchanges the password for a session before anything is kept. Offline, use a saved one.
    if o.provider == Some(ServerKind::Jellyfin) {
        if let Some((url, user, password)) = o.login.clone().filter(|_| !o.offline) {
            let draft = SavedServer { id: nori_core::settings::new_server_id(), kind: ServerKind::Jellyfin, url, user, password, ..Default::default() };
            crate::backend::check_login(root, draft, nori_core::settings::SignIn::Added)?;
        } else {
            let saved = prefs.servers.iter().find(|s| s.kind == ServerKind::Jellyfin && o.login.as_ref().is_none_or(|(url, user, _)| {
                s.url.trim_end_matches('/') == url.trim_end_matches('/') && s.user.eq_ignore_ascii_case(user)
            })).ok_or("no saved Jellyfin profile, sign in with --url and --user first")?;
            nori_host::profile_picked(&root.app.settings, &saved.id);
        }
        prefs = root.app.settings.current().unwrap_or_default();
    } else if let Some((url, user, password)) = o.login.clone() {
        nori_host::server_given(&root.app.settings, &nori_host::GivenServer { url, user, password });
        prefs = root.app.settings.current().unwrap_or_default();
    }
    if let Some(file) = &o.install_plugin {
        root.install_plugin(file)?;
    }
    // A provider given on the command line: its saved profile, or a new one, made active.
    if let Some(kind) = o.provider.clone().filter(|k| *k != ServerKind::Jellyfin && !(*k == ServerKind::Subsonic && o.login.is_some())) {
        let saved = prefs.servers.iter().find(|s| s.kind == kind).cloned();
        let profile = saved.unwrap_or_else(|| SavedServer { id: nori_core::settings::new_server_id(), kind, ..Default::default() });
        prefs = nori_core::providers::profile_activated(prefs, profile);
        root.app.settings.put(prefs.clone());
    }
    let mouse = o.mouse.unwrap_or_else(|| own::flag(&root.app.settings, own::MOUSE, true));
    let images = o.images.unwrap_or_else(|| own::flag(&root.app.settings, own::IMAGES, true));
    let mut terminal = crate::term::enter(mouse).map_err(|e| e.to_string())?;
    // Before the input thread starts: the query reply arrives on stdin.
    let (picker, kept_by_tmux) = match images {
        true => {
            let (p, kept) = query_picker();
            (Some(p), kept)
        }
        false => (None, false),
    };
    // Pictures passed through tmux are lost while the pane is hidden: have tmux report its return.
    if picker.as_ref().is_some_and(|p| p.protocol_type() != ratatui_image::picker::ProtocolType::Halfblocks) && !kept_by_tmux {
        crate::term::tmux_focus_events();
    }
    let (tx, rx) = channel();
    read_input(tx.clone());
    #[cfg(unix)]
    watch_terminal(tx.clone());
    let mut app = App::new(root.app.clone());
    app.colors = Colors::detect(|k| std::env::var(k).ok());
    app.paint = o.paint.unwrap_or_else(|| own::flag(&root.app.settings, own::PAINT, true));
    app.reduced_motion = std::env::var("NORI_REDUCE_MOTION").is_ok_and(|v| !v.is_empty() && v != "0");
    app.retheme();
    app.mouse = mouse;
    app.images = images;
    app.offline = o.offline;
    app.volume = own::number(&root.app.settings, own::VOLUME, 1.0);
    app.protocol = picker.as_ref().map_or("off", |p| protocol_name(p.protocol_type()));
    app.settings.own.data = o.data.display().to_string();
    app.settings.own.kinds = root.plugins().kinds.clone();
    app.settings.own.device = own::output(&root.app.settings, own::DEVICE).unwrap_or_default();
    let art = picker.clone().map(Art::new);
    let mpris = o.mpris.then(|| nori_mpris::Mpris::start("").ok().map(Arc::new)).flatten();
    let told = Arc::new(crate::pairing::Told { root: root.clone(), tx: tx.clone() });
    let sync = nori_host::sync::computer(root.app.settings.clone(), told, nori_core::sync::Reach::Computer);
    let mut r = Runner { sync, shared_waiting: None, visiting: false, installing: false, not_restored: false, moved_asked: false, root: root.clone(), tx, session: None, waiting: None, opening: None, openings: Arc::default(), lyrics_viewed: false, jams_looked: false, mpris, art, picker, tickets: Vec::new(), heard: None, clock: (Default::default(), Instant::now()), repaint: false, unseen_cover: false, supporting: false, playback: Playback::Here, queue: None, #[cfg(feature = "sign-in-window")] sign_in_window: None, code: None, codes: 0, member: None, o };
    // Plugins reach the web before any profile opens; a session's own transport takes over.
    app.settings.own.kinds.set_transport(r.root.http());
    r.sync_read(&mut app);
    let notices = r.tx.clone();
    r.root.plugins().watched.hear(move |n| {
        let _ = notices.send(Msg::Note { text: n.words, error: n.problem });
    });
    let changed = r.tx.clone();
    r.root.plugins().watched.on_changed(move || {
        let _ = changed.send(Msg::PluginsChanged);
    });
    let casts = r.tx.clone();
    r.root.plugins().watched.hear_casts(move |c| {
        let _ = casts.send(Msg::Cast(c));
        // What can be cast to leaves out what is cast to.
        let _ = casts.send(Msg::PluginsChanged);
    });
    let asks = r.tx.clone();
    r.root.plugins().watched.sign_in_with(move |plugin, profile, url| {
        let _ = asks.send(Msg::PluginSignIn { plugin, profile, url });
    });
    if let Some((safe, names)) = r.root.safe_start() {
        app.say(crate::text::plugins_safe(&safe, &names), true);
    }
    if let Some(crash) = r.o.crashed.take() {
        app.offer_crash(crash);
    }
    match prefs.active_server().cloned() {
        Some(p) => r.open(&mut app, p, None, View::Home),
        None => {
            app.choose_provider();
            r.update_plugins();
        }
    }
    // The app's data was found damaged as it opened: said until the user closes it.
    app.repair = r.root.app.settings.repair();
    let result = r.run(&mut app, &mut terminal, rx);
    if let Some(s) = r.session.take() {
        crate::term::debug!("output underruns this run: {}", s.engine.status().underruns);
        s.close();
    }
    r.sync.shutdown();
    crate::term::leave();
    result
}

impl Runner {
    /// Opens `profile` on a thread of its own ([`Msg::Opened`]), then on fresh screens showing `view`; `added`
    /// says what follows when it was just added.
    fn open(&mut self, app: &mut App, profile: SavedServer, added: Option<AfterAdding>, view: View) {
        self.opening = None;
        if let Some(s) = self.session.take() {
            s.close_for(Some(&profile));
        }
        app.sync_at = None;
        app.settings.synced(false, None);
        (self.playback, self.queue) = (Playback::Here, None);
        self.waiting = self.root.plugins().kinds.waits(profile.clone()).map(|_| profile.clone());
        if self.waiting.is_some() {
            // The first screen, where its plugin's line installs it or turns it on; one built for an older
            // nori is updated now, and the profile opens once it is (`waited`).
            self.update_plugins();
            return app.session_ended();
        }
        if let Some(a) = &mut self.art {
            a.of_profile(&profile.id);
        }
        let o = Open {
            root: self.root.clone(),
            profile,
            output: self.o.output.clone().unwrap_or_else(|| Output::Card(own::output(&self.root.app.settings, own::DEVICE))),
            images: app.images,
            offline: self.o.offline,
            mpris: self.mpris.clone(),
            sync: Some(self.sync.clone()),
            name: nori_host::device_name(),
            tx: self.tx.clone(),
        };
        let id = Session::next_id();
        self.opening = Some(Opening::new(id, OpenThen { added, view, here: None, welcomed: None }));
        let (told, settings) = (o.tx.clone(), self.root.app.settings.clone());
        self.openings.start(id, move || Session::open(o, id), move |s| s.close_for(settings.current().and_then(|p| p.active_server().cloned()).as_ref()), move || {
            let _ = told.send(Msg::Opened(id));
        });
    }

    /// Session `id` opened, or why it did not: the one waited for is shown with what it said meanwhile, and
    /// one another open took the place of closes.
    fn opened(&mut self, app: &mut App, id: u64, opened: Result<Session, String>) {
        let (opened, then, early) = match Opening::finished(&mut self.opening, id, opened) {
            Opened::Taken { session, then, early } => (session, then, early),
            Opened::Stale(Ok(s)) => return s.close_for(self.root.app.settings.current().and_then(|p| p.active_server().cloned()).as_ref()),
            Opened::Stale(Err(_)) => return,
        };
        let (added, view) = (then.added, then.view);
        match opened {
            Ok(s) => {
                // Its core may have had the app's data repaired as it opened.
                app.repair = self.root.app.settings.repair();
                s.check();
                s.update_check(false);
                s.analysis_offer();
                if !self.moved_asked {
                    self.moved_asked = true;
                    let (client, tx) = (s.account().client().clone(), self.tx.clone());
                    nori_host::spawn("nori-moved", move || {
                        if client.moved_notice() {
                            let _ = tx.send(Msg::Moved);
                        }
                    });
                }
                if !app.in_sight {
                    s.in_sight(false);
                }
                app.unreachable = None;
                self.session = Some(s);
                self.lyrics_viewed = false;
                self.heard = None;
                // Fresh screens for the new server, keeping client-wide state.
                let keep = (app.mouse, app.images, app.volume, app.protocol, app.offline, app.settings.own.clone(), app.colors, app.paint, app.reduced_motion, std::mem::take(&mut app.welcome), app.repair.take(), app.unpaired.take(), app.import_serial);
                *app = App::new(app.shared.clone());
                (app.mouse, app.images, app.volume, app.protocol, app.offline, app.settings.own, app.colors, app.paint, app.reduced_motion, app.welcome, app.repair, app.unpaired, app.import_serial) = keep;
                prefs_changed(app);
                app.rules_changed(self.session.as_ref().map(|s| s.rules()).unwrap_or_default());
                app.client = self.session.as_ref().map(|s| std::sync::Arc::downgrade(&s.client)).unwrap_or_default();
                app.seals = crate::app::Seals(self.session.as_ref().map(|s| s.core.clone()));
                app.devices.silent = self.o.output == Some(Output::Silent);
                if let Some(Output::Card(name)) = &self.o.output {
                    app.settings.own.device = name.clone().unwrap_or_default();
                }
                if !app.devices.silent {
                    app.devices.output.clone_from(&app.settings.own.device);
                }
                match self.session.as_ref().and_then(|s| s.client.sign_in_due(added)) {
                    Some(offer @ SignInEvent::Offer { .. }) => self.offer_sign_in(app, offer),
                    Some(SignInEvent::Code) => {
                        self.offer_sign_in(app, SignInEvent::Offer { why: SignInWhy::Asked });
                        app.sign_in_with_code();
                    }
                    Some(SignInEvent::Close) => {}
                    Some(_) => {
                        self.offer_sign_in(app, SignInEvent::Offer { why: SignInWhy::Asked });
                        self.carry(app, Cmd::SignInWindow);
                    }
                    None => {}
                }
                self.remote_read(app);
                self.follow(app);
                self.update_plugins();
                self.plugin(app, crate::app::PluginCmd::Read);
                app.go(view);
                if let Some((row, facts)) = then.here {
                    app.settings.row = row;
                    app.settings.set_facts(facts);
                }
                if let Some(kind) = then.welcomed {
                    app.welcome_added(kind);
                }
                for m in early {
                    self.take(app, m);
                }
                if let Some(link) = self.shared_waiting.take() {
                    self.open_shared(app, link);
                }
            }
            Err(said) => {
                self.shared_waiting = None;
                if std::mem::take(&mut self.visiting) {
                    self.root.visit_over();
                }
                app.session_ended();
                app.login.flow.on(AddEvent::Unopened { said });
            }
        }
    }

    fn run(&mut self, app: &mut App, terminal: &mut crate::term::Term, rx: Receiver<Msg>) -> Result<(), String> {
        loop {
            self.carry_out(app);
            if !app.checks_code() {
                self.code = None;
            }
            if app.quit {
                return Ok(());
            }
            if app.dirty {
                self.follow(app);
                // Run what following asked for (e.g. the new song's cover) now.
                self.carry_out(app);
                self.clock.0.undo(terminal).map_err(|e| e.to_string())?;
                if std::mem::take(&mut self.repaint) {
                    crate::term::debug!("the whole screen written again, pictures included");
                    if let Some(a) = &mut self.art {
                        a.resend();
                    }
                    crate::term::repaint(terminal).map_err(|e| e.to_string())?;
                }
                let art = self.art.as_mut();
                let now = Instant::now();
                let frame = terminal.draw(|f| crate::ui::draw(f, app, art, now)).map_err(|e| e.to_string())?;
                self.clock.0.framed(frame.buffer, app.shown.clock_at);
                self.clock.1 = now;
                app.drew(now);
                nori_host::page_shown(&app.shown());
                // Request card covers drawing found missing.
                self.carry_out(app);
                crate::term::debug!("drew {:?}: {:?} {:?} at {} ms, song {:?}", app.view, app.now.state, self.heard, app.now.position_ms, app.song.as_ref().map(|s| &s.title));
                app.dirty = false;
            }
            let now = Instant::now();
            let msg = match app.next_wake(now) {
                Some(at) => rx.recv_timeout(at.saturating_duration_since(now)),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match msg {
                Ok(m) => {
                    self.take(app, m);
                    // Drain the queue before drawing, running each message's commands before the next
                    // (a held key steps from where the last one left).
                    while let Ok(m) = rx.try_recv() {
                        self.carry_out(app);
                        self.take(app, m);
                    }
                    self.account_changed(app);
                }
                Err(RecvTimeoutError::Timeout) => {
                    let now = Instant::now();
                    match app.clock_alone(now) {
                        Some(at) if now.duration_since(self.clock.1) < CLOCK_ALONE => {
                            self.clock.0.tick(terminal, |f| crate::ui::draw_clock(f, app, at, now)).map_err(|e| e.to_string())?;
                        }
                        _ => app.tick(now),
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    /// The screens follow the account when it changed under the profile; a session the source ended
    /// says so.
    fn account_changed(&mut self, app: &mut App) {
        let Some(s) = &self.session else { return };
        let Some(state) = s.account_changed() else { return };
        let needed = app.rules.needs_account.clone();
        app.rules_changed(s.rules());
        app.excluded = s.core.mix_excluded_songs().unwrap_or_default().into_iter().collect();
        app.dirty = true;
        if let Some(offer) = s.client.sign_in_due(None).filter(|_| state == nori_core::providers::AccountState::Ended) {
            self.offer_sign_in(app, offer);
        }
        // A provider that came to refuse to play without an account, this profile's or a member's of its group.
        let Some(id) = app.rules.needs_account.iter().find(|id| !needed.contains(id)).cloned() else { return };
        let Some(account) = self.session.as_ref().and_then(|s| s.sign_in_account(&id)) else { return };
        let Some(saved) = app.prefs.servers.iter().find(|p| p.id == id).cloned() else { return };
        // A sign-in on its way stays.
        if matches!(&app.overlay, Some(crate::app::Overlay::Account { .. })) {
            return;
        }
        offer_sign_in_of(app, saved, account.client().sign_in_offer());
        self.member = (app.prefs.active_server_id != id).then_some(account);
    }

    /// The account sheet over the profile in use, as its provider has the account, opened by `offer`.
    fn offer_sign_in(&mut self, app: &mut App, offer: SignInEvent) {
        let Some(profile) = self.root.app.settings.current().and_then(|p| p.active_server().cloned()) else { return };
        self.member = None;
        offer_sign_in_of(app, profile, offer);
    }

    /// The account the account sheet signs in: a member's it was opened for, else the session's.
    fn signing(&self) -> Option<nori_host::account::Account> {
        self.member.clone().or_else(|| self.session.as_ref().map(|s| s.account().clone()))
    }

    /// Looks for plugin updates once a day. Called once the session (or the sign-in) is up, which ends the
    /// start for safe mode.
    fn update_plugins(&self) {
        self.root.plugins().host.started();
        let tx = self.tx.clone();
        self.root.update_plugins(move |looked| {
            let _ = tx.send(Msg::Updated(looked));
        });
    }

    /// Does `c` with the plugin host, then shows the plugins as they now are. Installs and the repos'
    /// answers wait on files and the network, off this thread.
    fn plugin(&mut self, app: &mut App, c: crate::app::PluginCmd) {
        use crate::app::PluginCmd;
        let host = self.root.plugins().host.clone();
        let tx = self.tx.clone();
        match c {
            PluginCmd::Read => {}
            PluginCmd::Switched => host.switched(),
            PluginCmd::Install(path) => nori_host::spawn("nori-plugin-preview", move || {
                let _ = tx.send(Msg::Preview(host.preview_file(path, crate::i18n_gen::language().into())));
            }),
            PluginCmd::InstallPreview(p) => {
                app.settings.own.getting = Some(p.card.id.clone());
                nori_host::spawn("nori-plugin-install", move || {
                    let _ = tx.send(Msg::Installed(host.install_preview(*p)));
                });
            }
            PluginCmd::Menu(entry, items) => {
                return nori_host::spawn("nori-plugin-menu", move || {
                    if let Err(e) = block_on(host.run_menu(entry, items)) {
                        let _ = tx.send(Msg::Note { text: crate::text::plugin_menu_failed(e).into(), error: true });
                    }
                });
            }
            PluginCmd::Ask(song) => {
                return nori_host::spawn("nori-plugin-slots", move || {
                    let info = block_on(host.song_info((*song).clone(), crate::i18n_gen::language().into()));
                    let status = block_on(host.player_status());
                    let _ = tx.send(Msg::Slots { song: song.id, info, status });
                });
            }
            PluginCmd::Turn(id, on) => host.turn(id, on),
            PluginCmd::TurnOnChosen(id) => {
                host.turn(id.clone(), true);
                let kind = nori_core::settings::ServerKind::Plugin { id };
                // The profile waiting for it opens below, instead of a new one's form.
                if self.waiting.as_ref().is_none_or(|p| p.kind != kind) {
                    app.provider_chosen(kind);
                }
            }
            PluginCmd::InstallPicked(ids) => {
                let offers: Vec<nori_plugins::Offer> = app.settings.own.offers().iter().filter(|o| ids.contains(&o.id)).cloned().collect();
                let installed: Vec<String> = app.settings.own.plugins.iter().map(|c| c.id.clone()).collect();
                nori_host::spawn("nori-plugin-picked", move || {
                    for id in ids {
                        // One installed but off is only turned on. Installed without its sheet, the pipes it
                        // names wait until its page allows them.
                        let got = installed.contains(&id) || offers.iter().find(|o| o.id == id).and_then(|o| o.versions.first().cloned()).is_some_and(|v| block_on(host.install_version(v)).is_ok());
                        if got {
                            host.turn(id.clone(), true);
                        }
                        let _ = tx.send(Msg::PickedInstalled { plugin: id, on: got });
                    }
                });
            }
            PluginCmd::Place(id, at) => host.place(id, at),
            PluginCmd::Uninstall(id) => {
                app.settings.plugin_gone(&id);
                // It waits for an install under way, so off the screen's thread.
                nori_host::spawn("nori-plugin-remove", move || {
                    host.uninstall(id);
                    let _ = tx.send(Msg::PluginsChanged);
                });
            }
            PluginCmd::Set(id, row, v) => _ = host.set(id, row, v),
            PluginCmd::Act(id, row) => host.act(id, row),
            PluginCmd::CastTo(target) => {
                if let Some(s) = &self.session {
                    s.plugins_moment();
                }
                host.cast_to(target);
            }
            PluginCmd::EndCast => {
                host.cast_button(nori_plugins::CastButton::Stop);
            }
            PluginCmd::Look => {
                use crate::settings_view::Shelf;
                let previous = match (app.welcome(), std::mem::take(&mut app.settings.own.shelf)) {
                    (true, Shelf::Read(o)) => o.offers,
                    (true, Shelf::Asking(offers)) => offers,
                    _ => Vec::new(),
                };
                app.settings.own.shelf = Shelf::Asking(previous);
                nori_host::spawn("nori-plugin-offers", move || {
                    let _ = tx.send(Msg::Offers(block_on(host.offers())));
                });
            }
            PluginCmd::Readme(id, offer) => {
                return nori_host::spawn("nori-plugin-readme", move || {
                    let blocks = block_on(host.readme(id.clone(), offer.map(|o| *o)));
                    let _ = tx.send(Msg::Readme { id, blocks });
                });
            }
            PluginCmd::Search(query) => {
                app.settings.own.query = query;
                return narrowed(app);
            }
            PluginCmd::ShowRepo(repo) => {
                app.settings.own.repo_shown = repo;
                return narrowed(app);
            }
            PluginCmd::ShowCategory(category) => {
                app.settings.own.category_shown = Some(category);
                return narrowed(app);
            }
            PluginCmd::Get(offer, version) => {
                let crate::settings_view::Shelf::Read(offers) = &app.settings.own.shelf else { return };
                let Some((id, v)) = offers.offers.get(offer as usize).and_then(|o| Some((o.id.clone(), o.versions.get(version as usize)?.clone()))) else { return };
                if app.settings.own.getting.is_some() {
                    return;
                }
                app.settings.own.getting = Some(id);
                nori_host::spawn("nori-plugin-get", move || {
                    let _ = tx.send(Msg::Preview(block_on(host.preview_version(v, crate::i18n_gen::language().into()))));
                });
            }
            PluginCmd::Hold(id, held) => host.hold(id, held),
            PluginCmd::AddRepo(typed) => {
                return nori_host::spawn("nori-plugin-repo", move || {
                    let _ = tx.send(Msg::RepoAdded(block_on(host.add_repo(typed))));
                });
            }
            PluginCmd::RenameRepo(url, name) => {
                host.rename_repo(url, name);
                return self.plugin(app, PluginCmd::Look);
            }
            PluginCmd::RemoveRepo(url) => {
                host.remove_repo(url);
                return self.plugin(app, PluginCmd::Look);
            }
            PluginCmd::Noise(device, noise) => return host.set_noise(device, noise),
            PluginCmd::AllowMobileAssets(id) => host.allow_mobile_assets(id),
            PluginCmd::AllowPipes(id, package, pipes) => {
                if let Err(e) = host.allow_pipes(id, package, pipes) {
                    nori_core::alog::info(&format!("plugins: pipes not allowed: {e}"));
                }
            }
            PluginCmd::AllowAnyHost(id, package) => {
                if let Err(e) = host.allow_any_host(id, package) {
                    nori_core::alog::info(&format!("plugins: any website not allowed: {e}"));
                }
            }
        }
        let plugged = self.root.plugins();
        let host = &plugged.host;
        let lang = crate::i18n_gen::language();
        let mut cards = host.cards(lang.into());
        if self.session.is_some() && host.home_rev() != app.home.rev {
            app.home_moved();
        }
        if let Some(v) = self.session.as_ref().and_then(|s| s.search_plugins_changed()) {
            app.search.show(v);
        }
        let own = &mut app.settings.own;
        // What was installed since the repos were asked shows as installed.
        if let crate::settings_view::Shelf::Read(offers) = &mut own.shelf {
            host.offers_stand(&mut offers.offers);
        }
        app.slots.asked = host.running().iter().any(|i| i.manifest.extends("slots"));
        own.off = plugged.watched.as_said(&mut cards);
        own.assets = cards.iter().map(|c| (c.id.clone(), host.assets(c.id.clone()))).filter(|(_, a)| !a.is_empty()).collect();
        own.plugins = cards;
        own.repos = host.repos();
        app.slots.menu = [ItemKind::Song, ItemKind::Album, ItemKind::Artist, ItemKind::Playlist].into_iter().flat_map(|k| host.menu_entries(k, lang.into()).into_iter().map(move |e| (k, e))).collect();
        // A controlled device's settings are on its own page, not in the panel.
        let mut controlled = host.controlled(lang.into());
        for d in &mut controlled {
            own.off.extend(plugged.watched.as_said(std::slice::from_mut(&mut d.card)));
        }
        let mut shown = host.device_cards(lang.into());
        shown.retain(|c| !controlled.iter().any(|d| d.card.id == c.id));
        own.off.extend(plugged.watched.as_said(&mut shown));
        own.controlled = controlled.clone();
        app.update_devices(|d| {
            d.plugins = shown;
            d.targets = host.cast_targets();
            d.finds = host.finds_outputs();
            d.controlled = controlled;
        });
        app.settings.invalidate();
        if app.settings.device_gone() | app.settings.pages_gone() {
            app.over_player_left();
        }
        app.cmds.extend(app.settings.readme_wanted());
        app.dirty = true;
        self.waited(app);
    }

    /// The waiting profile opened once its plugin runs; until then the first screen says why it waits.
    fn waited(&mut self, app: &mut App) {
        let Some(profile) = self.waiting.clone() else { return };
        let nori_core::settings::ServerKind::Plugin { id } = &profile.kind else { return };
        match self.root.plugins().kinds.waits(profile.clone()) {
            None => self.open(app, profile, None, View::Home),
            Some(wait) => {
                let own = &app.settings.own;
                let name = nori_plugins::plugin_display_name(id.clone(), own.plugins.clone(), own.offers().to_vec());
                app.login.flow.on(AddEvent::Unopened { said: crate::text::profile_waits(&name, wait) });
            }
        }
    }

    /// Saved profile `id` changed (its form saved, or it joined a group): the session open takes it in
    /// place where it reaches it, playing on ([`nori_host::session::Handle::profile_saved`]); with none
    /// open, the profile in use it reaches opens.
    fn profile_saved(&mut self, app: &mut App, id: &str) {
        match &self.session {
            Some(s) => {
                if s.profile_saved(id) {
                    app.library_changed();
                }
                self.account_changed(app);
            }
            None => {
                let prefs = self.root.app.settings.current().unwrap_or_default();
                if nori_core::settings::in_use_holds(nori_core::settings::ServerList { servers: prefs.servers, active_server_id: prefs.active_server_id }, id.to_string()) {
                    self.reopen(app);
                }
            }
        }
    }

    /// The group in use opened again on its members as they are now, where it was changed: the page as it
    /// was, its cursor where it stood, until the group's own facts replace these.
    fn reopen_here(&mut self, app: &mut App) {
        let Some(active) = self.root.app.settings.current().and_then(|p| p.active_server().cloned()) else { return };
        let (here, row, facts) = (app.view, app.settings.row, std::mem::take(&mut app.settings.facts));
        self.open(app, active, None, here);
        match &mut self.opening {
            Some(o) => o.then.here = Some((row, facts)),
            None => {
                app.settings.row = row;
                app.settings.set_facts(facts);
            }
        }
    }

    /// Where sync stands, read again for the screens.
    fn sync_read(&mut self, app: &mut App) {
        let (s, settings) = (&self.sync, &self.root.app.settings);
        let paired = nori_core::sync::paired(settings);
        let servers = settings.current().map(|p| p.servers).unwrap_or_default();
        let own = &app.settings.own;
        let now_ms = nori_core::db::now_ms();
        let me = s.this_device();
        let name = me.as_ref().map_or_else(nori_host::device_name, |d| d.name.clone());
        let shown = crate::pairing::SyncShown {
            paired,
            state: s.state(),
            server: s.server_in_use(),
            auth_key: s.auth_key(),
            pairing: s.pairing(),
            devices: nori_core::remote::group_devices(s.devices(), nori_core::remote::RemoteMe { name: name.clone(), kind: nori_core::remote::wire::DeviceKind::Terminal }, crate::text::kind_words()),
            keeps_copy: s.keeps_copy(),
            offers: s.offers(),
            libraries_elsewhere: s.libraries_elsewhere(),
            synced: servers.into_iter().map(|p| p.id).filter(|id| s.synced(id.clone())).collect(),
            needed: s.needed_plugins().into_iter().map(|n| (nori_plugins::plugin_display_name(n.id, own.plugins.clone(), own.offers().to_vec()), n.repo.is_none())).collect(),
            installing: self.installing,
            not_restored: self.not_restored && !paired,
            nearby: s.nearby(),
            jams: s.nearby_jams(),
            me,
            name,
            now_ms,
            offset_s: nori_core::library::local_offset_s(now_ms / 1000),
        };
        app.sync_shown(shown);
        app.unpaired = s.unpaired_by();
    }

    /// What Your devices, a profile's Sync this profile and the Pair a device sheet ask of sync.
    fn sync_cmd(&mut self, app: &mut App, c: crate::app::SyncCmd) {
        use crate::app::SyncCmd as C;
        let s = self.sync.clone();
        let settings = self.root.app.settings.clone();
        match c {
            C::Show => s.pair_show(nori_host::device_name()),
            C::Take { link, nearby } => {
                s.pair_take(link, if nearby { nori_core::sync::Came::Nearby } else { nori_core::sync::Came::Link }, nori_host::device_name());
            }
            C::Confirm { keep } => {
                s.pair_confirm(keep);
                prefs_changed(app);
            }
            C::Join => s.pair_join(),
            C::MergeGroups(words) => s.pair_merge(words),
            C::Cancel => s.pair_cancel(),
            C::Look(on) => s.pair_look(on),
            C::AskReset => {
                if s.reset_notice().is_none() {
                    return;
                }
                let (title, lines) = crate::text::reset_pairing();
                app.overlay = Some(crate::app::Overlay::Confirm { scroll: 0, link: None, title: title.into(), lines, yes: crate::text::unpair().into(), cmd: Box::new(Cmd::Sync(C::Reset)), other: None });
                return;
            }
            C::RenameDevice(id, name) => {
                s.rename_device(id, name);
            }
            C::RemoveDevice(id) => {
                if !s.remove_device(id) {
                    app.say(crate::text::unpair_failed(), true);
                }
            }
            C::Reset => s.reset(),
            C::KeepCopy(on) => {
                s.keep_copy(on);
                prefs_changed(app);
            }
            C::Merge(offer) => s.merge(offer),
            C::KeepApart(offer) => s.keep_apart(offer.a, offer.b),
            C::UseOther(id) => s.use_other(id),
            C::UnpairedSeen => s.unpaired_seen(),
            C::Profile { id, on, elsewhere } => {
                if !on {
                    s.sync_off(id.clone(), elsewhere);
                }
                settings.change(|p| {
                    let mut p = p.clone();
                    p.servers.iter_mut().filter(|sv| sv.id == id).for_each(|sv| sv.sync_off = !on);
                    p
                });
                prefs_changed(app);
            }
            C::Server(address) => {
                if !s.use_server(address.clone()) {
                    app.say(crate::text::server_bad(), true);
                    app.overlay = Some(crate::app::Overlay::sync_address(address));
                }
                prefs_changed(app);
            }
            C::AskServer => app.overlay = Some(crate::app::Overlay::sync_address(String::new())),
            C::OwnServer { address, key } => {
                let typed = s.use_own_server(address.clone(), key.clone(), nori_host::device_name());
                if !typed.address {
                    app.say(crate::text::server_bad(), true);
                    app.overlay = Some(crate::app::Overlay::Input { title: crate::text::sync_address().into(), text: address, secret: false, target: crate::app::Target::OwnServer });
                } else if !typed.key {
                    app.say(crate::text::auth_key_wrong(), true);
                    app.overlay = Some(crate::app::Overlay::auth_key(key, true));
                }
                prefs_changed(app);
            }
            C::MovedSeen => settings.moved_notice_seen(),
            C::AuthKey { typed, pairing } => {
                if !s.set_auth_key(typed.clone(), nori_host::device_name()) {
                    app.say(crate::text::auth_key_wrong(), true);
                    app.overlay = Some(crate::app::Overlay::auth_key(typed, pairing));
                }
            }
            C::InstallNeeded => {
                if self.installing {
                    return;
                }
                self.installing = true;
                let (kinds, needed, tx) = (self.root.plugins().kinds.clone(), s.needed_plugins(), self.tx.clone());
                nori_host::spawn("nori-sync-install", move || {
                    nori_core::transport::block_on(kinds.install_needed(needed));
                    let _ = tx.send(Msg::NeededInstalled);
                });
            }
        }
        self.sync_read(app);
    }

    /// A sign-in as `name`, to the profile in use, is to the account the profile syncs with: profile
    /// sync signs another one out again (the core's `Client::synced_sign_in`), off this thread.
    fn sign_in_checked(&self, name: String) {
        let (Some(s), Some(profile)) = (&self.session, self.root.app.settings.current().map(|p| p.active_server_id)) else { return };
        let (client, sync, tx) = (s.client.clone(), self.sync.clone(), self.tx.clone());
        nori_host::spawn("nori-sign-in-check", move || {
            if let nori_core::sync::SignInCheck::OtherAccount { name } = block_on(client.synced_sign_in(sync, profile, name)) {
                let _ = tx.send(Msg::OtherAccount(name));
            }
        });
    }

    /// Looks up where nori link `link` leads ([`Msg::SharedAt`]). With no profile in use, a visitor's plays what
    /// the link carries ([`nori_core::share::visit`]); one still opening looks it up once it is open.
    fn open_shared(&mut self, app: &mut App, link: String) {
        if let Some(s) = &self.session {
            let (client, tx, at) = (s.client.clone(), self.tx.clone(), s.id);
            return nori_host::spawn("nori-shared", move || {
                if let Some(found) = block_on(client.shared_at(link)) {
                    let _ = tx.send(Msg::From(at, Box::new(Msg::SharedAt(found))));
                }
            });
        }
        if self.opening.is_none() {
            let Some(visitor) = nori_core::share::visit(&self.root.app.settings, &link) else {
                if let Some(at) = nori_core::share::shared_elsewhere(&link) {
                    app.handle(Msg::SharedAt(at));
                }
                return;
            };
            self.visiting = true;
            self.open(app, visitor, None, View::Home);
        }
        self.shared_waiting = Some(link);
    }

    /// The profile in use opened again, as signing in or out left it.
    fn reopen(&mut self, app: &mut App) {
        let Some(profile) = self.root.app.settings.current().and_then(|p| p.active_server().cloned()) else { return };
        self.open(app, profile, None, View::Home);
    }

    fn take(&mut self, app: &mut App, m: Msg) {
        crate::term::debug!("took {}", m.brief());
        let Some(m) = current(self.session.as_ref().map(|s| s.id), &mut self.opening, m) else { return };
        let m = match m {
            Msg::Opened(id) => {
                if let Some(opened) = self.openings.take(id) {
                    self.opened(app, id, opened);
                }
                return;
            }
            m => m,
        };
        match &m {
            Msg::CodeStep { code, .. } if self.code.as_ref().map(|c| c.0) != Some(*code) => return,
            Msg::Cover { art, image, .. } => {
                if let Some(a) = &mut self.art {
                    a.put(art.clone(), image);
                }
                self.unseen_cover |= !app.in_sight;
            }
            Msg::Focus(on) => {
                if let Some(s) = &self.session {
                    s.in_sight(*on);
                }
                if *on {
                    self.update_plugins();
                }
                // Back from the browser, the payment given there may have gone through.
                if *on && app.view == View::Support {
                    self.support_refresh();
                }
                // Under tmux, pictures sent while the pane was hidden were lost.
                if *on && (std::mem::take(&mut self.unseen_cover) || crate::term::in_tmux()) {
                    self.repaint = true;
                }
            }
            Msg::Remote | Msg::Jam(_) => self.remote_read(app),
            Msg::Overridden => prefs_changed(app),
            Msg::Rules => self.account_changed(app),
            // The plugin installed is shown, and asked to be turned on, from its card.
            Msg::Installed(_) => self.plugin(app, crate::app::PluginCmd::Read),
            Msg::DownloadLocationSet(_) => prefs_changed(app),
            Msg::BackedUp(r) => return app.say(r.as_ref().map_or_else(crate::text::backup_failed, |_| crate::text::backup_saved().into()), r.is_err()),
            Msg::SyncChanged => return self.sync_read(app),
            Msg::SyncEvent(e) => {
                use nori_core::sync::SyncEvent as E;
                let trouble = !matches!(e, E::NewDevice { .. } | E::DeviceLeft { .. } | E::Conflict { .. } | E::RemovedWhileChanged { .. });
                app.sync_other = match &e {
                    E::Conflict { id, .. } | E::RemovedWhileChanged { id, .. } => Some(id.clone()),
                    _ => None,
                };
                // Being unpaired stands over every screen until closed (`sync_read`), not as a passing note.
                if !matches!(e, E::Unpaired { .. }) {
                    app.say(crate::text::sync_event(e), trouble);
                }
                return self.sync_read(app);
            }
            Msg::Moved => return app.moved(),
            Msg::NeededInstalled => {
                self.installing = false;
                self.plugin(app, crate::app::PluginCmd::Read);
                return self.sync_read(app);
            }
            Msg::OtherAccount(name) => {
                app.say(crate::text::other_account(name.as_deref()), true);
                return self.reopen(app);
            }
            Msg::ProfilesSynced(synced) => {
                prefs_changed(app);
                self.sync_read(app);
                if synced.active != nori_core::sync::ActiveProfile::Same {
                    match self.root.app.settings.current().and_then(|p| p.active_server().cloned()) {
                        Some(p) => self.open(app, p, None, View::Settings),
                        None => {
                            if let Some(s) = self.session.take() {
                                s.close_for(None);
                            }
                            app.session_ended();
                        }
                    }
                }
            }
            Msg::Restored(Ok(r)) => {
                // The backup brings its sync and sync server settings, never the pairing.
                self.sync.settings_changed();
                self.not_restored = r.pairing_not_restored;
                self.sync_read(app);
                let mut said = crate::text::restored(r);
                if r.pairing_not_restored {
                    said = format!("{said} · {}", crate::text::pairing_not_restored());
                }
                match (&self.session, r.settings.prefs.active_server()) {
                    (Some(s), _) => s.backup_restored(&r.settings),
                    // Restored on the welcome: its profiles open the app.
                    (None, Some(profile)) => self.open(app, profile.clone(), None, View::Home),
                    (None, None) => {}
                }
                prefs_changed(app);
                self.plugin(app, crate::app::PluginCmd::Read);
                return app.say(said, r.warning.is_some());
            }
            Msg::Restored(Err(f)) => return app.say(crate::text::backup_failed(f), true),
            Msg::SupportRefreshed | Msg::SupportMonthly(Ok(_)) => prefs_changed(app),
            Msg::Readme { id, blocks } => {
                app.settings.readme_came(id, blocks.clone());
                return app.dirty = true;
            }
            Msg::Offers(o) => {
                app.settings.own.shelf = crate::settings_view::Shelf::Read(o.clone());
                return self.plugin(app, crate::app::PluginCmd::Read);
            }
            Msg::PluginSignIn { profile, url, .. } => {
                // The account of the profile the plugin serves: the session's, or a member's of its group.
                let Some(account) = self.session.as_ref().and_then(|s| s.sign_in_account(profile)) else { return };
                let Some(saved) = app.prefs.servers.iter().find(|p| p.id == *profile).cloned() else { return };
                let own = app.prefs.active_server_id == *profile;
                offer_sign_in_of(app, saved, SignInEvent::Open { start: Some(url.clone()) });
                self.member = (!own).then_some(account);
                self.carry(app, Cmd::SignInWindow);
                return;
            }
            #[cfg(feature = "sign-in-window")]
            Msg::SignInWindowDone { id, result } => {
                if self.sign_in_window.take_if(|w| w.id() == *id).is_some() {
                    match result {
                        Ok(Some(result)) => self.take(app, Msg::SignedIn(result.clone())),
                        Ok(None) => {
                            if let Some(crate::app::Overlay::Account { flow, .. }) = &mut app.overlay {
                                flow.on(SignInEvent::Unsent);
                                app.dirty = true;
                            }
                        }
                        Err(why) => app.sign_in_window_failed(*why),
                    }
                }
                return;
            }
            Msg::IdentityChosen(Ok(())) => {
                app.handle(m);
                return self.reopen(app);
            }
            Msg::ScrobblerSignedIn { profile, account } => {
                app.say(crate::text::scrobbler_added(account), account.is_err());
                if let Ok(account) = account {
                    nori_host::scrobbler_kept(&self.root.app.settings, profile, account.clone());
                    prefs_changed(app);
                }
                return;
            }
            Msg::SignedOut => return self.reopen(app),
            Msg::SignedIn(nori_core::providers::SignInResult::SignedIn { name }) => {
                #[cfg(feature = "sign-in-window")]
                {
                    self.sign_in_window = None;
                }
                self.sign_in_checked(name.clone());
                app.handle(m);
                return self.reopen(app);
            }
            // The visitor's profile put in use for a link that plays nothing goes again.
            Msg::SharedAt(at) => {
                let visited = std::mem::take(&mut self.visiting);
                if visited && matches!(at, nori_core::share::SharedAt::Elsewhere { .. }) && self.root.visit_over() {
                    if let Some(s) = self.session.take() {
                        s.close_for(None);
                    }
                    app.session_ended();
                    prefs_changed(app);
                    self.reopen(app);
                }
            }
            // The guest profile opens in place of the user's own, which opens again on leaving.
            Msg::Joined(Ok(pass)) => {
                let guest = nori_host::jam_joined(&self.root.app.settings, pass.clone(), crate::text::jam_guest());
                prefs_changed(app);
                return self.open(app, guest, None, View::Home);
            }
            Msg::Left(said) => {
                match nori_host::jam_left(&self.root.app.settings) {
                    Some(p) => {
                        prefs_changed(app);
                        self.open(app, p, None, View::Home);
                    }
                    None => {
                        self.opening = None;
                        if let Some(s) = self.session.take() {
                            s.close_for(None);
                        }
                        prefs_changed(app);
                        app.session_ended();
                    }
                }
                return app.say(said.clone(), false);
            }
            Msg::LoggedIn(Ok(p)) => {
                let added = match app.login.flow.on(AddEvent::Accepted) {
                    AddDo::Open { added } => added,
                    _ => None,
                };
                // A saved profile's form saved: what is in use stays in use, taking the change where it
                // reaches it, and the settings again.
                let edited = app.login.editing.take().is_some();
                if edited || p.playback_provider {
                    prefs_changed(app);
                    self.profile_saved(app, &p.id);
                    if self.session.is_some() {
                        app.go(View::Settings);
                    }
                    if !edited && p.playback_provider {
                        app.overlay = crate::settings_view::place_menu(&app.prefs, &app.settings.own.kinds, &p.id);
                        if app.overlay.is_none() { app.say(crate::i18n_gen::tr("Add a library first."), false); }
                    }
                    return;
                }
                prefs_changed(app);
                self.open(app, p.clone(), added, View::Home);
                if let Some(o) = &mut self.opening {
                    o.then.welcomed = Some(p.kind.clone());
                }
                return;
            }
            _ => {}
        }
        app.handle(m);
    }

    /// Reads the other devices, the device playing and the jam hosted or joined into `app`. Playback
    /// moving to another device or back starts the player over from what it then shows; a jam guest's
    /// player shows the jam.
    fn remote_read(&mut self, app: &mut App) {
        let Some(s) = &self.session else { return };
        let remote = s.remote();
        let guest = s.guest;
        app.library_waits_changed(s.core.library_waits());
        let jams = guest || self.root.app.settings.in_effect(|p| p.remote_control);
        let playback = s.playback();
        let e = playback.mirrored();
        let device = e.filter(|_| !guest);
        app.update_devices(|d| {
            // A guest's music is the jam's: it moves to no other device.
            d.on = remote.is_some() && !guest;
            d.linked = !self.sync.devices().is_empty();
            d.active = device.map(|e| (e.mirror.id.clone(), e.mirror.name.clone()));
            d.jam_route = remote.as_ref().map(|r| r.jam_route());
            d.jam_start = remote.as_ref().filter(|_| d.on).map(|r| match r.jam_start() {
                JamStart::Offered | JamStart::Hosting if !jams => JamStart::Unavailable,
                start => start,
            });
            d.list = remote.as_ref().filter(|_| d.on).map(|r| r.devices()).unwrap_or_default();
            d.reached = remote.as_ref().filter(|_| d.on).map(|r| r.outputs()).unwrap_or_default();
            if let Some(r) = &remote {
                let names = nori_core::remote::device_names(d.list.clone(), r.me(), crate::text::kind_words());
                d.list.iter_mut().zip(names).for_each(|(x, name)| x.name = name);
            }
            let jam = remote.as_ref().filter(|_| jams).and_then(|r| r.jam_view().map(|v| (v, r.jam_added())));
            (d.jam, d.added) = jam.map_or_else(Default::default, |(v, added)| (Some(v), added));
        });
        let d = &mut app.devices;
        d.remote_songs_offered = d.jam.as_ref().is_some_and(|j| j.hosting) && remote.as_ref().is_some_and(|r| r.clone().jam_remote_songs_offered());
        d.controls = e.filter(|_| guest).and_then(|e| e.jam_controls());
        let moved = e.is_some() != self.playback.mirrored().is_some();
        d.modes = device.and_then(|e| e.mirror.modes.clone());
        d.hearts = device.map(|e| e.rows.iter().map(|r| (nori_core::Keyed::key(&r.song), r.song.starred)).collect()).unwrap_or_default();
        if let Some(v) = e.and_then(|e| e.volume()) {
            app.volume = v;
        }
        if moved {
            if e.is_none() {
                app.volume = s.volume();
            }
            self.queue = None;
            self.heard = None;
            app.heard(None);
        }
        // The system's media controls follow a jam's playback; another device's they do not show.
        if moved || (e.is_some() && playback.shown_to_system()) {
            s.mpris_changed();
        }
        self.playback = playback;
    }

    /// The device playing while it is another one, which the controls reach.
    fn there(&self) -> Option<&Elsewhere> {
        match &self.playback {
            Playback::There(e) => Some(e),
            _ => None,
        }
    }

    /// Reads the playback the player shows into `app`: this computer's, the device's playing elsewhere
    /// or the jam's, with its queue, copying strings only when the song or the queue changed.
    fn follow(&mut self, app: &mut App) {
        let Some(s) = &self.session else { return };
        let devices_open = app.full && app.panel == Panel::Devices;
        s.output_picker(devices_open);
        app.devices.show_offline = !s.guest;
        // A guest follows its jam all along.
        if let Some(r) = s.remote().filter(|_| !s.guest) {
            r.watch(devices_open);
        }
        // The panel lists who waits: they are not asked about over the page too.
        if let Some(r) = s.remote().filter(|_| devices_open && app.devices.jam.as_ref().is_some_and(|j| !j.asked.is_empty())) {
            r.jam_seen();
        }
        let now = s.now();
        let on = crate::app::MusicClock::read();
        app.follow_now(Now { state: now.state, position_ms: now.position_ms, at: on.instant(now.at), fading_until: now.fading_until.map(|u| on.instant(u)), speed: now.pace, mixing: now.mixing, mix_in_ms: now.mix_in_ms, mix_out: now.mix_out, buffering: now.buffering });
        let id = now.song.as_ref().map(nori_core::Keyed::key);
        let stale = s.queue_stale(self.queue.as_ref());
        if id != self.heard {
            self.heard = id.clone();
            app.heard(now.song);
            app.lyrics_now(s.lyrics_heard(id));
        } else if stale || now.song.as_ref().map(|s| &s.title) != app.song.as_ref().map(|s| &s.title) {
            // The queue's records may have changed (a seal corrected), or a station plays its next track.
            app.heard(now.song);
        }
        if stale {
            let q = s.queue_shown(self.queue.as_ref());
            app.queue_now(crate::app::Queued { view: q.view.clone(), songs: q.songs.clone(), previous: q.previous.clone() });
            app.queue_from = q.rows.from.clone();
            app.queue_next = (q.rows.next_songs, q.rows.next_seconds);
            self.queue = Some(q);
        }
        let here = matches!(self.playback, Playback::Here);
        match &self.heard {
            Some(id) if here && app.transition_shown() => {
                let (note, mixed_in) = self.root.app.transition_notes(now.index, id, app.now.mixing);
                if note != app.transition {
                    app.transition = note;
                }
                app.mixed_in = mixed_in;
            }
            _ if !here => {
                app.transition = None;
                app.mixed_in = None;
            }
            _ => {}
        }
        if app.lyrics_shown() {
            self.lyrics_step(app);
        }
    }

    /// Advances the lyrics clock and schedules its next wake.
    fn lyrics_step(&self, app: &mut App) {
        let Some(l) = app.lyrics.found() else {
            app.lyrics_wake = None;
            return;
        };
        let now = Instant::now();
        let force = app.lyrics_wake.is_some_and(|t| t <= now);
        let (_, wait) = l.advance(app.now.position(now), app.effective.lyrics_sweep, force);
        app.lyrics_wake = wait.map(|ms| now + std::time::Duration::from_millis(ms));
    }

    fn carry_out(&mut self, app: &mut App) {
        // A command can add one: a provider turned on is added at once.
        while !app.cmds.is_empty() {
            for c in std::mem::take(&mut app.cmds) {
                self.carry(app, c);
            }
        }
        // Jams nearby are looked for only while Join a jam or the devices panel is open.
        let joining = matches!(app.overlay, Some(crate::app::Overlay::Join { .. })) || (app.full && app.panel == Panel::Devices && !app.guest());
        if joining != self.jams_looked {
            self.sync.jam_look(joining);
            self.jams_looked = joining;
        }
        // A payment not confirmed yet is asked for only while the Support page is shown.
        let supporting = app.view == View::Support;
        if self.supporting && !supporting {
            nori_host::support::left();
        }
        self.supporting = supporting;
        // The core warms the songs ahead's lyrics only while the panel is shown.
        let viewed = app.lyrics_shown();
        if let (Some(s), true) = (&self.session, viewed != self.lyrics_viewed) {
            s.lyrics_view(viewed);
            self.lyrics_viewed = viewed;
        }
    }

    fn carry(&mut self, app: &mut App, c: Cmd) {
        crate::term::debug!("carried out {}", c.brief());
        match c {
            Cmd::Quit => {
                app.quit = true;
                return;
            }
            Cmd::Mouse(on) => {
                crate::term::set_mouse(on);
                self.root.app.settings.keep_app_value(own::MOUSE, on.to_string());
                app.mouse = on;
                app.settings.invalidate();
                return;
            }
            Cmd::Device(name) => {
                if app.settings.own.device == name {
                    return;
                }
                let device = (!name.is_empty()).then(|| name.clone());
                // A --device override, including changes to it, lasts for this run only.
                if let Some(Output::Card(current)) = &mut self.o.output {
                    current.clone_from(&device);
                } else {
                    self.root.app.settings.keep_app_value(own::DEVICE, name.clone());
                }
                app.settings.own.device.clone_from(&name);
                app.settings.invalidate();
                if self.o.output != Some(Output::Silent) {
                    app.output_selected(name);
                    if let Some(session) = &self.session {
                        session.engine.select_output(device);
                    }
                }
                return;
            }
            Cmd::Paint(on) => {
                self.root.app.settings.keep_app_value(own::PAINT, on.to_string());
                app.paint = on;
                app.retheme();
                app.settings.invalidate();
                return;
            }
            Cmd::Images(on) => {
                self.root.app.settings.keep_app_value(own::IMAGES, on.to_string());
                app.images = on;
                app.settings.invalidate();
                if on && self.art.is_none() {
                    let picker = self.picker.clone().unwrap_or_else(Picker::halfblocks);
                    app.protocol = protocol_name(picker.protocol_type());
                    self.art = Some(Art::new(picker));
                }
                if !on {
                    self.art = None;
                    self.tickets.clear();
                }
                app.say(if on { tr("Covers on (from the next song; restart to fetch covers again)") } else { tr("Covers off") }, false);
                return;
            }
            Cmd::OfferSignIn => {
                let Some(offer) = self.session.as_ref().map(|s| s.client.sign_in_offer()) else { return };
                return self.offer_sign_in(app, offer);
            }
            Cmd::Plugin(c) => return self.plugin(app, c),
            Cmd::Sync(c) => return self.sync_cmd(app, c),
            Cmd::Backup { restore: false, path, password } => {
                let tx = self.tx.clone();
                return self.root.make_backup(path.into(), password, move |r| {
                    let _ = tx.send(Msg::BackedUp(r));
                });
            }
            Cmd::Backup { restore: true, path, password } => {
                let tx = self.tx.clone();
                return self.root.restore_backup(path.into(), password, move |r| {
                    let _ = tx.send(Msg::Restored(r.map(Box::new)));
                });
            }
            Cmd::SignInWindow => {
                #[cfg(feature = "sign-in-window")]
                {
                    let (Some(account), Some(crate::app::Overlay::Account { kind, ways, flow, .. })) = (self.signing(), &mut app.overlay) else { return };
                    if self.sign_in_window.as_mut().is_some_and(|w| w.open_now()) {
                        return;
                    }
                    let Some(start) = crate::app::sign_in_page(ways, flow).map(str::to_string) else {
                        app.sign_in_window_failed(crate::app::NoWindow::Unavailable);
                        return;
                    };
                    let tx = self.tx.clone();
                    let title = crate::text::provider_sign_in(&crate::text::provider_of(&app.settings.own.kinds, kind).name);
                    let proxy = app.prefs.active_server().and_then(|p| p.proxy.clone());
                    let opened = nori_sign_in_window::SignInWindow::open(app.settings.own.kinds.clone(), kind.clone(), title, start, proxy, move |id, result| {
                        let result = result.map(|cookies| cookies.map(|cookies| account.sign_in(cookies)));
                        let _ = tx.send(Msg::SignInWindowDone { id, result });
                    });
                    match opened {
                        Ok(window) => {
                            self.sign_in_window = Some(window);
                            flow.on(SignInEvent::Sent);
                        }
                        Err(why) => app.sign_in_window_failed(why),
                    }
                }
                #[cfg(not(feature = "sign-in-window"))]
                app.sign_in_window_failed(crate::app::NoWindow::Unavailable);
                return;
            }
            Cmd::SignInCode => {
                let Some(account) = self.signing() else { return };
                self.codes += 1;
                let client = account.client().clone();
                let heard = Heard { account, tx: self.tx.clone(), code: self.codes };
                self.code = Some((self.codes, client.sign_in_with_code(Arc::new(heard))));
                return;
            }
            Cmd::SignIn(cookies) => {
                let (Some(account), tx) = (self.signing(), self.tx.clone()) else { return };
                nori_host::spawn("nori-sign-in", move || {
                    let _ = tx.send(Msg::SignedIn(account.sign_in(cookies)));
                });
                return;
            }
            Cmd::SignOut => {
                let (Some(account), tx) = (self.signing(), self.tx.clone()) else { return self.reopen(app) };
                nori_host::spawn("nori-sign-out", move || {
                    account.sign_out();
                    let _ = tx.send(Msg::SignedOut);
                });
                return;
            }
            Cmd::StopReminding => {
                if let Some(s) = &self.session {
                    s.client.stop_reminding();
                }
                return;
            }
            Cmd::RepairSaid => return self.root.app.settings.repair_said(),
            Cmd::JoinJam(link) => {
                let (http, tx, remote, settings) = (self.root.http(), self.tx.clone(), self.session.as_ref().and_then(|s| s.remote()), self.root.app.settings.clone());
                nori_host::spawn("nori-jam-join", move || {
                    let joined = nori_host::jam_join(http, &settings, link, &nori_host::device_name(), remote);
                    let _ = tx.send(Msg::Joined(joined.map_err(|e| crate::text::jam_join_failed(&e))));
                });
                return;
            }
            Cmd::ImportCert { profile, path, password } => {
                app.cert_imported(nori_core::cert::import_client_cert_file(self.root.data(), *profile, std::path::Path::new(&path), password));
                return;
            }
            Cmd::SaveProfile { draft, asked } => {
                match !asked && self.sync.asks_address((*draft).clone()) {
                    true => app.address_asked(*draft),
                    false => app.log_in(*draft, nori_core::providers::AfterAdding::Remind),
                }
                return;
            }
            Cmd::Login(draft) => {
                let (root, tx) = (self.root.clone(), self.tx.clone());
                let how = if app.login.editing.is_some() { nori_core::settings::SignIn::Edited } else { nori_core::settings::SignIn::Added };
                std::thread::spawn(move || {
                    let _ = tx.send(Msg::LoggedIn(crate::backend::check_login(&root, *draft, how)));
                });
                return;
            }
            Cmd::CheckDownloadLocation(parent) => {
                let (root, tx) = (self.root.clone(), self.tx.clone());
                let worker = std::thread::Builder::new().name("nori-download-location".into()).spawn(move || {
                    let result = root.download_location(parent.as_deref().map(std::path::Path::new));
                    let _ = tx.send(Msg::DownloadLocationChecked(result.map(|count| (parent, count))));
                });
                if let Err(e) = worker {
                    app.handle(Msg::DownloadLocationChecked(Err(e)));
                }
                return;
            }
            Cmd::SetDownloadLocation { parent, move_existing } => {
                let (root, tx) = (self.root.clone(), self.tx.clone());
                let worker = std::thread::Builder::new().name("nori-download-location".into()).spawn(move || {
                    let result = root.set_download_location(parent.as_deref().map(std::path::Path::new), move_existing);
                    let _ = tx.send(Msg::DownloadLocationSet(result));
                });
                if let Err(e) = worker {
                    app.handle(Msg::DownloadLocationSet(Err(e)));
                }
                return;
            }
            Cmd::QueueSetting(name, value) => match (&self.session, self.there()) {
                (Some(s), Some(_)) => return s.queue_setting(&name, &value),
                _ => return self.carry(app, Cmd::Setting(name, value)),
            },
            Cmd::Setting(name, value) => {
                // The first screen has no session, and its plugins' switch still works.
                let changed = match &self.session {
                    Some(s) => s.setting(&name, &value),
                    None => self.root.app.settings.edit_by_name(&name, &value),
                };
                if changed.is_none() {
                    app.say(format!("{name}: not a setting"), true);
                }
                if name == "language" {
                    if let Some(p) = self.root.app.settings.current() {
                        crate::i18n_gen::set_language(p.language.resolve(&nori_core::settings::system_locale_from_env()));
                    }
                }
                prefs_changed(app);
                // nori's own casting may have been switched: the devices button follows it.
                if name == "castDevices" {
                    app.devices.finds = self.root.plugins().host.finds_outputs();
                }
                if matches!(name.as_str(), "sync" | "syncServer") {
                    self.sync.settings_changed();
                    self.sync_read(app);
                }
                // Remote control or jams may have come or gone.
                self.remote_read(app);
                return;
            }
            Cmd::Keep(pref) => {
                self.root.app.settings.update(|p| p.list_prefs.insert(pref.key, pref.value));
                return prefs_changed(app);
            }
            Cmd::EditProfile(id) => return app.edit_profile(&id),
            Cmd::RenameProfile(id, name) => {
                nori_host::profile_renamed(&self.root.app.settings, &id, &name);
                return prefs_changed(app);
            }
            Cmd::Scrobbler { profile, change } => {
                let settings = &self.root.app.settings;
                match change {
                    crate::app::ScrobblerChange::Itself(on) => nori_host::server_scrobble_switched(settings, &profile, on),
                    crate::app::ScrobblerChange::Switch { id, on } => nori_host::scrobbler_switched(settings, &profile, &id, on),
                    crate::app::ScrobblerChange::Remove(id) => nori_host::scrobbler_removed(settings, &profile, &id),
                    crate::app::ScrobblerChange::SignIn(form) => {
                        let (Some(s), tx) = (&self.session, self.tx.clone()) else { return };
                        let client = s.client.clone();
                        nori_host::spawn("nori-scrobbler", move || {
                            let account = nori_core::transport::block_on(client.sign_in_scrobbler(*form));
                            let _ = tx.send(Msg::ScrobblerSignedIn { profile, account });
                        });
                        return;
                    }
                    crate::app::ScrobblerChange::Approve(form) => {
                        let (Some(s), tx) = (&self.session, self.tx.clone()) else { return };
                        let client = s.client.clone();
                        nori_host::spawn("nori-scrobbler", move || {
                            let approval = nori_core::transport::block_on(client.scrobbler_approval((*form).clone()));
                            let _ = tx.send(Msg::ScrobblerApproval { profile, form, approval });
                        });
                        return;
                    }
                }
                return prefs_changed(app);
            }
            Cmd::NewGroup(name) => {
                nori_host::group_made(&self.root.app.settings, &name);
                return prefs_changed(app);
            }
            Cmd::Grouped { onto, id, name } => {
                nori_host::profiles_grouped(&self.root.app.settings, &onto, &id, &name);
                return prefs_changed(app);
            }
            Cmd::ProfileIcon(id, icon) => {
                nori_host::profile_icon_set(&self.root.app.settings, &id, icon);
                return prefs_changed(app);
            }
            Cmd::PlaybackOnly { group, member, on } => {
                match nori_host::group_playback_only(&self.root.app.settings, &group, &member, on) {
                    Ok(changed) => {
                        prefs_changed(app);
                        if changed == Some(true) { self.reopen_here(app); }
                    }
                    Err(e) => {
                        nori_core::alog::info(&format!("changing a group member's role: {e}"));
                        app.say(crate::text::profiles_unsaved(), true);
                    }
                }
                return;
            }
            Cmd::SourcesShown(id, on) => {
                nori_host::sources_shown(&self.root.app.settings, &id, on);
                return prefs_changed(app);
            }
            Cmd::ProfilePicture(id, path) => {
                match self.root.profile_picture_picked(&id, std::path::Path::new(&path)) {
                    Ok(()) => prefs_changed(app),
                    Err(e) => app.say(crate::text::picture_error(e), true),
                }
                return;
            }
            change @ (Cmd::PlaceProfile { .. } | Cmd::PairPlayback { .. }) => {
                use nori_core::settings::InUseAfter;
                let settings = &self.root.app.settings;
                let (result, id, emptied) = match change {
                    Cmd::PlaceProfile { id, to, emptied } => (nori_host::profile_placed(settings, &id, to, &emptied), id, emptied),
                    Cmd::PairPlayback { id, target } => {
                        let Some(p) = app.prefs.servers.iter().find(|p| p.id == target) else { return prefs_changed(app) };
                        let name = crate::text::profile_label(p, &app.settings.own.kinds);
                        if let Some(session) = &self.session { session.keep_before_pairing(&target); }
                        (nori_host::playback_paired(settings, &id, &target, &name), id, Vec::new())
                    }
                    _ => unreachable!(),
                };
                let after = match result {
                    Ok(Some(after)) => after,
                    Ok(None) => return prefs_changed(app),
                    Err(e) => {
                        nori_core::alog::info(&format!("moving a profile: {e}"));
                        return app.say(crate::text::profiles_unsaved(), true);
                    }
                };
                // The session open on a group that goes closes before its rows do.
                if after == InUseAfter::Went {
                    self.opening = None;
                    if let Some(s) = self.session.take() {
                        s.close_for(None);
                    }
                }
                self.root.groups_removed(&emptied);
                prefs_changed(app);
                match after {
                    InUseAfter::Same => {}
                    InUseAfter::Joined => {
                        self.profile_saved(app, &id);
                        // The group's facts count the member it took too.
                        if app.view == View::Settings {
                            app.cmds.push(Cmd::Load(crate::backend::Req::Facts));
                        }
                    }
                    InUseAfter::Reopens => self.reopen_here(app),
                    InUseAfter::Went => match self.root.app.settings.current().and_then(|p| p.active_server().cloned()) {
                        Some(next) => self.open(app, next, None, View::Settings),
                        None => app.session_ended(),
                    },
                }
                return;
            }
            Cmd::RemoveProfile(id) => {
                // The session open on it closes before its rows go.
                let active = self.root.app.settings.current().and_then(|p| p.active_server().cloned()).filter(|p| p.id == id);
                if active.is_some() {
                    self.opening = None;
                    if let Some(s) = self.session.take() {
                        s.close_for(None);
                    }
                }
                match self.root.remove_profile(&id) {
                    Ok(ProfileRemoved::Elsewhere) => prefs_changed(app),
                    Ok(ProfileRemoved::Opens(next)) => self.open(app, *next, None, View::Settings),
                    Err(e) => {
                        nori_core::alog::info(&format!("removing a profile: {e}"));
                        app.say(crate::text::profiles_unsaved(), true);
                        // Still saved: it opens again.
                        if let Some(p) = active {
                            self.open(app, p, None, View::Settings);
                        }
                    }
                    Ok(ProfileRemoved::Last) => {
                        prefs_changed(app);
                        app.session_ended();
                    }
                }
                return self.sync_read(app);
            }
            Cmd::ChooseIdentity(index) => {
                let (Some(account), tx) = (self.signing(), self.tx.clone()) else { return };
                nori_host::spawn("nori-identity", move || {
                    let _ = tx.send(Msg::IdentityChosen(account.choose_identity(index).map_err(|e| crate::text::net_error(&e))));
                });
                return;
            }
            Cmd::ReportCrash(crash) => {
                let source = self.session.as_ref().map(|s| s.account().client().core().source_report()).unwrap_or_default();
                nori_host::desktop::open_in_browser(&nori_host::desktop::folder::Client::Terminal.crash_issue_link(source, crash));
                return;
            }
            Cmd::OpenShared(link) => return self.open_shared(app, link),
            Cmd::SwitchServer(id) => {
                let settings = &self.root.app.settings;
                let Some(p) = nori_host::profile_picked(settings, &id) else { return };
                prefs_changed(app);
                return self.open(app, p, None, View::Home);
            }
            _ => {}
        }
        let Some(s) = &self.session else { return };
        match c {
            Cmd::Load(req) => {
                if req == crate::backend::Req::Home {
                    app.home.rev = self.root.plugins().host.home_rev();
                }
                s.load(req)
            }
            Cmd::Play { songs, start, shuffle, from } => s.play(songs, start, shuffle, from),
            Cmd::PlayFetch(what, shuffle) => s.play_later(what, shuffle),
            Cmd::Enqueue(songs, next) => s.enqueue(songs, next),
            Cmd::EnqueueFetch(what, next) => s.enqueue_later(what, next),
            Cmd::Toggle => s.toggle(),
            Cmd::Next => s.next(),
            Cmd::Previous => s.previous(),
            Cmd::Seek(ms) => s.seek(ms),
            Cmd::Volume(v) => {
                s.set_volume(v);
                // A guest's volume is this computer's, while the player shows the jam.
                if !matches!(self.playback, Playback::There(_)) {
                    self.root.app.settings.keep_app_value(own::VOLUME, s.volume().to_string());
                }
                app.volume = v;
                app.settings.invalidate();
            }
            Cmd::Jump(i) => s.jump(i),
            Cmd::Remove(i) => s.remove(i),
            Cmd::Undo => s.undo(),
            Cmd::RestoreQueue(id) => s.restore_previous(id),
            Cmd::DismissQueue(id) => s.dismiss_previous(id, false),
            Cmd::Clear => s.clear_upcoming(),
            Cmd::Move(from, to) => s.move_song(from, to),
            Cmd::Shuffle(on) => s.shuffle(on),
            Cmd::CycleRepeat => {
                s.cycle_repeat();
                app.say(crate::text::repeat(s.now().repeat), false);
            }
            Cmd::Download(songs) => s.download(songs),
            Cmd::ReadDownloads(ids) => {
                let states = s.download_states(&ids);
                app.knows_downloads(ids, states);
            }
            Cmd::Sleep(choice) => s.sleep_pick(choice),
            Cmd::ExcludeFromMixes(key, on) => match s.core.mix_excluded_set(key.clone(), on) {
                Ok(()) if on => _ = app.excluded.insert(key),
                Ok(()) => _ = app.excluded.remove(&key),
                Err(e) => app.say(e.to_string(), true),
            },
            Cmd::AddToPlaylist { playlist, songs } => {
                let said = crate::text::added_to(&playlist.name);
                self.playlist_change(s, app, playlist, nori_host::session::PlaylistChange::Add { songs }, said, None);
            }
            Cmd::NewPlaylist { name, songs } => self.playlist_made(s, name, songs),
            Cmd::ImportPlaylist { serial, name, link, list, picks } => {
                let (handle, tx, id) = (nori_host::session::Handle::clone(s), self.tx.clone(), s.id);
                nori_host::spawn("nori-import-create", move || {
                    let send = |m: Msg| {
                        let _ = tx.send(Msg::From(id, Box::new(m)));
                    };
                    let made = handle.playlist_import_make(name.clone(), link, list, picks);
                    send(Msg::ImportMade(serial, made.is_ok()));
                    match made {
                        Ok(()) => {
                            send(Msg::Note { text: crate::text::created(&name), error: false });
                            send(Msg::Reload(crate::backend::Req::Playlists));
                        }
                        Err(e) => send(Msg::Note { text: crate::text::net_error(&e), error: true }),
                    }
                });
            }
            Cmd::SyncPlaylist(playlist) => self.on_thread(s, "nori-import-sync", move |h| Msg::Synced(playlist.clone(), h.playlist_import_update(playlist).map_err(|e| crate::text::net_error(&e)))),
            Cmd::ImportAnswer { serial, playlist, asked, picks } => {
                let chosen = picks.iter().any(|p| matches!(p, nori_core::m3u::ImportPick::Found { .. }));
                let (handle, tx, id) = (nori_host::session::Handle::clone(s), self.tx.clone(), s.id);
                nori_host::spawn("nori-import-answer", move || {
                    let send = |m: Msg| {
                        let _ = tx.send(Msg::From(id, Box::new(m)));
                    };
                    let (text, reload) = (crate::text::added_to(&playlist.name), crate::backend::Req::Playlist(playlist.id.clone(), nori_core::sources::playlist_at(&playlist)));
                    let answered = handle.playlist_import_answer(playlist, asked, picks);
                    send(Msg::ImportMade(serial, answered.is_ok()));
                    match answered {
                        Ok(()) if chosen => {
                            send(Msg::Note { text, error: false });
                            send(Msg::Reload(reload));
                        }
                        Ok(()) => {}
                        Err(e) => send(Msg::Note { text: crate::text::net_error(&e), error: true }),
                    }
                });
            }
            Cmd::ImportLink { serial, link } => self.on_thread(s, "nori-link-read", move |h| Msg::ImportRead(serial, h.playlist_link_read(link).map_err(|e| crate::text::net_error(&e)))),
            Cmd::ImportMatch { serial, songs, from } => self.on_thread(s, "nori-import-match", move |h| Msg::ImportMatched(serial, from, h.playlist_link_match(songs, from).map_err(|e| crate::text::net_error(&e)))),
            Cmd::StandIns { serial, row, entry, query } => self.on_thread(s, "nori-stand-ins", move |h| Msg::StandIns(serial, row, h.playlist_import_candidates(entry, query).map_err(|e| crate::text::net_error(&e)))),
            Cmd::ImportFile(path) => {
                let tx = self.tx.clone();
                nori_host::spawn("nori-import-file", move || {
                    let path = std::path::PathBuf::from(path);
                    let _ = tx.send(Msg::ImportFile(nori_host::read_picked(&path).map(|bytes| nori_core::m3u::playlist_file_at(&path, bytes)).map_err(|e| e.to_string())));
                });
            }
            Cmd::PlaylistDetails { playlist, name, picture } => self.playlist_change(s, app, playlist, nori_host::session::PlaylistChange::Details { name, cover: None }, crate::i18n_gen::tr("Playlist saved").into(), picture),
            Cmd::StationAdd { name, url } => self.on_thread(s, "nori-station", move |h| {
                station_changed(h.station_create(name, url))
            }),
            Cmd::StationDelete(station) => self.on_thread(s, "nori-station", move |h| {
                station_changed(h.station_delete(station))
            }),
            Cmd::EditPlaylist { playlist, change, said } => self.playlist_change(s, app, playlist, change, said, None),
            Cmd::RedrawMix(mix) => {
                let (client, tx, id) = (s.client.clone(), self.tx.clone(), s.id);
                nori_host::spawn("nori-mix", move || {
                    block_on(client.mix_ensure(mix.clone(), true));
                    let _ = tx.send(Msg::From(id, Box::new(Msg::Reload(crate::backend::Req::Mix(mix)))));
                });
            }
            Cmd::SaveMix { title, songs } => {
                let (client, handle, tx, id) = (s.client.clone(), nori_host::session::Handle::clone(s), self.tx.clone(), s.id);
                nori_host::spawn("nori-save-mix", move || {
                    use nori_core::cache_policy::{Page, Read};
                    let send = |m: Msg| {
                        let _ = tx.send(Msg::From(id, Box::new(m)));
                    };
                    // Named after the mix, counted on where the account has that name (`saved_mix_name`).
                    let names = match block_on(client.read_now(Read::PlaylistList)) {
                        Ok(Page::Playlists { v }) => v.into_iter().map(|p| p.name).collect(),
                        _ => Vec::new(),
                    };
                    let name = nori_core::menus::saved_mix_name(title, names);
                    match handle.playlist_make(name.clone(), songs) {
                        Ok(()) => {
                            send(Msg::Note { text: crate::text::created(&name), error: false });
                            send(Msg::Reload(crate::backend::Req::Playlists));
                        }
                        Err(e) => send(Msg::Note { text: crate::text::net_error(&e), error: true }),
                    }
                });
            }
            Cmd::LookForOffer => {
                let (h, tx, id) = ((**s).clone(), self.tx.clone(), s.id);
                nori_host::spawn("nori-offer", move || {
                    let kept = h.queue_offer_kept();
                    let _ = tx.send(Msg::From(id, Box::new(Msg::Offer(kept.clone()))));
                    let found = h.queue_offer();
                    if found != kept {
                        let _ = tx.send(Msg::From(id, Box::new(Msg::Offer(found))));
                    }
                });
            }
            Cmd::TakeOffer(offer) => s.queue_offer_closed(offer, true),
            Cmd::DismissOffer(offer) => s.queue_offer_closed(offer, false),
            Cmd::ShuffleAlbums => self.shuffled(s, None),
            Cmd::ShuffleSongs { starred, filter } => self.shuffled(s, Some((starred, filter))),
            Cmd::DownloadFetch(what) => s.download_later(what),
            Cmd::DownloadRemove(ids) => {
                s.downloads_remove(&ids);
                s.load(crate::backend::Req::Downloads);
            }
            Cmd::DownloadAnswered(id, yes) => s.download_answered(id, yes),
            Cmd::DownloadStop(ids) => {
                s.downloads_stop(&ids);
                s.load(crate::backend::Req::Downloads);
            }
            Cmd::DownloadStopAll => {
                s.downloads_stop_all();
                s.load(crate::backend::Req::Downloads);
            }
            Cmd::DownloadRetryFailed => {
                s.downloads_retry_failed();
                s.load(crate::backend::Req::Downloads);
            }
            Cmd::Share { kind, source, id, name, lasts, downloads, in_nori } => {
                let (client, tx, at) = (s.client.clone(), self.tx.clone(), s.id);
                nori_host::spawn("nori-share", move || {
                    let link = block_on(client.share(source, kind, id, name, nori_core::share::ShareSet { lasts, downloadable: downloads, in_nori })).ok();
                    let _ = tx.send(Msg::From(at, Box::new(Msg::Shared(link))));
                });
            }
            Cmd::Star(nori_core::client::Starrable::Song, key, on) => s.star_song(key, on, self.there()),
            Cmd::Star(kind, key, on) => s.star(key.source, kind, key.id, on),
            Cmd::Pick(device) => {
                if let Some(r) = s.remote() {
                    r.pick(device);
                }
            }
            Cmd::Disconnect(device) => {
                if let Some(r) = s.remote() {
                    r.disconnect(device);
                }
            }
            Cmd::Connect(device) => {
                if let Some(r) = s.remote() {
                    r.connect(device);
                }
            }
            Cmd::CastOn(output) => {
                if let Some(r) = s.remote() {
                    r.cast_on(output);
                }
            }
            Cmd::JamStart => s.jam_open(),
            Cmd::JamEnd => {
                if let Some(r) = s.remote() {
                    r.jam_close();
                }
            }
            Cmd::JamDecide(request, accept) => {
                if let Some(r) = s.remote() {
                    r.jam_act(Op::Decide { request, accept });
                }
            }
            Cmd::LeaveJam => s.jam_leave(),
            Cmd::JamAlong(on) => {
                if let Some(r) = s.remote() { r.jam_along(on); }
            }
            Cmd::JamAskFirst(on) => {
                if let Some(r) = s.remote() { r.jam_ask_first(on); }
            }
            Cmd::JamNearby(on) => {
                if let Some(r) = s.remote() { r.jam_nearby(on); }
            }
            Cmd::JamAdmit(member, accept) => {
                if let Some(r) = s.remote() { r.jam_act(Op::Admit { member, accept }); }
            }
            Cmd::JamAnswer(op) => {
                if let Some(r) = s.remote() { r.jam_answer(*op); }
            }
            Cmd::JamRemoteSongs(on) => {
                if let Some(r) = s.remote() { r.jam_remote_songs(on); }
            }
            Cmd::JamAutoAccept(on) => {
                if let Some(r) = s.remote() { r.jam_auto_accept(on); }
            }
            Cmd::JamPeerAnswer(allow) => {
                if let Some(r) = s.remote() { r.jam_peer_answer(allow); }
            }
            Cmd::Listen(on) => {
                if let Some(r) = s.remote() {
                    r.listen(on);
                }
            }
            Cmd::Level(level, v) => sound_edited(s, app, self.root.app.settings.edit_level(level, v).map(|(e, _)| e)),
            Cmd::Graphic(i, gain) => sound_edited(s, app, self.root.app.settings.edit_graphic(i, gain).map(|(e, _)| e)),
            Cmd::Band(i, band) => sound_edited(s, app, self.root.app.settings.edit_band(i, band).map(|(e, _)| e)),
            Cmd::Sound(tool) => {
                let effect = match tool.tool().map(|t| self.root.app.settings.sound_tool(t)) {
                    Some(Ok(change)) => change.map(|c| c.effect),
                    Some(Err(e)) => {
                        app.say(crate::text::sound_error(&e), true);
                        None
                    }
                    None => None,
                };
                sound_edited(s, app, effect);
            }
            Cmd::Action(c @ nori_host::session::Chore::ClearDownloads) => {
                let (tx, id) = (self.tx.clone(), s.id);
                s.action_later(c, move || {
                    let _ = tx.send(Msg::From(id, Box::new(Msg::Reload(crate::backend::Req::Facts))));
                });
            }
            Cmd::Action(c) => s.action_later(c, || {}),
            Cmd::Curve(arrival) => s.curve_answer(arrival),
            Cmd::SoundProfiles { open } => app.sound_profiles_read(s.client.core().profiles().unwrap_or_default(), open),
            Cmd::SaveSoundProfile(name) => {
                let saved = self.root.app.settings.current().is_some_and(|p| s.client.core().profile_save_sound(name.clone(), p.sound()).is_ok());
                if saved {
                    app.sound_profile_saved(&name, s.client.core().profiles().unwrap_or_default());
                } else {
                    app.sound_profile_unsaved(name);
                }
            }
            Cmd::LoadSoundProfile(name) => {
                let profile = s.client.core().profiles().unwrap_or_default().into_iter().find(|p| p.name == name);
                let store = &self.root.app.settings;
                match (profile.and_then(|p| nori_core::settings::sound_from_json(p.json)), store.current()) {
                    (Some(sound), Some(prefs)) => {
                        let effect = store.put(prefs.with_sound(sound));
                        sound_edited(s, app, Some(effect));
                    }
                    _ => app.say(crate::i18n_gen::tr("Could not apply the sound curve"), true),
                }
            }
            Cmd::DeleteSoundProfile(name) => {
                if s.client.core().profile_delete(name).is_err() {
                    app.say(crate::text::profiles_unsaved(), true);
                }
                app.sound_profiles_read(s.client.core().profiles().unwrap_or_default(), true);
            }
            Cmd::OpenLink(url) => nori_host::desktop::open_in_browser(&url),
            Cmd::OpenSignInLink(url) => {
                let tx = self.tx.clone();
                nori_host::desktop::open_in_browser_then(url, move |opened| {
                    if !opened {
                        let _ = tx.send(Msg::Note { text: crate::i18n_gen::tr("Couldn’t open the browser. Copy the link to open it yourself.").into(), error: true });
                    }
                });
            }
            Cmd::CopyM3u(text) => copy(app, text, crate::i18n_gen::tr("M3U copied")),
            Cmd::CopyLink(text) => copy(app, text, crate::text::link_copied()),
            Cmd::CopyCode(text) => copy(app, text, crate::text::code_copied()),
            Cmd::CheckUpdate => s.update_check(true),
            Cmd::SupportGive(choice) => {
                let (client, tx) = (s.account().client().clone(), self.tx.clone());
                nori_host::spawn("nori-support-give", move || {
                    let given = nori_host::support::checkout(&client, &choice, crate::art::Day::now().southern);
                    if let Ok(Some(url)) = &given {
                        nori_host::desktop::open_in_browser(url);
                    }
                    let _ = tx.send(Msg::SupportGiven(given.map_err(|e| crate::text::support_failed(&e))));
                });
            }
            Cmd::SupportRefresh => self.support_refresh(),
            Cmd::SupportCard => {
                let (client, tx) = (s.account().client().clone(), self.tx.clone());
                nori_host::spawn("nori-support-card", move || {
                    let page = block_on(client.support_manage());
                    if let Ok(url) = &page {
                        nori_host::desktop::open_in_browser(url);
                    }
                    let _ = tx.send(Msg::SupportCard(page.map_err(|e| crate::text::support_failed(&e))));
                });
            }
            Cmd::SupportMonthly { stop } => {
                let (client, tx) = (s.account().client().clone(), self.tx.clone());
                nori_host::spawn("nori-support-monthly", move || {
                    let done = if stop { block_on(client.support_stop()).map(|s| Some(s.months)) } else { block_on(client.support_keep()).map(|_| None) };
                    let _ = tx.send(Msg::SupportMonthly(done.map_err(|e| crate::text::support_failed(&e))));
                });
            }
            Cmd::AnalyseDownloads => s.analyse_downloads(),
            Cmd::SoundPage(page, on) => s.sound_page(page, on),
            Cmd::SearchTyped(text) => {
                // The index's answer comes on its own (`Msg::Search`) when it takes longer than a frame.
                if let Some(v) = s.search_typed_soon(&text) {
                    app.search.show(v);
                }
            }
            Cmd::SearchServer(q) => {
                s.search_server(q);
            }
            Cmd::SearchMore(kind) => s.search_more(kind),
            Cmd::SearchUsed => s.search_used(),
            Cmd::SearchPick(kind) => {
                app.search.show(s.search_pick(kind));
            }
            Cmd::ClearHistory => {
                if let Err(e) = s.core.history_clear() {
                    app.say(e.to_string(), true);
                }
            }
            Cmd::LyricsRefresh => s.lyrics_refresh(),
            Cmd::Cover(art) => {
                if let Some(t) = s.cover(art, COVER_PX) {
                    self.tickets.push(t);
                    if self.tickets.len() > 4 {
                        drop(self.tickets.remove(0));
                    }
                }
            }
            Cmd::Quit | Cmd::AskAnyHost(_) | Cmd::Keep(_) | Cmd::Mouse(_) | Cmd::Images(_) | Cmd::Paint(_) | Cmd::Device(_) | Cmd::Login(_) | Cmd::SaveProfile { .. } | Cmd::ImportCert { .. } | Cmd::SwitchServer(_) | Cmd::RenameProfile(..) | Cmd::Scrobbler { .. } | Cmd::NewGroup(_) | Cmd::Grouped { .. } | Cmd::ProfileIcon(..) | Cmd::SourcesShown(..) | Cmd::PlaybackOnly { .. } | Cmd::ProfilePicture(..) | Cmd::PlaceProfile { .. } | Cmd::PairPlayback { .. } | Cmd::RemoveProfile(_) | Cmd::EditProfile(_) | Cmd::ReportCrash(_) | Cmd::ChooseIdentity(_) | Cmd::Setting(..) | Cmd::QueueSetting(..) | Cmd::CheckDownloadLocation(_) | Cmd::SetDownloadLocation { .. } | Cmd::JoinJam(_) | Cmd::OpenShared(_) | Cmd::OfferSignIn | Cmd::SignInWindow | Cmd::SignIn(_) | Cmd::SignInCode | Cmd::SignOut | Cmd::StopReminding | Cmd::RepairSaid | Cmd::Plugin(_) | Cmd::Backup { .. } | Cmd::Sync(_) => {}
        }
    }
}

/// The stations read again once a change to them was made, or why it was not.
fn station_changed(r: Result<(), nori_core::transport::NetError>) -> Msg {
    match r {
        Ok(()) => Msg::Reload(crate::backend::Req::Stations),
        Err(e) => Msg::Note { text: crate::text::net_error(&e), error: true }
    }

}

impl Runner {
    /// Changes `playlist` where it is kept, then says `said` and reads the playlists and its page again;
    /// a playlist that does not take the songs says why.
    fn playlist_change(&self, s: &Session, app: &mut App, playlist: nori_core::Playlist, mut change: nori_host::session::PlaylistChange, said: String, picture: Option<String>) {
        let (handle, tx, id) = (nori_host::session::Handle::clone(s), self.tx.clone(), s.id);
        let (prefs, kinds) = (app.prefs.clone(), app.settings.own.kinds.clone());
        let (name, page) = (playlist.name.clone(), crate::backend::Req::Playlist(playlist.id.clone(), nori_core::sources::playlist_at(&playlist)));
        let deleting = change == nori_host::session::PlaylistChange::Delete;
        let prepared = if picture.is_none() {
            let press = handle.client.clone().prepare_playlist_change(playlist.clone(), change.clone());
            if press.preview() { app.preview_playlist(&press); }
            Some(press)
        } else { None };
        nori_host::spawn("nori-playlist", move || {
            let send = |m: Msg| {
                let _ = tx.send(Msg::From(id, Box::new(m)));
            };
            if let (nori_host::session::PlaylistChange::Details { cover, .. }, Some(path)) = (&mut change, picture) {
                match nori_covers::picture::picked_file(std::path::Path::new(&path)).and_then(nori_covers::picture::playlist_picture) {
                    Ok(png) => *cover = Some(png),
                    Err(e) => return send(Msg::Note { text: crate::text::picture_error(e).into(), error: true }),
                }
            }
            let preview = prepared.as_ref().is_some_and(|p| p.preview());
            let result = match prepared {
                Some(press) => handle.send_playlist_change(press),
                None => handle.playlist_change(playlist, change),
            };
            if preview && !matches!(result, Ok(nori_host::session::PlaylistChanged::Done { .. })) {
                send(Msg::Reload(crate::backend::Req::Playlists));
                send(Msg::Reload(page.clone()));
            }
            match result {
                Ok(nori_host::session::PlaylistChanged::Done { .. }) => {
                    send(Msg::Note { text: said, error: false });
                    send(Msg::Reload(crate::backend::Req::Playlists));
                    send(if deleting { Msg::PlaylistDeleted(page) } else { Msg::Reload(page) });
                }
                Ok(nori_host::session::PlaylistChanged::Refused { why }) => {
                    let text = crate::text::playlist_refused(&name, &why, |source| crate::text::source_name(&prefs, &kinds, source));
                    send(Msg::Note { text, error: true });
                }
                Err(e) => send(Msg::Note { text: crate::text::net_error(&e), error: true }),
            }
        });
    }

    /// `ask` on its own thread with the session's handle, its answer sent back as from that session.
    fn on_thread(&self, s: &Session, name: &str, ask: impl FnOnce(&nori_host::session::Handle) -> Msg + Send + 'static) {
        let (handle, tx, id) = (nori_host::session::Handle::clone(s), self.tx.clone(), s.id);
        nori_host::spawn(name, move || {
            let _ = tx.send(Msg::From(id, Box::new(ask(&handle))));
        });
    }

    /// Reserve the selection before the worker starts, as for an album or radio request.
    fn shuffled(&self, s: &Session, listed: Option<(bool, nori_core::browse::LibraryFilter)>) {
        let (play, tx, id) = (s.pending_play(), self.tx.clone(), s.id);
        nori_host::spawn("nori-shuffle", move || {
            if let Err(e) = block_on(play.shuffle(listed)) {
                let _ = tx.send(Msg::From(id, Box::new(Msg::Note { text: crate::text::net_error(&e), error: true })));
            }
        });
    }

    /// A new playlist named `name` of `songs`, kept where the core says.
    fn playlist_made(&self, s: &Session, name: String, songs: Vec<nori_core::Song>) {
        let (handle, tx, id) = (nori_host::session::Handle::clone(s), self.tx.clone(), s.id);
        nori_host::spawn("nori-playlist", move || {
            let send = |m: Msg| {
                let _ = tx.send(Msg::From(id, Box::new(m)));
            };
            match handle.playlist_make(name.clone(), songs) {
                Ok(()) => {
                    send(Msg::Note { text: crate::text::created(&name), error: false });
                    send(Msg::Reload(crate::backend::Req::Playlists));
                }
                Err(e) => send(Msg::Note { text: crate::text::net_error(&e), error: true }),
            }
        });
    }
}

/// After a sound edit: applies its effect (None: nothing changed).
fn sound_edited(s: &Session, app: &mut App, effect: Option<u32>) {
    if let Some(effect) = effect {
        s.applied(effect);
    }
    prefs_changed(app);
}

/// The browser shows what is searched for now.
fn narrowed(app: &mut App) {
    app.settings.invalidate();
    app.dirty = true;
}

impl Runner {
    /// Asks the support service what this app has paid, off this thread; the settings keep the answer.
    /// Not reached, the book stays as it was.
    fn support_refresh(&self) {
        let Some(s) = &self.session else { return };
        let (client, tx) = (s.account().client().clone(), self.tx.clone());
        nori_host::spawn("nori-support-refresh", move || {
            nori_host::support::refresh(&client, || {
                let _ = tx.send(Msg::SupportRefreshed);
            });
        });
    }
}

fn prefs_changed(app: &mut App) {
    let settings = &app.shared.settings;
    if let (Some(p), Some(e)) = (settings.current(), settings.effective()) {
        app.prefs_changed(p, e);
    }
}

/// `m` as the open session (`open`) sent it; None for what an earlier session left in flight, and for
/// what the one opening said, kept until it is open.
fn current(open: Option<u64>, opening: &mut Option<Opening<Msg, OpenThen>>, m: Msg) -> Option<Msg> {
    match m {
        Msg::From(id, m) if Some(id) == open => Some(*m),
        Msg::From(id, m) => {
            let _ = Opening::keep(opening, id, *m);
            None
        }
        m => Some(m),
    }
}

/// What the runner's `code`th code sign-in says, as its messages; signed in, the session finishes it as
/// any sign-in.
struct Heard {
    account: nori_host::account::Account,
    tx: Sender<Msg>,
    code: u32,
}

impl nori_core::providers::code::CodeHeard for Heard {
    fn heard(&self, event: SignInEvent) {
        let _ = self.tx.send(match event {
            SignInEvent::Answered { result } => {
                self.account.signed_in(&result);
                Msg::SignedIn(result)
            }
            event => Msg::CodeStep { code: self.code, event },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not told while its other end is there, typed into or not; told once that closes.
    #[cfg(unix)]
    #[test]
    fn a_terminal_gone_is_told() {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let (mut ours, mut theirs) = (0, 0);
        // SAFETY: openpty fills in the two descriptors, owned below; the rest is optional.
        let (ours, theirs) = unsafe {
            assert_eq!(libc::openpty(&mut ours, &mut theirs, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()), 0);
            (OwnedFd::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs))
        };
        let (tx, rx) = channel();
        std::thread::spawn(move || tx.send(hung_up(theirs.as_raw_fd())));
        let mut ours = std::fs::File::from(ours);
        std::io::Write::write_all(&mut ours, b"q\n").unwrap();
        assert_eq!(rx.recv_timeout(std::time::Duration::from_millis(200)), Err(RecvTimeoutError::Timeout), "still there");
        drop(ours);
        assert_eq!(rx.recv_timeout(nori_testdir::STUCK), Ok(true));
    }
    use crate::tests::{draw, dump, key};
    use nori_core::settings::ServerKind;
    use ratatui::crossterm::event::KeyCode;

    fn saved(id: &str, name: &str) -> SavedServer {
        SavedServer { id: id.into(), name: name.into(), url: format!("http://{id}.invalid"), user: "ann".into(), ..Default::default() }
    }

    fn group(id: &str, name: &str, members: &[&str]) -> SavedServer {
        SavedServer { id: id.into(), name: name.into(), kind: ServerKind::Group, members: members.iter().map(|m| m.to_string()).collect(), ..Default::default() }
    }

    /// A runner over data in `dir` with `servers` saved, the first in use, its sessions offline on the
    /// silent output; the app it drives, opened on that profile as the terminal starts; and what the
    /// sessions send.
    fn runner(dir: &nori_testdir::TempDir, servers: Vec<SavedServer>) -> (Runner, App, Receiver<Msg>) {
        let root = Arc::new(Root::new(dir.path()));
        let mut prefs = root.open_settings().unwrap();
        prefs.remote_control = false;
        prefs.active_server_id = servers[0].id.clone();
        prefs.servers = servers;
        root.app.settings.put(prefs.clone());
        let o = Options { data: dir.path().into(), output: Some(Output::Silent), images: Some(false), mouse: Some(false), login: None, provider: None, install_plugin: None, offline: true, mpris: false, paint: Some(false), crashed: None };
        let (tx, rx) = channel();
        let told = Arc::new(crate::pairing::Told { root: root.clone(), tx: tx.clone() });
        let sync = nori_host::sync::computer(root.app.settings.clone(), told, nori_core::sync::Reach::Computer);
        let mut r = Runner { sync, shared_waiting: None, visiting: false, installing: false, not_restored: false, moved_asked: false, o, root: root.clone(), tx, session: None, waiting: None, opening: None, openings: Arc::default(), lyrics_viewed: false, jams_looked: false, mpris: None, art: None, picker: None, tickets: Vec::new(), heard: None, clock: (Default::default(), Instant::now()), repaint: false, unseen_cover: false, supporting: false, playback: Playback::Here, queue: None, #[cfg(feature = "sign-in-window")] sign_in_window: None, code: None, codes: 0, member: None };
        let mut app = App::new(root.app.clone());
        app.settings.own.kinds = root.plugins().kinds.clone();
        r.open(&mut app, prefs.active_server().cloned().unwrap(), None, View::Home);
        opened(&mut r, &mut app, &rx);
        (r, app, rx)
    }

    /// Hands the runner what the sessions send until the profile opening is open, or did not open.
    fn opened(r: &mut Runner, app: &mut App, rx: &Receiver<Msg>) {
        while r.opening.is_some() {
            let m = rx.recv_timeout(nori_testdir::STUCK).expect("the profile opened");
            r.take(app, m);
        }
        r.carry_out(app);
    }

    /// Runs what the app asked for, handing the runner what the sessions send meanwhile, until the open
    /// session sends what `wanted` takes.
    fn answered(r: &mut Runner, app: &mut App, rx: &Receiver<Msg>, wanted: impl Fn(&Msg) -> bool) {
        r.carry_out(app);
        loop {
            let m = rx.recv_timeout(nori_testdir::STUCK).expect("an answer");
            let open = r.session.as_ref().map(|s| s.id);
            let found = matches!(&m, Msg::From(id, inner) if wanted(inner) && Some(*id) == open);
            r.take(app, m);
            r.carry_out(app);
            if found {
                return;
            }
        }
    }

    #[test]
    fn output_flags_do_not_change_the_saved_output_or_open_a_silent_session() {
        let dir = nori_testdir::TempDir::new("cli-output");
        let (mut r, mut app, _rx) = runner(&dir, vec![saved("a", "One")]);
        assert!(!app.devices.picks_output());
        r.carry(&mut app, Cmd::Device("Speakers".into()));
        assert!(app.devices.output.is_empty());
        assert_eq!(r.o.output, Some(Output::Silent));

        r.o.output = Some(Output::Card(Some("Headphones".into())));
        r.carry(&mut app, Cmd::Device("DAC".into()));
        assert_eq!(r.o.output, Some(Output::Card(Some("DAC".into()))));
        assert_eq!(own::text(&r.root.app.settings, own::DEVICE).as_deref(), Some("Speakers"));

        r.o.output = None;
        app.handle(Msg::Engine(nori_engine::Event::Output { name: "USB: DAC".into() }));
        r.carry(&mut app, Cmd::Device(String::new()));
        assert_eq!(own::text(&r.root.app.settings, own::DEVICE), None);
        assert_eq!(app.devices.output, "USB: DAC", "the default could be the same DAC");
    }

    /// The settings page as the open profile has it.
    fn settings_page(r: &mut Runner, app: &mut App, rx: &Receiver<Msg>) -> String {
        app.go(View::Settings);
        answered(r, app, rx, |m| matches!(m, Msg::Data(crate::backend::Req::Facts, _)));
        draw(app, 140, 40)
    }

    /// A settings change shows at once, in the same run, also once a profile opened: a group made, a
    /// setting switched, the profile in use renamed, in the list and on the top line.
    #[test]
    fn a_settings_change_shows_at_once() {
        let dir = nori_testdir::TempDir::new("cli-runner-settings");
        let (mut r, mut app, rx) = runner(&dir, vec![saved("a", "Ann"), saved("b", "Bob")]);
        dump("settings-change-before", &settings_page(&mut r, &mut app, &rx));
        r.carry(&mut app, Cmd::NewGroup("Mine".into()));
        r.carry(&mut app, Cmd::Setting("autoMix".into(), "DJ".into()));
        r.carry(&mut app, Cmd::RenameProfile("a".into(), "Anna".into()));
        r.carry(&mut app, Cmd::ProfileIcon("a".into(), nori_core::settings::ProfileIcon::Think));
        let s = draw(&mut app, 140, 40);
        dump("settings-change-after", &s);
        assert!(s.contains("Mine  no profiles yet"), "the group made is listed:\n{s}");
        assert_eq!(app.prefs.auto_mix, nori_core::settings::AutoMixMode::Dj);
        assert!(s.contains("Anna  ann · in use") && s.lines().next().unwrap().contains("Anna"), "renamed, in the list and on the top line:\n{s}");
        assert_eq!(app.prefs.servers.iter().find(|s| s.id == "a").map(|s| s.icon), Some(nori_core::settings::ProfileIcon::Think));
        r.session.take().unwrap().close();
    }

    /// A profile removed goes as the core has it: a group's members stay profiles of their own; the profile
    /// in use closes and the first one left opens, on the page it was removed from; the last one leaves the
    /// first screen.
    #[test]
    fn a_profile_removed_gives_way() {
        let dir = nori_testdir::TempDir::new("cli-runner-remove");
        let (mut r, mut app, rx) = runner(&dir, vec![saved("a", "Ann"), saved("b", "Bob"), group("g", "Home", &["a", "b"])]);
        dump("profile-remove-before", &settings_page(&mut r, &mut app, &rx));
        let open = r.session.as_ref().map(|s| s.id);
        r.carry(&mut app, Cmd::RemoveProfile("g".into()));
        let s = draw(&mut app, 140, 40);
        dump("profile-removed-group", &s);
        assert!(s.contains("Ann  ann · in use") && s.contains("Bob  ann") && !s.contains("Ann, Bob"), "the members stay:\n{s}");
        assert_eq!(r.session.as_ref().map(|s| s.id), open, "the profile in use stays open");

        r.carry(&mut app, Cmd::RemoveProfile("a".into()));
        // The runner's own choice of page, before anything here goes anywhere.
        assert_eq!(app.view, View::Settings, "where it was removed from");
        let s = settings_page(&mut r, &mut app, &rx);
        dump("profile-removed-in-use", &s);
        assert!(s.contains("Bob  ann · in use") && !s.contains("Ann  ") && s.lines().next().unwrap().contains("Bob"), "the next one opens:\n{s}");
        assert!(r.session.as_ref().is_some_and(|s| Some(s.id) != open));

        r.carry(&mut app, Cmd::RemoveProfile("b".into()));
        let s = draw(&mut app, 140, 40);
        dump("profile-removed-last", &s);
        assert!(app.view == View::Login && r.session.is_none(), "the first screen:\n{s}");
        assert!(r.root.app.settings.current().unwrap().servers.is_empty());
    }

    /// A profile moved into the group in use joins it in place, the session open as it was; the group's
    /// last member moved out, as agreed, removes the group, which gives way to the next profile. A picture
    /// picked shows on the profile's mark; a file that is no picture is said and changes nothing.
    #[test]
    fn a_profile_moves_and_takes_a_picture() {
        use nori_core::settings::{ProfileIcon, ProfilePlace};
        let dir = nori_testdir::TempDir::new("cli-runner-place");
        let (mut r, mut app, rx) = runner(&dir, vec![group("g", "Home", &["a"]), saved("a", "Ann"), saved("b", "Bob")]);
        settings_page(&mut r, &mut app, &rx);
        let open = r.session.as_ref().map(|s| s.id);
        r.carry(&mut app, Cmd::PlaceProfile { id: "b".into(), to: ProfilePlace::Group { group: "g".into(), before: None }, emptied: Vec::new() });
        let members = |r: &Runner| r.root.app.settings.current().unwrap().servers.iter().find(|s| s.id == "g").map(|g| g.members.clone());
        assert_eq!(members(&r), Some(vec!["a".to_string(), "b".to_string()]));
        assert_eq!(r.session.as_ref().map(|s| s.id), open, "the same session, playing on");
        assert!(r.session.as_ref().unwrap().core.rules_of(&Some("b".into())).is_some(), "b is a source of the group in use");
        // Agreed to as emptying a group it no longer empties: nothing moves or goes.
        r.carry(&mut app, Cmd::PlaceProfile { id: "b".into(), to: ProfilePlace::Alone { before: None }, emptied: vec!["g".into()] });
        assert_eq!(members(&r), Some(vec!["a".to_string(), "b".to_string()]));

        // A 2 x 1 PNG.
        const PNG: [u8; 71] = [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0xf4,
            0x22, 0x7f, 0x8a, 0x00, 0x00, 0x00, 0x0e, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x42, 0xff, 0x01, 0x0f, 0xf9, 0x03, 0xfd, 0x85, 0x11, 0x99, 0x76, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let file = dir.path().join("me.png");
        std::fs::write(&file, PNG).unwrap();
        r.carry(&mut app, Cmd::ProfilePicture("a".into(), file.to_string_lossy().into()));
        let a = app.prefs.servers.iter().find(|s| s.id == "a").cloned().unwrap();
        assert_eq!(a.icon, ProfileIcon::Picture);
        assert!(nori_core::pictures::profile_picture_path(dir.path(), &a).is_some_and(|p| p.exists()), "kept under the data directory");
        std::fs::write(&file, "no picture").unwrap();
        r.carry(&mut app, Cmd::ProfilePicture("b".into(), file.to_string_lossy().into()));
        assert_eq!(app.note.as_ref().map(|n| n.0.as_str()), Some(crate::text::picture_error(nori_covers::PictureError::Unreadable)));
        assert_eq!(app.prefs.servers.iter().find(|s| s.id == "b").map(|s| s.icon), Some(ProfileIcon::Letter));

        r.carry(&mut app, Cmd::PlaceProfile { id: "a".into(), to: ProfilePlace::Alone { before: None }, emptied: Vec::new() });
        r.carry(&mut app, Cmd::PlaceProfile { id: "b".into(), to: ProfilePlace::Alone { before: Some("g".into()) }, emptied: vec!["g".into()] });
        let prefs = r.root.app.settings.current().unwrap();
        assert_eq!(prefs.servers.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["b", "a"], "the group goes, its members on their own where it stood");
        assert_eq!(prefs.active_server_id, "b");
        opened(&mut r, &mut app, &rx);
        assert!(r.session.as_ref().is_some_and(|s| Some(s.id) != open), "the next profile opens");
        r.session.take().unwrap().close();
    }

    /// A profile put into the group in use joins it in place, the session open as it was, on the page it
    /// was changed from; one taken out opens the group again there, the cursor where it was; Home is asked
    /// again once it shows: no page stands on what the group held before.
    #[test]
    fn a_member_change_keeps_the_group_where_it_was() {
        let dir = nori_testdir::TempDir::new("cli-runner-member");
        let (mut r, mut app, rx) = runner(&dir, vec![group("g", "Home", &["a"]), saved("a", "Ann"), saved("b", "Bob")]);
        // The group listed last: a page opened afresh puts its cursor on the first profile.
        let mut prefs = r.root.app.settings.current().unwrap();
        prefs.servers.rotate_left(1);
        r.root.app.settings.put(prefs);
        prefs_changed(&mut app);
        settings_page(&mut r, &mut app, &rx);
        let session = r.session.as_ref().map(|s| s.id);
        // The cursor on the group's row, as for its members picker.
        let pages = app.settings.pages(&app.prefs.clone()).to_vec();
        let at = crate::settings_view::SettingsView::lines(&pages).iter().position(|l| matches!(l, crate::settings_view::Line::Row(crate::settings_view::Row::Server { id, .. }) if id == "g")).expect("the group's row");
        app.settings.row.at = at;
        r.carry(&mut app, Cmd::PlaceProfile { id: "b".into(), to: nori_core::settings::ProfilePlace::Group { group: "g".into(), before: None }, emptied: Vec::new() });
        assert_eq!(r.session.as_ref().map(|s| s.id), session, "the same session, playing on");
        let s = draw(&mut app, 140, 40);
        dump("member-change", &s);
        assert_eq!(app.view, View::Settings, "the page it was changed from:\n{s}");
        assert_eq!(app.settings.row.at, at, "the cursor where the change was made:\n{s}");
        answered(&mut r, &mut app, &rx, |m| matches!(m, Msg::Data(crate::backend::Req::Facts, _)));
        draw(&mut app, 140, 40);
        assert_eq!(app.settings.row.at, at, "and once the group's facts are read");
        assert!(r.session.as_ref().unwrap().core.rules_of(&Some("b".into())).is_some(), "the member added is a source of the group open");
        // A member taken out opens the group again, the page and its cursor as they were.
        r.carry(&mut app, Cmd::PlaceProfile { id: "b".into(), to: nori_core::settings::ProfilePlace::Alone { before: None }, emptied: Vec::new() });
        let s = draw(&mut app, 140, 40);
        assert_eq!((app.view, app.settings.row.at), (View::Settings, at), "after a member taken out:\n{s}");
        answered(&mut r, &mut app, &rx, |m| matches!(m, Msg::Data(crate::backend::Req::Facts, _)));
        draw(&mut app, 140, 40);
        assert_eq!(app.settings.row.at, at, "and once the group's facts are read again");
        key(&mut app, KeyCode::Char('1'));
        assert!(app.cmds.contains(&Cmd::Load(crate::backend::Req::Home)), "{:?}", app.cmds);
        answered(&mut r, &mut app, &rx, |m| matches!(m, Msg::Data(crate::backend::Req::Home, _)));
        dump("member-change-home", &draw(&mut app, 140, 40));
        r.session.take().unwrap().close();
    }

    /// A plugin with shelves turned off or on, or removed on a thread of its own, has Home read again: at once
    /// where it is in view, else as it next is, and not again while nothing more changes.
    #[test]
    fn home_is_read_again_as_a_plugins_shelves_come_and_go() {
        use crate::app::{Load, PluginCmd};
        let dir = nori_testdir::TempDir::new("cli-runner-shelves");
        let (mut r, mut app, rx) = runner(&dir, vec![saved("a", "Ann")]);
        let home = || Cmd::Load(crate::backend::Req::Home);
        let host = r.root.plugins().host.clone();
        host.install(&nori_plugins::testing::fixture("companion")).unwrap();
        let id = || nori_plugins::testing::FIXTURE.to_string();
        r.carry(&mut app, home());
        app.cmds.clear();
        r.carry(&mut app, Cmd::Plugin(PluginCmd::Read));
        assert!(!app.cmds.contains(&home()), "nothing changed");
        r.carry(&mut app, Cmd::Plugin(PluginCmd::Turn(id(), false)));
        assert_eq!(app.cmds.iter().filter(|c| **c == home()).count(), 1, "in view: {:?}", app.cmds);
        r.carry_out(&mut app);

        app.go(View::Settings);
        r.carry_out(&mut app);
        app.home.shelves = Load::Ready(Vec::new());
        r.carry(&mut app, Cmd::Plugin(PluginCmd::Turn(id(), true)));
        assert!(matches!(app.home.shelves, Load::Idle) && !app.cmds.contains(&home()), "read as it next shows");
        app.go(View::Home);
        assert!(app.cmds.contains(&home()));
        r.carry_out(&mut app);
        let rev = app.home.rev;
        r.carry(&mut app, Cmd::Plugin(PluginCmd::Uninstall(id())));
        loop {
            r.carry_out(&mut app);
            // Only a read of Home takes the new one.
            if app.home.rev != rev {
                break;
            }
            let m = rx.recv_timeout(nori_testdir::STUCK).expect("Home read again once it is removed");
            r.take(&mut app, m);
        }
        r.session.take().unwrap().close();
    }

    /// Signed in as `how` says to `profile` (the core's `servers_signed_in`, as `log_in` keeps it), the
    /// login answered.
    fn signed_in(r: &mut Runner, app: &mut App, profile: SavedServer, how: nori_core::settings::SignIn) {
        let settings = &r.root.app.settings;
        let prefs = settings.current().unwrap();
        let list = nori_core::settings::ServerList { servers: prefs.servers.clone(), active_server_id: prefs.active_server_id.clone() };
        let after = nori_core::settings::servers_signed_in(list, profile.clone(), how);
        settings.put(nori_core::settings::StoredPrefs { servers: after.servers, active_server_id: after.active_server_id, ..prefs });
        r.take(app, Msg::LoggedIn(Ok(profile)));
    }

    /// A group's member edited leaves the profile in use in use, whichever it is, and the session open as
    /// it was (its music playing on); the settings show again.
    #[test]
    fn a_member_saved_keeps_the_session() {
        for open in ["g", "b"] {
            let dir = nori_testdir::TempDir::new("cli-runner-member-saved");
            let mut servers = vec![group("g", "Home", &["a"]), saved("a", "Ann"), saved("b", "Bob")];
            servers.sort_by_key(|s| s.id != open);
            let (mut r, mut app, rx) = runner(&dir, servers);
            settings_page(&mut r, &mut app, &rx);
            let session = r.session.as_ref().map(|s| s.id);
            app.login.editing = Some("a".into());
            signed_in(&mut r, &mut app, SavedServer { password: "new".into(), ..saved("a", "Ann") }, nori_core::settings::SignIn::Edited);
            let s = draw(&mut app, 140, 40);
            dump(&format!("member-saved-{open}-in-use"), &s);
            assert_eq!(r.root.app.settings.current().unwrap().active_server_id, open, "{open}: still in use");
            assert_eq!(r.session.as_ref().map(|s| s.id), session, "{open}: the same session, playing on");
            assert_eq!(app.view, View::Settings, "{open}: the settings again:\n{s}");
            r.session.take().unwrap().close();
        }
    }

    /// A group's member's menu edits it as Android's does: its form, called by it, filled with what it is
    /// saved with, Save sending it as a saved profile's; Esc goes back to the settings, as its keys say.
    #[test]
    fn a_member_is_edited_from_its_menu() {
        let dir = nori_testdir::TempDir::new("cli-runner-member-edit");
        let (mut r, mut app, rx) = runner(&dir, vec![group("g", "Home", &["a"]), saved("a", "Ann"), saved("b", "Bob")]);
        settings_page(&mut r, &mut app, &rx);
        crate::tests::select_row(&mut app, |row| matches!(row, crate::settings_view::Row::Server { id, .. } if id == "g"));
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Enter);
        let Some(crate::app::Overlay::Picker { options, .. }) = &app.overlay else { panic!("the member's menu") };
        assert_eq!(options.first().map(|(_, v)| v.as_str()), Some("edit"));
        let s = draw(&mut app, 140, 40);
        dump("member-menu", &s);
        assert!(s.contains("Edit"), "{s}");
        key(&mut app, KeyCode::Enter);
        let s = draw(&mut app, 140, 40);
        dump("member-edit-form", &s);
        assert_eq!((app.view, app.login.editing.as_deref()), (View::Login, Some("a")));
        assert!(s.contains(" Ann ") && s.contains("http://a.invalid") && s.contains(" Save ") && !s.contains(" Connect "), "its form, filled, saving:\n{s}");
        assert!(s.contains("enter save · esc back") && !s.contains("choose again"), "its keys say Esc goes back:\n{s}");
        key(&mut app, KeyCode::Esc);
        assert_eq!((app.view, app.login.editing.as_deref()), (View::Settings, None), "back to the settings");
        // Expanding the group still gives access to account shortcuts.
        crate::tests::select_row(&mut app, |row| matches!(row, crate::settings_view::Row::Server { id, .. } if id == "g"));
        key(&mut app, KeyCode::Right);
        crate::tests::select_row(&mut app, |row| matches!(row, crate::settings_view::Row::Server { id, .. } if id == "a"));
        key(&mut app, KeyCode::Char('m'));
        let Some(crate::app::Overlay::Picker { options, .. }) = &app.overlay else { panic!("the account's menu") };
        assert_eq!(options.first().map(|(_, v)| v.as_str()), Some("edit"));
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.login.editing.as_deref(), Some("a"));
        r.session.take().unwrap().close();
    }

    #[test]
    fn old_session_messages_dropped() {
        let note = |id| Msg::From(id, Box::new(Msg::Note { text: "x".into(), error: false }));
        let mut opening = None;
        assert!(matches!(current(Some(2), &mut opening, note(2)), Some(Msg::Note { .. })));
        assert!(current(Some(2), &mut opening, note(1)).is_none());
        assert!(current(None, &mut opening, note(1)).is_none());
        assert!(matches!(current(Some(2), &mut opening, Msg::Resize), Some(Msg::Resize)));
    }

    /// With no profile in use a nori link is played by a visitor's, which goes again where the link it was
    /// put in use for plays nothing, and stays when a later one does.
    #[test]
    fn a_nori_link_plays_with_no_profile() {
        use nori_core::share::{ShareKind, SharedAt};
        let dir = nori_testdir::TempDir::new("cli-runner-visit");
        let (mut r, mut app, rx) = runner(&dir, vec![saved("a", "Ann")]);
        r.carry(&mut app, Cmd::RemoveProfile("a".into()));
        assert_eq!((r.session.is_none(), app.view), (true, View::Login));
        let visitor = |r: &Runner| r.root.app.settings.prefs(|p| p.active_server().is_some_and(|s| nori_core::remote::is_visitor_key(&s.api_key)));
        let link = "https://app.nori.fm/share#t=s&i=s1&n=Song&u=https%3A%2F%2Fmusic.invalid%2Fshare%2Fx";
        // Offline the link's page can't be read. The browser it would open in stays closed: what the app
        // asks for next is not carried out.
        app.handle(Msg::Paste(link.into()));
        for c in std::mem::take(&mut app.cmds) {
            r.carry(&mut app, c);
        }
        assert!(visitor(&r) && r.opening.is_some());
        while visitor(&r) {
            let m = rx.recv_timeout(nori_testdir::STUCK).expect("where the link leads");
            r.take(&mut app, m);
        }
        assert!(r.session.is_none() && app.view == View::Login, "no profile again");
        assert!(app.cmds.iter().any(|c| matches!(c, Cmd::OpenLink(u) if u == "https://music.invalid/share/x")));
        app.cmds.clear();

        r.open_shared(&mut app, link.into());
        while r.session.is_none() {
            let m = rx.recv_timeout(nori_testdir::STUCK).expect("the visitor's profile opened");
            r.take(&mut app, m);
        }
        let id = r.session.as_ref().unwrap().id;
        let mut leads = |r: &mut Runner, at: SharedAt| {
            r.take(&mut app, Msg::From(id, Box::new(Msg::SharedAt(at))));
            app.cmds.clear();
        };
        leads(&mut r, SharedAt::Here { source: None, kind: ShareKind::Playlist, id: "share:x".into(), name: "Song".into() });
        leads(&mut r, SharedAt::Elsewhere { name: "Gone".into(), public: None });
        assert!(visitor(&r) && r.session.is_some(), "what the first link plays goes on");
        r.session.take().unwrap().close();
    }

    /// A profile opens on a thread of its own, its data repaired as it opens however long that takes: the
    /// terminal goes on meanwhile, and the session shows once open.
    #[test]
    fn a_profile_opens_off_the_terminals_thread() {
        let dir = nori_testdir::TempDir::new("cli-runner-opening");
        let (mut r, mut app, rx) = runner(&dir, vec![saved("a", "Ann"), saved("b", "Bob")]);
        let first = r.session.as_ref().map(|s| s.id);
        r.carry(&mut app, Cmd::SwitchServer("b".into()));
        assert!(r.session.is_none() && r.opening.is_some(), "still opening as the switch returns");
        opened(&mut r, &mut app, &rx);
        assert!(r.session.as_ref().is_some_and(|s| Some(s.id) != first) && r.opening.is_none(), "open once it said so");
        assert_eq!(r.root.app.settings.current().unwrap().active_server_id, "b");
        r.session.take().unwrap().close();
    }
}
