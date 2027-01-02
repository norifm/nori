//! Desktop-specific wording, alongside the labels shared with the terminal.

pub(crate) use nori_words::*;
use nori_host::desktop::folder::Client;
use nori_core::numbers;
use nori_core::profiles::CurveNotice;
use nori_core::settings::ServerKind;
use nori_core::transport::NetError;

/// The tray icon's menu.
pub fn tray() -> nori_mpris::TrayWords {
    nori_mpris::TrayWords { show: tr("Open nori").into(), play_pause: tr("Play/Pause").into(), next: tr("Next").into(), previous: tr("Previous").into(), quit: tr("Quit").into() }
}

/// What the desktop says of a kind of profile (nori-core's providers): the only words a provider needs
/// here.
pub struct ProviderWords {
    /// The kind's name, and what a profile of it is called without a name of its own.
    pub name: String,
    /// Under the sign-in form's title, where a plugin kind has no words of its own; nori's own kind has none:
    /// its title stands alone.
    pub note: &'static str,
    /// The login page's button.
    pub add: String,
    /// Under a profile that names no user.
    pub no_user: &'static str,
}

/// The words of `kind`, a plugin's named in its own words.
pub fn provider_of(kinds: &nori_core::providers::Kinds, kind: &ServerKind) -> ProviderWords {
    let name = provider_kind(kinds, kind);
    let (note, add, no_user) = match kind {
        ServerKind::Jellyfin => (tr("Leave user and password blank for Quick Connect."), tr("Sign In").into(), tr("Not signed in")),
        ServerKind::Subsonic => ("", tr("Sign In").into(), tr("API key")),
        ServerKind::Plugin { .. } => (tr("From a plugin."), tr("Add {name}").replace("{name}", &name), tr("Not signed in")),
        ServerKind::Local => ("", tr("Add Local files").into(), tr("On this computer")),
        ServerKind::Group => ("", tr("New group").into(), tr("No profiles yet")),
    };
    ProviderWords { name, note, add, no_user }
}

/// What a `kind` account costs, where it does.
pub fn scrobbler_cost(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match kind {
        nori_core::settings::ScrobblerKind::LastFm => tr("Needs Last.fm Pro"),
        nori_core::settings::ScrobblerKind::ListenBrainz | nori_core::settings::ScrobblerKind::LibreFm => "",
    }
}

/// The link to where a `kind` account's form finds what it asks (`scrobbler_help_page`).
pub fn scrobbler_help(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match nori_core::scrobblers::scrobbler_help_page(kind).map(|_| kind) {
        Some(nori_core::settings::ScrobblerKind::LastFm) => tr("Get an API key"),
        Some(_) => tr("Get your token"),
        None => "",
    }
}

/// What a `kind` account's address is for.
pub fn scrobbler_address_hint(kind: nori_core::settings::ScrobblerKind) -> &'static str {
    match kind {
        nori_core::settings::ScrobblerKind::ListenBrainz => tr("Empty for ListenBrainz. Maloja, Koito: their ListenBrainz API address."),
        nori_core::settings::ScrobblerKind::LibreFm => tr("Empty for Libre.fm. Another GNU FM server: its API address."),
        nori_core::settings::ScrobblerKind::LastFm => "",
    }
}

/// Who a scrobbling account is, and where, when not its kind's own service.
pub fn scrobbler_detail(a: &nori_core::settings::SavedScrobbler) -> String {
    [isolate(&a.user).into_owned(), nori_core::settings::label("", &a.url)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

pub fn all() -> &'static str {
    tr("All")
}
/// The pages an artist's about part links to, by their own names.
pub const LAST_FM: &str = "last.fm";
pub const MUSICBRAINZ: &str = "MusicBrainz";
pub fn allow() -> &'static str {
    tr("Allow")
}
// A profile's Edit page, under its form: its account, and where its plays go.
/// The first run's words: the welcome, its sign-ins, and the questions once a profile is in.
pub fn first_run() -> crate::FirstRunWords {
    crate::FirstRunWords {
        title: tr("Where's your music?").into(),
        library: tr("Your library").to_uppercase().into(),
        plugins: tr("Plugins").to_uppercase().into(),
        restore: tr("Restore a backup").into(),
        sign_in: tr("Sign in").into(),
        connect: tr("Connect").into(),
        installing: tr("Installing…").into(),
        skip: tr("Skip").into(),
        next: tr("Continue").into(),
        start: tr("Start listening").into(),
    }
}

/// Under it, for a profile whose server refuses its login.
pub fn signed_you_out(name: &str) -> String {
    tr("{name} signed you out. Sign in again to see your library and likes.").replace("{name}", &isolate(name))
}

pub const REPO_HINT: &str = "user/repo or https://…/index.json";
/// The name the ask sheet sends back when a removal of downloads is confirmed.
pub const REMOVE_DOWNLOADS: &str = "remove-downloads";

/// The name the ask sheet sends back when stopping every download is agreed to.
pub const STOP_ALL: &str = "stop-all-downloads";

/// Prefix of the request ID the ask sheet returns when a big download is agreed to.
pub const DOWNLOAD_ASK: &str = "download-ask:";

/// A batch's pace: "3.2 MB/s · 12:34 left".
pub fn pace(speed_bps: i64, eta_s: i64) -> String {
    [numbers::speed(speed_bps, "."), time_left(eta_s)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// Asks before profile `name` is removed: the question, and what goes with it; a profile that syncs goes
/// from every paired device.
pub fn remove_profile(name: &str, synced: bool) -> (String, &'static str) {
    let note = if synced { tr("It’s removed from all your devices.") } else { tr("What nori keeps for it on this computer goes with it.") };
    (tr("Remove {name}?").replace("{name}", &isolate(name)), note)
}

/// Asks before group `name` is removed; its members are kept.
pub fn remove_group(name: &str, synced: bool) -> (String, &'static str) {
    let note = if synced { tr("This group will be removed from all your devices. Its profiles will stay in nori.") } else { tr("The profiles will stay in nori. The group’s queue and mixes will be deleted.") };
    (tr("Remove {name}?").replace("{name}", &isolate(name)), note)
}

/// The dialog asking which library playback-only profile `name` plays for.
pub fn use_with(name: &str) -> String {
    tr("Use {name} with").replace("{name}", &isolate(name))
}

/// Playback-only profile `name` has no library here to play for.
pub fn needs_library(name: &str) -> String {
    tr("Add a library to use {name}").replace("{name}", &isolate(name))
}

pub fn add_profile() -> &'static str {
    tr("Add profile")
}

pub fn not_now() -> &'static str {
    tr("Not now")
}

/// Asks before removing `name`.
pub fn remove_plugin(name: &str) -> String {
    tr("Remove {name}?").replace("{name}", &isolate(name))
}

/// The install sheet's lines for `p`: what it says of itself, what it is and may reach, where it comes
/// from, and that it turns on (a new one, or one the first screen chose).
pub fn preview_note(p: &nori_plugins::PluginPreview, turns_on: bool, repos: &[nori_plugins::Repo]) -> Vec<String> {
    let c = &p.card;
    let from = p.repo.as_ref().map(|url| tr("From {name}").replace("{name}", &(nori_plugins::repo_called(url.clone(), repos.to_vec()).unwrap_or_else(|| tr("nori’s own").into())).to_string()));
    let unsigned = p.key.is_none().then(|| tr("Unsigned").to_string());
    let bluetooth = c.bluetooth.then(|| tr("Reaches Bluetooth devices.").to_string());
    c.about.iter().cloned().chain([plugin_is(&c.points, !c.overrides.is_empty()), plugin_reach(c)]).chain(bluetooth).chain(from).chain(unsigned).chain(turns_on.then(|| tr("It turns on once installed.").to_string())).filter(|l| !l.is_empty()).collect()
}

/// Where a plugin's asset stands: "12 MB, not downloaded", "Downloading, 40%".
pub fn asset_state(a: &nori_plugins::AssetLine) -> String {
    use nori_plugins::AssetState;
    match a.state {
        AssetState::Missing => tr("{value} MB, not downloaded").replace("{value}", &(a.size.div_ceil(1 << 20)).to_string()),
        AssetState::WaitingForWifi => tr("Waiting for Wi-Fi").into(),
        AssetState::Fetching { done, total } => tr("Downloading, {value}%").replace("{value}", &((done * 100).checked_div(total).unwrap_or(0)).to_string()),
        AssetState::Ready => tr("Downloaded").into(),
        AssetState::Failed => tr("Couldn’t download").into(),
    }
}

/// Each battery a device has: "80%", or "Left 80% · Right 70% · Case 50%"; empty when it said none.
pub fn battery(b: &nori_plugins::Battery) -> String {
    if let Some(s) = b.single {
        return format!("{s}%");
    }
    [(tr("Left"), b.left), (tr("Right"), b.right), (tr("Case"), b.case)].iter().filter_map(|(w, v)| v.map(|v| format!("{w} {v}%"))).collect::<Vec<_>>().join(" · ")
}

pub fn plugin_is(points: &[String], overrides: bool) -> String {
    plugin_roles(Client::Desktop, points, overrides)
}

/// Why plugins are off at this start: the `names` of those nori stopped in, or none for a start that
/// didn't finish.
pub fn plugins_safe(safe: &nori_plugins::SafeStart, names: &[String]) -> String {
    match safe {
        nori_plugins::SafeStart::Crashed { .. } => tr("nori stopped while {value} was running. It’s off now.").replace("{value}", &names.join(", ")),
        nori_plugins::SafeStart::AllOff => tr("nori didn’t finish starting last time. Plugins are off until it starts again.").into(),
    }
}

/// A plugin's level at its step: whole numbers for whole steps.
pub fn level(v: f32, step: f32) -> String {
    let places = if step >= 1.0 { 0 } else { (-step.log10()).ceil().clamp(1.0, 3.0) as usize };
    format!("{v:.places$}")
}

/// A plugin's level with `decimals` digits, then its unit.
pub fn plugin_level(v: f64, decimals: u8, unit: Option<&str>) -> String {
    let d = decimals as usize;
    match unit {
        Some(u) => format!("{v:.d$} {u}"),
        None => format!("{v:.d$}"),
    }
}

/// A plugin's status row's value; `options` name a choice's.
pub fn plugin_value(v: &nori_plugins::Value, options: &[String]) -> String {
    use nori_plugins::Value;
    match v {
        Value::Switch(on) => (if *on { tr("On") } else { tr("Off") }).into(),
        Value::Choice(i) => options.get(*i as usize).cloned().unwrap_or_default(),
        Value::Flags(f) => format!("{f:#x}"),
        Value::Level(l) => level(*l as f32, 0.01),
        Value::Text(t) => t.clone(),
    }
}

/// A repo as the core calls it; nori's own by name.
pub fn repo_name(r: &nori_plugins::Repo) -> String {
    r.name.clone().unwrap_or_else(|| tr("nori’s own").into())
}

pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest)
}

/// A repo that couldn't be read, in the browser.
pub fn repo_failed(f: &nori_plugins::RepoFailure) -> String {
    format!("{} · {}", isolate(&repo_name(&f.repo)), repo_problem(f.problem))
}

/// A group's head in the search field's preview.
pub fn preview_group(kind: nori_core::search::SearchKind) -> &'static str {
    use nori_core::search::SearchKind;
    match kind {
        SearchKind::Songs => tr("SONGS"),
        SearchKind::Albums => tr("ALBUMS"),
        SearchKind::Artists => tr("ARTISTS"),
        SearchKind::Playlists => tr("PLAYLISTS"),
    }
}

/// A kind's chip on the search page.
pub fn search_kind(kind: nori_core::search::SearchKind) -> &'static str {
    use nori_core::search::SearchKind;
    match kind {
        SearchKind::Songs => tr("Songs"),
        SearchKind::Albums => tr("Albums"),
        SearchKind::Artists => tr("Artists"),
        SearchKind::Playlists => tr("Playlists"),
    }
}

/// What the top result is, over its name.
pub fn top_kind(kind: nori_core::search::SearchKind) -> &'static str {
    use nori_core::search::SearchKind;
    match kind {
        SearchKind::Songs => tr("SONG"),
        SearchKind::Albums => tr("ALBUM"),
        SearchKind::Artists => tr("ARTIST"),
        SearchKind::Playlists => tr("PLAYLIST"),
    }
}

pub fn mixing() -> &'static str {
    tr("MIXING")
}

/// What to say about a device's AutoEQ curve, and the button's word.
pub fn curve_notice(n: &CurveNotice) -> (String, &'static str) {
    match n {
        CurveNotice::Offer { entry, .. } => (tr("{value} connected. Use its AutoEQ curve?").replace("{value}", &entry.name.to_string()), tr("Apply")),
        CurveNotice::Applied { curve, .. } => (tr("Using AutoEQ for {curve}").replace("{curve}", &curve.to_string()), tr("Undo")),
    }
}

/// A Home shelf's title.
/// A Library section's name, as the All page's shelf of it says it.
pub fn library_section(section: nori_core::settings::LibrarySection) -> &'static str {
    use nori_core::settings::LibrarySection as S;
    match section {
        S::Albums => tr("Albums"),
        S::Artists => tr("Artists"),
        S::Songs => tr("Songs"),
        S::Playlists => tr("Playlists"),
        S::Genres => tr("Genres"),
        S::Decades => tr("Decades"),
        // No shelf of the All page stands for these.
        _ => "",
    }
}

pub fn home_row(row: nori_core::settings::HomeRow) -> &'static str {
    use nori_core::settings::HomeRow;
    match row {
        HomeRow::Recent => tr("Recently played"),
        HomeRow::Newest => tr("Recently added"),
        HomeRow::NewReleases => tr("New releases"),
        HomeRow::Frequent => tr("Most played"),
        HomeRow::Starred => tr("Favorites"),
        HomeRow::Random => tr("Random"),
        HomeRow::Playlists => tr("Playlists"),
        HomeRow::TopSongs => tr("Top songs"),
    }
}

pub fn genre_sort(sort: nori_core::browse::GenreSort) -> &'static str {
    use nori_core::browse::GenreSort;
    match sort {
        GenreSort::Songs => tr("Songs"),
        GenreSort::ByName => tr("Name"),
    }
}

/// The download queue on the Downloads page: "4 to go · 1 failed", or that nothing is downloading.
pub fn download_queue(waiting: usize, failed: usize) -> String {
    let parts: Vec<String> = [(waiting > 0).then(|| tr("{waiting} to go").replace("{waiting}", &waiting.to_string())), (failed > 0).then(|| tr("{failed} failed").replace("{failed}", &failed.to_string()))].into_iter().flatten().collect();
    if parts.is_empty() { tr("Nothing downloading").into() } else { parts.join(" · ") }
}

pub fn stats_plays(plays: u32) -> String {
    let mut digits = plays.to_string();
    let separator = match nori_words::language() {
        "pl" => '\u{a0}',
        "es" => '.',
        _ => ',',
    };
    let mut at = digits.len();
    while at > 3 {
        at -= 3;
        digits.insert(at, separator);
    }
    tr_plural("stats_plays", plays.into(), "%s play", "%s plays").replace("%s", &digits)
}

pub fn stats_time(ms: i64, estimated: bool) -> String {
    let time = stats_duration(ms, estimated);
    if time.is_empty() { time } else { tr("%1$s listened").replace("%1$s", &time) }
}

pub fn stats_hour(hour: u32) -> String {
    tr("Most around %1$d:00").replace("%1$d", &hour.to_string())
}

pub fn stats_day(day: u32) -> String {
    let days = [tr("Mondays"), tr("Tuesdays"), tr("Wednesdays"), tr("Thursdays"), tr("Fridays"), tr("Saturdays"), tr("Sundays")];
    days.get(day as usize).map(|name| tr("Most plays on %1$s").replace("%1$s", name)).unwrap_or_default()
}

pub fn stats_count(tile: &nori_core::browse::StatTile) -> String {
    use nori_core::browse::StatKind;
    let n = u64::from(tile.value);
    match tile.kind {
        StatKind::Songs => Noun::Song.count(n),
        StatKind::Artists => tr_plural("stat_artists", n, "%d artist", "%d artists"),
        StatKind::Albums => Noun::Album.count(n),
        StatKind::Skips => tr_plural("stat_skips", n, "%d skip", "%d skips"),
        StatKind::ActiveDays => tr_plural("stat_active_days", n, "%d active day", "%d active days"),
        StatKind::DayStreak => tr_plural("stat_day_streak", n, "%d-day streak", "%d-day streak"),
    }
}

pub fn songs(n: usize) -> String {
    Noun::Song.count(n as u64)
}

/// An artist page's list head: "14 releases · 162 songs", or the songs its page lists where it has no releases.
pub fn artist_caption(releases: usize, songs_in_releases: usize, songs_listed: usize) -> String {
    if releases == 0 {
        return if songs_listed > 0 { songs(songs_listed) } else { String::new() };
    }
    let mut parts = vec![Noun::Release.count(releases as u64)];
    if songs_in_releases > 0 {
        parts.push(songs(songs_in_releases));
    }
    parts.join(" · ")
}

/// "12 songs · 48:10".
/// What a card of `kind` (0 an album, 1 an artist, 2 a playlist) knew of its page's list, each part only
/// when known: "2019 · 12 songs · 48:10", "14 releases".
pub fn known_caption(kind: i32, year: i32, n: i32, seconds: i32) -> String {
    let mut parts = Vec::new();
    if year > 0 {
        parts.push(year.to_string());
    }
    match kind {
        1 if n > 0 => parts.push(Noun::Release.count(n as u64)),
        1 => {}
        _ if n > 0 => parts.push(songs(n as usize)),
        _ => {}
    }
    if kind != 1 && seconds > 0 {
        parts.push(numbers::clock(seconds as i64, false));
    }
    parts.join(" · ")
}

pub fn net_error(e: &NetError) -> String {
    server_error(Client::Desktop, e)
}

/// Under an empty list that the find field `text` left nothing of.
pub fn nothing_has(text: &str) -> String {
    tr("Nothing here has “{text}” in its name.").replace("{text}", text)
}

/// Where lyrics came from and how finely they are timed: "From LRCLIB · timed line by line".
pub fn lyrics_from(origin: &nori_core::lyrics_sources::LyricsOrigin, synced: bool, word_timed: bool, plugin_name: &dyn Fn(&str) -> String) -> String {
    let timed = if !synced { tr("not timed") } else if word_timed { tr("timed word by word") } else { tr("timed line by line") };
    message(tr("From {name} · {timed}"), &[("name", &isolate(&lyrics_origin(origin, plugin_name))), ("timed", timed)])
}

/// Who moved the lyrics' timing, and by how much.
pub fn lyrics_timing(t: nori_core::LyricsTiming) -> String {
    use nori_core::LyricsTiming as T;
    match t {
        T::NotChecked => tr("Not checked against the singing yet").into(),
        T::DoesNotFit => tr("Checked against the singing: does not fit").into(),
        T::Unsure => tr("Checked against the singing: can't tell").into(),
        T::Automatic { ms: 0 } => tr("Checked against the singing: on time").into(),
        T::Automatic { ms } => tr("Adjusted automatically by {ms} ms").replace("{ms}", &format!("{ms:+}")),
        T::Yours { ms, .. } => tr("Adjusted by you: {ms} ms").replace("{ms}", &format!("{ms:+}")),
    }
}

/// The lyrics' shift, "+0.25 s".
pub fn lyrics_shift(ms: i64) -> String {
    format!("{:+.2} s", ms as f64 / 1000.0)
}

pub fn added_to_playlist(name: &str) -> String {
    tr("Added to {name}").replace("{name}", &isolate(name))
}

/// What a playlist the picker offers has of the `asked` songs: its `count` of songs when none, else how many.
pub fn playlist_holds(holds: u32, asked: u32, count: Option<u32>) -> String {
    match holds {
        0 => count.map(|n| songs(n as usize)).unwrap_or_default(),
        _ if holds == asked => tr_plural("playlist_has_all", asked as u64, "Has it", "Has all %d"),
        _ => message(tr("Has {holds} of {asked}"), &[("holds", &holds.to_string()), ("asked", &asked.to_string())]),
    }
}

pub fn import_found(found: usize, songs: usize) -> String {
    tr("{found} of {songs} found").replace("{found}", &found.to_string()).replace("{songs}", &songs.to_string())
}

/// "Finding songs: 48 of 201 · 3:40 left", the time once it can be said.
pub fn import_finding(looked: usize, songs: usize, seconds_left: Option<u32>) -> String {
    let finding = tr("Finding songs: {looked} of {songs}").replace("{looked}", &looked.to_string()).replace("{songs}", &songs.to_string());
    match seconds_left {
        Some(s) => format!("{finding} · {}", time_left(s.into())),
        None => finding,
    }
}

pub fn import_cut(songs: usize) -> String {
    tr("Spotify gave only the first {songs} songs.").replace("{songs}", &songs.to_string())
}

pub fn playlist_created(name: &str) -> String {
    tr("Made {name}").replace("{name}", &isolate(name))
}

pub fn removed_from_playlist(name: &str) -> String {
    tr("Removed from {name}").replace("{name}", &isolate(name))
}

pub fn playlist_deleted(name: &str) -> String {
    tr("Deleted {name}").replace("{name}", &isolate(name))
}

/// A playlist of source `source`, which takes only that source's songs.
pub fn takes_only_its_songs(source: &str) -> String {
    tr("On {source}, so it takes only songs from {source}").replace("{source}", source)
}

pub fn playlist_failed(e: &str) -> String {
    tr("The playlist could not be changed: {e}").replace("{e}", e)
}

pub fn recording_details(info: nori_core::RecordingInfo, kinds: &nori_core::providers::Kinds) -> Vec<(&'static str, String)> {
    use nori_core::RecordingFallback;
    let label = if info.label.is_empty() { provider_kind(kinds, &info.kind) } else { info.label };
    let mut rows = vec![(tr("Playing from"), label)];
    if let Some(reason) = info.fallback {
        let why = match reason {
            RecordingFallback::NoMatch => tr("No matching recording"),
            RecordingFallback::TimedOut => tr("Search timed out"),
            RecordingFallback::Unavailable => tr("Playback source unavailable"),
        };
        rows.push((tr("Why the original?"), why.into()));
    }
    rows
}

/// The file details shown by Android's `Say.trackInfo`, leaving out empty fields.
pub fn details(s: &nori_core::Song) -> Vec<(&'static str, String)> {
    use nori_core::numbers::{fixed, megabytes};
    let join = |parts: Vec<String>, by: &str| parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(by);
    let some = |on: bool, v: String| if on { v } else { String::new() };
    let artists = join(s.artists.iter().map(|a| a.name.clone()).collect(), ", ");
    let gain = s.replay_gain.as_ref().map_or_else(String::new, |g| {
        join(vec![
            g.track_gain.map_or_else(String::new, |v| tr("track {value} dB").replace("{value}", &(fixed(v as f64, 2, true, ".")).to_string())),
            g.album_gain.map_or_else(String::new, |v| tr("album {value} dB").replace("{value}", &(fixed(v as f64, 2, true, ".")).to_string())),
            g.track_peak.map_or_else(String::new, |v| tr("peak {value}").replace("{value}", &(fixed(v as f64, 3, false, ".")).to_string())),
        ], " · ")
    });
    let khz = fixed(s.sampling_rate as f64 / 1000.0, 1, false, ".");
    let khz = khz.strip_suffix(".0").unwrap_or(&khz).to_string();
    let rows = [
        (tr("Title"), s.title.clone()),
        (tr("Artist"), if artists.is_empty() { s.artist.clone() } else { artists }),
        (tr("Album"), s.album.clone()),
        (tr("Track"), join(vec![some(s.disc_number > 0, tr("disc {value}").replace("{value}", &s.disc_number.to_string())), some(s.track > 0, tr("track {value}").replace("{value}", &s.track.to_string()))], ", ")),
        (tr("Year"), some(s.year > 0, s.year.to_string())),
        (tr("Genre"), s.genre.clone().unwrap_or_default()),
        (tr("Duration"), nori_core::numbers::clock(s.duration as i64, false)),
        (tr("Format"), join(vec![s.suffix.to_uppercase(), s.content_type.clone()], " · ")),
        (tr("Quality"), join(vec![
            some(s.bit_rate > 0, format!("{} kbps", s.bit_rate)),
            some(s.sampling_rate > 0, format!("{khz} kHz")),
            some(s.bit_depth > 0, format!("{} bit", s.bit_depth)),
            some(s.channel_count > 0, format!("{} ch", s.channel_count)),
        ], " · ")),
        (tr("Size"), some(s.size > 0, megabytes(s.size as i64, "."))),
        (tr("ReplayGain"), gain),
        ("BPM", some(s.bpm > 0, s.bpm.to_string())),
        (tr("Plays (server)"), some(s.play_count > 0, s.play_count.to_string())),
        (tr("Last played"), s.played.as_deref().map(|p| p.chars().take(16).collect::<String>().replace('T', " ")).unwrap_or_default()),
        (tr("Added"), s.created.as_deref().map(|c| c.chars().take(10).collect()).unwrap_or_default()),
        (tr("Path"), s.path.clone().unwrap_or_default()),
        ("MusicBrainz", s.music_brainz_id.clone().unwrap_or_default()),
        (tr("Comment"), s.comment.clone().unwrap_or_default()),
        (tr("Id"), s.id.clone()),
    ];
    rows.into_iter().filter(|(_, v)| !v.trim().is_empty()).collect()
}

/// The kinds' words, for telling devices of one name apart.
pub fn kind_words() -> nori_core::remote::KindWords {
    nori_core::remote::KindWords { phone: tr("phone").into(), desktop: tr("computer").into(), terminal: tr("terminal").into(), guest: tr("guest").into(), tv: tr("TV").into(), browser: tr("browser").into() }
}

/// A nori device's glyph (app.slint's `Glyphs.device`): a computer, a phone, a terminal, a guest, a TV, a browser.
pub fn device_glyph(kind: nori_core::remote::wire::DeviceKind) -> i32 {
    use nori_core::remote::wire::DeviceKind;
    match kind {
        DeviceKind::Desktop => 0,
        DeviceKind::Phone => 1,
        DeviceKind::Terminal => 2,
        DeviceKind::Guest => 3,
        DeviceKind::Tv => 4,
        DeviceKind::Browser => 8,
    }
}

/// What the output button calls this computer's output, its port and the name the device gave.
pub fn output_name(port: nori_core::profiles::OutputPort, name: Option<String>) -> String {
    use nori_core::profiles::OutputPort;
    match port {
        OutputPort::Speaker => tr("Speakers").into(),
        OutputPort::Wired => tr("Wired headphones").into(),
        OutputPort::Usb => name.unwrap_or_else(|| "DAC".into()),
        OutputPort::Bluetooth => name.unwrap_or_else(|| tr("device").into()),
        OutputPort::Other => name.unwrap_or_else(|| tr("Other output").into()),
    }
}

/// The id of the output picker's row for a plugin's cast.
pub const CAST_ROW: &str = "nori-plugin-cast";

pub fn more_places(count: u32) -> String {
    if count == 0 { String::new() } else { tr("{n} more").replace("{n}", &count.to_string()) }
}

pub fn cast_glyph(look: nori_plugins::CastLook) -> i32 {
    use nori_plugins::CastLook::*;
    match look { Phone => 1, Tv => 7, Headphones => 6, Speaker => 5 }
}

/// The output picker's row id of a device a plugin can cast to.
pub fn target_id(t: &nori_plugins::CastTarget) -> String {
    format!("{CAST_ROW}:{}:{}", t.plugin, t.id)
}

/// The output picker's row id of a speaker another device casts to.
pub fn reached_id(r: &nori_core::remote::ReachedOutput) -> String {
    format!("{CAST_ROW}:{}:{}:{}", r.device, r.output.plugin, r.output.id)
}

pub fn through(device: &str) -> String {
    tr("Through {device}").replace("{device}", &isolate(device))
}

/// Guests in the jam, including those only watching.
pub fn jam_on(device: &str) -> String {
    tr("On %1$s").replace("%1$s", &isolate(device))
}

/// The strip while someone waits for this computer to decide: "Jam · Ana wants to join".
pub fn jam_called(calling: &str) -> String {
    tr("Jam · {value}").replace("{value}", calling)
}

/// Under a song a guest asked for.
pub fn jam_waiting(host: &str) -> String {
    tr("Waiting for {host}").replace("{host}", &isolate(host))
}

pub fn jam_asked(from: &str) -> String {
    tr("Asked by {from}").replace("{from}", from)
}

pub fn jam_role(role: nori_core::remote::wire::Role) -> &'static str {
    use nori_core::remote::wire::Role;
    match role {
        Role::Host => tr("Host"),
        Role::Admin => tr("Admin"),
        Role::Guest => tr("Guest"),
    }
}

pub fn jam_home_only(address: &str) -> String {
    tr("Works only on your home network ({address})").replace("{address}", address)
}

pub fn removed(title: &str) -> String {
    tr("Removed “{title}”").replace("{title}", &isolate(title))
}

/// The undo pill after the queue is cleared.
pub fn cleared(songs: usize) -> String {
    tr_plural("queue_cleared", songs as u64, "Cleared 1 song", "Cleared %d songs")
        .replace("%1$d", &songs.to_string())
}

/// Why pasted cookies did not sign the account in.
pub fn sign_in_failed(r: &nori_core::providers::SignInResult) -> String {
    use nori_core::providers::SignInResult as R;
    match r {
        R::SignedIn { name } => tr("Signed in as {name}").replace("{name}", &name.to_string()),
        R::NoSession => tr("These aren’t a signed-in session’s cookies.").into(),
        R::Refused => tr("These cookies weren’t accepted. Sign in again in a private window and copy them anew.").into(),
        R::Unreachable { reason } => tr("Couldn’t be reached ({reason}).").replace("{reason}", &reason.to_string()),
    }
}

/// Why a profile was not added: the form's gap, or the refusal as worded when it came.
pub fn add_failure(f: &nori_core::providers::flow::AddFailure) -> &str {
    match f {
        nori_core::providers::flow::AddFailure::Missing => tr("The server's address and a user name, please."),
        nori_core::providers::flow::AddFailure::Refused { said } => said,
    }
}

/// A sign-in form option's title, the line under it where its name doesn't say enough, and what an
/// empty text shows.
pub fn form_option(what: nori_core::providers::FormField) -> [&'static str; 3] {
    use nori_core::providers::FormField::*;
    match what {
        Name => [tr("Name"), "", tr("Optional")],
        Address => [tr("Server address"), "", ""],
        User => [tr("User name"), "", ""],
        Password => [tr("Password"), "", ""],
        JamUser => [tr("Jam guest username"), tr("Use a separate, restricted account. Requires HTTPS. Anyone admitted to a Jam can reuse its access after leaving. Revoke the guest account on your server to end access."), ""],
        JamPassword => [tr("Jam guest password"), "", ""],
        SecondAddress => [tr("Second address"), tr("Used when the first one doesn’t respond."), "https://music.example.com"],
        ApiKey => [tr("API key"), tr("Replaces user and password. OpenSubsonic servers only."), ""],
        Headers => [tr("HTTP headers"), tr("One per line, as Name: value."), "X-Token: abc"],
        LegacyAuth => [tr("Legacy authentication"), tr("Sends the password instead of a token. Set automatically when the server requires it."), ""],
        SelfSigned => [tr("Self-signed certificate"), tr("Accepts this server’s own certificate. Not needed for installed certificates."), ""],
        WifiOnly => [tr("Wi-Fi only"), tr("Not over mobile data."), ""],
        ClientCert => [tr("Client certificate"), "", ""],
        Proxy => [tr("Proxy"), "", ""],
        Folders => [tr("Music folders"), "", ""],
    }
}

/// What a part of a profile's form is called.
pub fn form_group(g: nori_core::providers::FieldGroup) -> String {
    use nori_core::providers::FieldGroup::*;
    match g {
        Profile => tr("Profile"),
        Server => tr("Server"),
        Account => tr("Account"),
        Security => tr("Security"),
        Network => tr("Network"),
    }
    .to_uppercase()
}

/// Why a client certificate was not taken.
pub fn cert_error(e: nori_core::cert::CertError) -> &'static str {
    use nori_core::cert::CertError;
    match e {
        CertError::WriteFile => tr("Could not save the client certificate. Check free space and try again."),
        CertError::ReadFile => tr("Could not read the certificate file. Check that you can open it."),
        CertError::ReadIdentity => tr("Could not read the saved client certificate. Import it again."),
        CertError::Password => tr("The password doesn’t open this certificate."),
        CertError::NotPkcs12 => tr("This isn’t a .p12 certificate with its key."),
        CertError::Unsupported => tr("This certificate is encrypted in a way nori doesn’t read."),
    }
}

/// Why the proxy's fields are not a proxy.
pub fn proxy_error(e: nori_core::proxy::ProxyError) -> &'static str {
    use nori_core::proxy::ProxyError;
    match e {
        ProxyError::NotSocks5 => tr("Only SOCKS5 proxies work here."),
        ProxyError::Host => tr("The proxy needs a host: a name or an IP address."),
        ProxyError::Port => tr("The proxy’s port is a number from 1 to 65535."),
        ProxyError::Login => tr("The proxy’s login goes in its user and password fields, and a password needs a user."),
    }
}

/// Why a code did not sign the account in.
pub fn code_failed(r: &nori_core::providers::SignInResult) -> String {
    use nori_core::providers::SignInResult as R;
    match r {
        R::Unreachable { reason } => tr("Couldn’t be reached ({reason}).").replace("{reason}", &reason.to_string()),
        _ => tr("It wasn’t allowed. Get a new code and try again.").into(),
    }
}

/// The account sheet's code step, for the service called `service`.
pub fn code_words(service: &str) -> crate::CodeWords {
    crate::CodeWords {
        with_code: tr("Sign in with a code").into(),
        window_instead: tr("Sign in in a window instead").into(),
        how: tr("Open the page in a browser where you’re signed in to {service}, check the code, and allow nori.").replace("{service}", service).into(),
        asking: tr("Getting a code…").into(),
        copy: tr("Copy code").into(),
        waiting: tr("Waiting for you to allow it…").into(),
        expired: tr("This code expired.").into(),
        renew: tr("Get a new code").into(),
    }
}

/// No file or folder picker opened (Linux: its program is missing or does not start).
pub fn no_picker() -> &'static str {
    tr("Couldn’t open the file picker: nori-gtk is missing or didn’t start. Reinstall nori.")
}

/// Why the sign-in window did not open, over the pasting it falls back to.
pub fn no_sign_in_window(why: nori_sign_in_window::NoWindow) -> &'static str {
    match why {
        nori_sign_in_window::NoWindow::Unavailable => tr("The sign-in window could not open here. Paste cookies from a browser instead."),
        nori_sign_in_window::NoWindow::ProxyUnsupported => tr("The sign-in window can’t go through this profile’s proxy. Paste cookies from a browser instead."),
        nori_sign_in_window::NoWindow::NoTls => tr("The sign-in window can’t open secure pages here: install glib-networking. Paste cookies from a browser instead."),
    }
}

/// A song's title as shown: "Untitled" for one that has none (some uploads have a blank one).
pub fn title(t: &str) -> &str {
    if t.trim().is_empty() { tr("Untitled") } else { t }
}

/// The profile in use as the settings menu heads it: who (the account, else the profile's name, else its
/// service), then where in grey (the server's address, or the service, or that no one is signed in).
pub fn profile_lines(p: &nori_core::settings::SavedServer, kinds: &nori_core::providers::Kinds) -> (String, String) {
    let service = provider_kind(kinds, &p.kind);
    let place = nori_core::settings::label(&p.name, &p.url);
    let signs_in = kinds.providers().iter().any(|i| i.kind == p.kind && !i.sign_in.is_empty());
    match (p.user.is_empty(), signs_in) {
        (false, true) => (p.user.clone(), service),
        (true, true) => (if place.is_empty() { service } else { place }, tr("Not signed in").into()),
        (false, false) => (p.user.clone(), place),
        (true, false) => (if place.is_empty() { service } else { place }, String::new()),
    }
}

/// The AutoEQ search field's placeholder, with how many headphones the list has.
pub fn autoeq_search(count: u32) -> String {
    tr("Search {count} headphones").replace("{count}", &count.to_string())
}

/// An AutoEQ curve's line under its name: who measured it, the form and the target, whichever are known.
pub fn autoeq_caption(e: &nori_core::AutoEqEntry) -> String {
    let form = match e.form.as_str() {
        "over-ear" => tr("over-ear"),
        "in-ear" => tr("in-ear"),
        "earbud" => tr("earbud"),
        other => other,
    };
    [e.source.as_str(), form, e.target.as_str()].into_iter().filter(|s| !s.is_empty()).map(isolate).collect::<Vec<_>>().join(" · ")
}

pub fn autoeq_applied(name: &str) -> String {
    tr("The equalizer is now {name}’s AutoEQ curve.").replace("{name}", &isolate(name))
}

/// Over the curves suggested for the output playing.
pub fn autoeq_for(output: &str) -> String {
    tr("For {output}").replace("{output}", output)
}

/// A saved profile's line: the devices it is used on by itself.
pub fn profile_use(outputs: &[String]) -> String {
    if outputs.is_empty() { String::new() } else { tr("Used on {outputs}").replace("{outputs}", &outputs.join(", ")) }
}

/// What deleting a sound profile takes from the outputs using it; empty with none.
pub fn profile_loss(outputs: &[String]) -> String {
    if outputs.is_empty() { String::new() } else { android_form(tr("%1$s will stop using it."), &outputs.join(", ")) }
}

/// What saving over a sound profile does, and the outputs that keep it.
pub fn profile_replace(outputs: &[String]) -> String {
    let line = tr("The current sound takes its place.");
    if outputs.is_empty() { line.into() } else { format!("{line} {}", android_form(tr("It stays assigned to %1$s."), &outputs.join(", "))) }
}

/// The dialog offering downloaded songs an analysis: its title, why, and how long it takes.
pub fn analysis_offer(o: &nori_core::automix::AnalysisOffer) -> (String, &'static str, String) {
    use nori_core::automix::AnalysisReason;
    let title = tr_plural("analysis_offer_title", o.songs as u64, "Analyze %d downloaded song?", "Analyze %d downloaded songs?");
    let why = match o.reason {
        AnalysisReason::TurnedOn => tr("AutoMix mixes songs best once they're analyzed. Otherwise each is analyzed when it plays."),
        AnalysisReason::Changed => tr("AutoMix's analysis changed in this update. Otherwise each is analyzed again when it plays."),
    };
    (title, why, about(o.minutes))
}

/// "About 5 min", "About 1 h 20 min".
fn about(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, 0) => tr("Under a minute").into(),
        (0, m) => tr("About {m} min").replace("{m}", &m.to_string()),
        (h, 0) => tr("About {h} h").replace("{h}", &h.to_string()),
        (h, m) => message(tr("About {h} h {m} min"), &[("h", &h.to_string()), ("m", &m.to_string())]),
    }
}

/// What the account sheet calls those an account may act as, over their list.
pub fn identities_title(kind: nori_core::providers::IdentityKind) -> &'static str {
    match kind {
        nori_core::providers::IdentityKind::Channel => tr("CHANNEL"),
    }
}

/// The downloads' progress card in words: its title, the line under it, and how long and how fast.
pub fn progress(p: &nori_core::transfers::Progress) -> [String; 3] {
    use nori_core::transfers::{NoticeKind, Progress};
    let join = |parts: &[String]| parts.iter().filter(|p| !p.is_empty()).map(|p| isolate(p)).collect::<Vec<_>>().join(" · ");
    match p {
        Progress::Fetching(n) => {
            let of = done_of(n.position, n.total);
            let title = match n.kind {
                NoticeKind::Waiting => tr("Waiting for a network").to_string(),
                NoticeKind::OneNamed => tr("Downloading “{name}”").replace("{name}", &isolate(&n.current)),
                NoticeKind::One => tr_plural("said_downloading", 1, "Downloading 1 song", "Downloading %d songs"),
                NoticeKind::Many if !n.label.is_empty() => tr("Downloading “{name}”").replace("{name}", &isolate(&n.label)),
                NoticeKind::Many => tr("Downloading {of}").replace("{of}", &of),
            };
            let counted = n.kind == NoticeKind::Waiting || (n.kind == NoticeKind::Many && !n.label.is_empty());
            let current = if n.kind == NoticeKind::OneNamed { String::new() } else { n.current.clone() };
            let speed = if n.kind == NoticeKind::Waiting { String::new() } else { numbers::speed(n.speed_bps, ".") };
            [title, join(&[if counted { of } else { String::new() }, current, n.artist.clone()]), join(&[time_left(n.eta_s), speed])]
        }
        Progress::Processing { work: w, .. } => {
            let title = if w.lyrics > 0 {
                tr("Finding lyrics for {value}…").replace("{value}", &songs(w.lyrics as usize))
            } else if w.analysing > 0 {
                tr("Analyzing {value}…").replace("{value}", &songs(w.analysing as usize))
            } else {
                tr("Detecting beats for {value}…").replace("{value}", &songs(w.beats as usize))
            };
            let analysing = if w.lyrics > 0 && w.analysing > 0 { tr_plural("processing_analysing", w.analysing as u64, "%d to analyze", "%d to analyze") } else { String::new() };
            let beats = if (w.lyrics > 0 || w.analysing > 0) && w.beats > 0 { tr_plural("processing_beats", w.beats as u64, "%d for beat detection", "%d for beat detection") } else { String::new() };
            [title, join(&[analysing, beats]), time_left(w.eta_s)]
        }
    }
}

/// "12 s left", "1:30 left"; empty when not known.
fn time_left(seconds: i64) -> String {
    match seconds {
        ..0 => String::new(),
        0..60 => tr("{seconds} s left").replace("{seconds}", &seconds.to_string()),
        _ => tr("{value} left").replace("{value}", &numbers::clock(seconds, false)),
    }
}

/// The Support page's Give button: what is chosen comes to `amount`, every month or once; nothing payable, none.
pub fn support_give(amount: Option<&str>, monthly: bool) -> String {
    match amount {
        None => tr("Choose an amount").into(),
        Some(a) if monthly => tr("Give {a} a month").replace("{a}", a),
        Some(a) => tr("Give {a}").replace("{a}", a),
    }
}

/// What is typed for Other says once it is past a limit; empty while it is not.
pub fn support_limit(c: &nori_core::support::SupportChoice) -> String {
    use nori_core::support::TypedAmount;
    match c.typed {
        Some(TypedAmount::TooLittle { least }) => tr("At least {amount}").replace("{amount}", &nori_host::support::money(least, &c.currency)),
        Some(TypedAmount::TooMuch { most }) => tr("At most {amount}").replace("{amount}", &nori_host::support::money(most, &c.currency)),
        _ => String::new(),
    }
}

/// When a monthly payment set to stop ends, on `day`.
pub fn support_ends(day: &str) -> String {
    tr("Ends {day}").replace("{day}", day)
}

/// Why the support service could not start a payment, stop or keep the monthly one, or open its page.
pub fn support_failed(e: &NetError) -> String {
    match e {
        NetError::Http { status: 409 } => tr("Your monthly support is in another currency").into(),
        e => tr("The support service didn't answer. {value}").replace("{value}", &net_error(e)),
    }
}

// Settings › About, as Android's: what this is and what it is built out of; the first row copies it all.
/// A group of the licenses page, by what its credits are part of.
pub fn credit_group(g: crate::settings::CreditGroup) -> &'static str {
    use crate::settings::CreditGroup;
    match g {
        CreditGroup::Core => tr("Rust core"),
        CreditGroup::Desktop => tr("Desktop"),
        CreditGroup::Data => tr("Fonts and data"),
    }
}

/// What About says this build is: its title, the line under it, each part under the hood (what, how),
/// and all of it together for a bug report.
pub struct AboutFacts {
    pub title: String,
    pub build: String,
    pub parts: [(&'static str, &'static str); 4],
    pub report: String,
}

/// About's facts for nori `version`, a `debug` build or not, on system `os` and processor `arch` (Rust's
/// `std::env::consts` names).
pub fn about_facts(version: &str, debug: bool, os: &str, arch: &str) -> AboutFacts {
    let os = match os {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        "freebsd" => "FreeBSD",
        other => other,
    };
    let title = tr("nori {version}").replace("{version}", version);
    let build = message(tr("Desktop {value} · {os} {arch}"), &[("value", if debug { "debug" } else { "release" }), ("os", os), ("arch", arch)]);
    let parts = [
        (tr("Playback"), tr("Symphonia decodes, cpal plays · equalizer, crossfeed and limiter in the Rust core")),
        (tr("Library and search"), tr("SQLite with full-text search through rusqlite · the Rust core, built in")),
        ("AutoMix", tr("Beat and key analysis on this computer with RustFFT · tempo changes by Signalsmith Stretch, ported to Rust")),
        (tr("Interface"), tr("Slint, drawn by Skia on wgpu · covers fetched, kept and decoded by the Rust core")),
    ];
    let report = std::iter::once(format!("{title} ({build})")).chain(parts.iter().map(|(what, line)| format!("{what}: {line}"))).collect::<Vec<_>>().join("\n");
    AboutFacts { title, build, parts, report }
}

/// `template` in the app's language, its one placeholder (`{name}` or `%1$s`) filled with `value`.
pub fn filled(template: &str, value: &str) -> String {
    let t = tr(template);
    match (t.find('{'), t.find('}')) {
        (Some(a), Some(b)) if a < b => format!("{}{value}{}", &t[..a], &t[b + 1..]),
        _ => android_form(t, value),
    }
}

/// Puts a window's words through the table: `L10n.t`, and `L10n.f` for a sentence around one value.
pub fn bind(l10n: crate::L10n<'_>) {
    l10n.on_tr(|s| tr(&s).into());
    l10n.on_fill(|s, value| filled(&s, &isolate(&value)).into());
    l10n.on_pair(|first, second| name_pair(&first, &second).into());
    l10n.set_bound(true);
}

/// Under the lyrics: where they came from (`source`, as [`lyrics_origin`] says it), in Android's words.
pub fn lyrics_credit(source: &str) -> String {
    android_form(tr("From %1$s"), source)
}

// Pairing and profile sync (Settings › Your devices, the Pair a device sheet), in Android's words
// (strings_ui.xml's sync_*), "this device" said as "this computer".
/// An example of an address, the same in every language.
pub const SERVER_EXAMPLE: &str = "sync.example.com";

/// The Pair a device sheet's fixed words.
pub fn pair_words() -> crate::PairWords {
    crate::PairWords {
        title: pair_a_device().into(),
        show_code: tr("This device").into(),
        paste_link: tr("Another device").into(),
        copy_link: tr("Copy link").into(),
        valid: tr("Works for 5 minutes").into(),
        valid_typed: tr("Scan or type this on your other device").into(),
        placeholder: tr("Code or link").into(),
        pair: tr("Pair").into(),
        cancel: tr("Cancel").into(),
        done: tr("Done").into(),
        nearby: tr("Waiting nearby").into(),
        check: tr("Same words on the other screen?").into(),
        join: tr("Join").into(),
        keep_title: keep_copy().into(),
        keep_line: keep_copy_detail().into(),
        own_server: tr("Use your own sync server").into(),
        address: sync_address().into(),
        address_placeholder: SERVER_EXAMPLE.into(),
        auth_key: auth_key().into(),
        auth_key_placeholder: auth_key_placeholder().into(),
        save: save().into(),
    }
}

pub fn rename_device_note() -> &'static str {
    tr("Shown on all your devices. Leave empty to use the device’s own name.")
}

pub fn merge_groups_detail() -> &'static str {
    tr("Every device in both groups, including offline ones, gets access to synced profiles and shared sign-ins. Update older apps to reconnect.")
}

/// Reset pairing's confirmation: its title and what it says.
pub fn reset_pairing() -> (&'static str, &'static str) {
    (tr("Unpair this device?"), tr("It stops syncing. Nothing is deleted."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_point_to_the_failed_operation() {
        use nori_core::backup::{RestoreWarning, Restored};
        use nori_core::remote::JamError;
        use nori_host::desktop::BackupFailure;
        use nori_plugins::{PluginRestored, PluginReturn};

        let error = NetError::Http { status: 503 };
        assert!(playlist_load_failed(&error).contains("load playlists (HTTP 503)"));
        assert!(update_failed(&error).contains("check for updates (HTTP 503)"));
        assert!(jam_failed(&JamError::Request { error }, true).contains("HTTP 503"));
        assert!(!jam_failed(&JamError::Local { reason: "No local network address is available".into() }, true).contains("octo-fiesta"));
        assert!(jam_join_failed(&nori_host::JoinError::Failed(JamError::NoSyncServer)).contains("sync"));
        assert!(backup_failed(&BackupFailure::ReadFile("os error 2".into())).contains("read the backup file"));
        assert!(!backup_failed(&BackupFailure::WriteFile("os error 28".into())).contains("os error"));
        assert!(restored(&Restored {
            warning: Some(RestoreWarning::Favorites),
            settings: nori_core::settings::SettingChange { prefs: Default::default(), effect: 0, server: false },
            plugins: vec![PluginRestored { id: "fm.nori.test".into(), version: "1.0".into(), outcome: PluginReturn::Unavailable { reason: "Repository denied access".into() } }],
            pairing_not_restored: false,
        }).contains("Some favorites could not be saved. · fm.nori.test could not be restored. Repository denied access"));
        let sound_db = sound_error(&nori_core::settings::SoundError::Db("sqlite busy".into()));
        assert!(sound_db.contains("save the sound settings") && !sound_db.contains("Db") && !sound_db.contains("sqlite"));
        assert!(playback_error(nori_core::model::PlaybackError::Output).contains("audio output"));
        assert!(playback_error(nori_core::model::PlaybackError::Network).contains("music server"));
    }

    #[test]
    fn progress_names_the_song_then_the_work_after_it() {
        use nori_core::transfers::{Notice, NoticeKind, Processing, Progress};
        let one = Notice { kind: NoticeKind::OneNamed, position: 1, total: 1, current: "Blue".into(), artist: "Ada".into(), eta_s: 90, speed_bps: 1_200_000, ..Default::default() };
        assert_eq!(progress(&Progress::Fetching(one)), ["Downloading “Blue”", "Ada", "1:30 left · 1.2 MB/s"]);
        let album = Notice { kind: NoticeKind::Many, position: 3, total: 12, current: "Blue".into(), label: "Kind".into(), eta_s: -1, ..Default::default() };
        assert_eq!(progress(&Progress::Fetching(album)), ["Downloading “Kind”", "3 of 12 · Blue", ""]);
        let waiting = Notice { kind: NoticeKind::Waiting, position: 0, total: 4, speed_bps: 500, eta_s: -1, ..Default::default() };
        assert_eq!(progress(&Progress::Fetching(waiting)), ["Waiting for a network", "0 of 4", ""]);
        let work = Processing { lyrics: 2, analysing: 3, beats: 0, eta_s: 12, permille: 400 };
        assert_eq!(progress(&Progress::Processing { work, after_fetching: true }), ["Finding lyrics for 2 songs…", "3 to analyze", "12 s left"]);
    }

    #[test]
    fn an_analysis_offer_says_how_long_it_takes() {
        use nori_core::automix::{AnalysisOffer, AnalysisReason};
        let (title, why, time) = analysis_offer(&AnalysisOffer { songs: 1, reason: AnalysisReason::TurnedOn, minutes: 80, heavy: true });
        assert_eq!((title.as_str(), time.as_str()), ("Analyze 1 downloaded song?", "About 1 h 20 min"));
        assert!(why.starts_with("AutoMix mixes"));
        assert_eq!([about(0), about(5), about(60)], ["Under a minute", "About 5 min", "About 1 h"]);
        assert_eq!([known_caption(0, 2019, 12, 2890), known_caption(0, 0, 0, 0), known_caption(1, 0, 14, 0), known_caption(2, 0, 3, 0)], ["2019 · 12 songs · 48:10", "", "14 releases", "3 songs"]);
    }

    #[test]
    fn about_names_the_build_and_reports_every_part() {
        let f = about_facts("1.2.0", false, "linux", "x86_64");
        assert_eq!((f.title.as_str(), f.build.as_str()), ("nori 1.2.0", "Desktop release · Linux x86_64"));
        let lines: Vec<&str> = f.report.lines().collect();
        assert_eq!(lines[0], "nori 1.2.0 (Desktop release · Linux x86_64)");
        assert_eq!(lines[1..].iter().map(|l| l.split(": ").next().unwrap()).collect::<Vec<_>>(), ["Playback", "Library and search", "AutoMix", "Interface"]);
        assert_eq!(about_facts("1.2.0", true, "macos", "aarch64").build, "Desktop debug · macOS aarch64");
    }

    #[test]
    fn the_settings_menu_names_who_and_where() {
        use nori_core::settings::SavedServer;
        let p = |kind, name: &str, url: &str, user: &str| SavedServer { kind, name: name.into(), url: url.into(), user: user.into(), ..Default::default() };
        let lines = |s: SavedServer| profile_lines(&s, &nori_core::providers::Kinds::builtin());
        assert_eq!(lines(p(ServerKind::Subsonic, "", "https://music.example.com/x", "ann")), ("ann".into(), "music.example.com".into()));
        assert_eq!(lines(p(ServerKind::Plugin { id: "dev.example.music".into() }, "", "", "")), ("dev.example.music".into(), "".into()), "a plugin's not here is named by its id");
        assert_eq!(lines(p(ServerKind::Subsonic, "Home", "http://h", "")), ("Home".into(), "".into()));
    }

    #[test]
    fn lyrics_name_their_service() {
        use nori_core::lyrics_sources::LyricsOrigin;
        let named = |id: &str| if id == "fm.nori.test" { "Test".to_string() } else { id.to_string() };
        assert_eq!(lyrics_from(&LyricsOrigin::Lrclib, true, false, &named), "From LRCLIB · timed line by line");
        assert_eq!(lyrics_from(&LyricsOrigin::Plugin { id: "fm.nori.test".into() }, false, false, &named), "From Test · not timed", "a plugin by its name");
    }

    #[test]
    fn the_install_sheet_says_what_a_plugin_is_and_may_reach() {
        let card = nori_plugins::PluginCard {
            id: "a.one".into(),
            version: "1.0.0".into(),
            name: "One".into(),
            about: Some("Counts letters".into()),
            enabled: false,
            repo: None,
            held: false,
            stopped: None,
            points: vec!["slots".into()],
            overrides: Vec::new(),
            net: vec!["a.example".into()],
            server: true,
            any_host: Some(false),
            lan: true,
            pipes: vec![nori_plugins::PipeGrant { name: "discord-ipc-".into(), prefix: true }, nori_plugins::PipeGrant { name: "discord-ipc-0".into(), prefix: false }],
            pipes_asked: Vec::new(),
            package_id: None,
            bluetooth: false,
            usb: false,
            permissions: Vec::new(),
            hooks: vec![nori_plugins::Hook::LyricLine],
            wakes: Vec::new(),
            commands: Vec::new(),
            cache_bytes: 0,
            asset_bytes: 3 << 20,
            rows: Vec::new(),
        };
        let mut p = nori_plugins::PluginPreview { card, file: String::new(), repo: Some(nori_plugins::OFFICIAL.into()), key: Some("ab".into()), digest: String::new() };
        assert_eq!(preview_note(&p, false, &[]), ["Counts letters", "It’s a playback helper.", "Connects to a.example and devices on your network. Connects to your server. Asks to connect to any website. Talks to Discord on this computer: sees your Discord name and sets your activity. Wakes at each lyric line while music plays. Downloads 3 MB of files.", "From nori’s own"]);
        p.key = None;
        assert!(preview_note(&p, false, &[]).iter().any(|s| s == "Unsigned"));
        let last = |turns_on| preview_note(&p, turns_on, &[]).last().cloned();
        assert_eq!((last(false).as_deref(), last(true).as_deref()), (Some("Unsigned"), Some(tr("It turns on once installed."))), "only what turns on says so");
    }

    #[test]
    fn stats_say_when_and_how_long() {
        assert_eq!(stats_plays(1), "1 play");
        assert_eq!(stats_plays(1_234_567), "1,234,567 plays");
        assert_eq!(stats_duration(0, true), "");
        assert_eq!(stats_duration(59_999, false), "59s");
        assert_eq!(stats_duration(60_000, false), "1m");
        assert_eq!(stats_duration(3_600_000, true), "≈1h");
        assert_eq!(stats_time(3_723_000, false), "1h 2m listened");
        assert_eq!(stats_day(4), "Most plays on Fridays");
    }

    /// 2026-11-24 13:00 UTC; the computer's clock an hour ahead.
    const NOW: i64 = 1_795_525_200_000;
    const CET: i64 = 3600;

    /// Android's words (strings_ui.xml's sync_*), "this device" said as "this computer".
    #[test]
    fn every_sync_state_has_words() {
        use nori_core::sync::{Refusal as R, SyncState as S};
        let in_min = |m: i64| NOW + m * 60_000;
        for (state, words) in [
            (S::Connecting, "Connecting"),
            (S::Connected, "Connected"),
            (S::Idle, ""),
            (S::Offline { retry_ms: in_min(5) }, "Offline"),
            (S::Refused { refused: R::Limit, retry_ms: in_min(1) }, "The sync server is busy. Trying again at 14:01."),
            (S::Refused { refused: R::DailyWall, retry_ms: in_min(11 * 60 + 12) }, "The sync server reached its daily limit. Trying again at 01:12."),
            (S::Stopped { refused: R::Version }, "Update nori to use this sync server."),
            (S::Stopped { refused: R::Invalid }, "Sync failed. Restart nori."),
            (S::Resting, "Paused in the background"),
        ] {
            assert_eq!(sync_state(state, CET), words, "{state:?}");
        }
    }

    #[test]
    fn a_pairing_refused_says_why_in_a_sentence() {
        use nori_core::sync::{PairingRefused as P, Refusal};
        for (reason, showing, words) in [
            (P::Expired, true, "This code expired."),
            (P::Expired, false, "This code expired. Make a new one."),
            (P::Gone, false, "This code no longer works."),
            (P::Server { reason: Refusal::DailyWall }, false, "The sync server reached its daily limit."),
            (P::SyncOff, true, "To pair, turn on “Use a sync server”."),
            (P::NoDevice { server: "https://sync.example".into() }, false, "Not found on https://sync.example. Use the same server on both."),
            (P::WrongCode, false, "Wrong code. Try the new one."),
        ] {
            assert_eq!(pairing_refused(&reason, showing), words, "{reason:?}");
        }
    }

    #[test]
    fn a_device_is_online_or_was_seen_a_while_ago() {
        let seen = |ago_min: i64, online: bool| last_seen(&nori_core::sync::Seen { device: "d".into(), name: "Pixel 8".into(), kind: nori_core::remote::wire::DeviceKind::Phone, last_ms: NOW - ago_min * 60_000, online, own_name: String::new(), chosen_name: None }, NOW);
        let said: Vec<String> = [(0, true), (0, false), (1, false), (59, false), (61, false), (5 * 60, false), (30 * 60, false), (4 * 24 * 60, false)].map(|(m, o)| seen(m, o)).into();
        assert_eq!(said, ["Online", "Seen just now", "Seen 1 minute ago", "Seen 59 minutes ago", "Seen 1 hour ago", "Seen 5 hours ago", "Seen yesterday", "Seen 4 days ago"]);
    }

    #[test]
    fn pairing_asks_and_tells_in_the_cores_numbers() {
        assert_eq!(give_sign_ins("Pixel 8", 3), "Give Pixel 8 your sign-ins for 3 profiles?");
        assert_eq!(give_sign_ins("Pixel 8", 1), "Give Pixel 8 your sign-ins for 1 profile?");
        assert_eq!(leaves_group("Pixel 8", 2), "Pixel 8 will stop syncing with its 2 other devices.");
        assert_eq!(sync_notice(&nori_core::sync::SyncEvent::NewDevice { name: "Pixel 8".into() }), "New device paired: Pixel 8");
        assert_eq!(other_account(Some("Ann")), "This profile syncs with Ann. Sign in to that account.");
        assert_eq!(remove_group("Home", false).1, "The profiles will stay in nori. The group’s queue and mixes will be deleted.");
        assert_eq!(remove_profile("Home", false).1, "What nori keeps for it on this computer goes with it.");
    }

    #[test]
    fn formats_counts() {
        assert_eq!((songs(1), songs_caption(2, 200)), ("1 song".into(), "2 songs · 3:20".into()));
    }

    /// Every screen drawn in Spanish shows no English the catalog translates. Run in a process of its
    /// own: the language is the process's.
    #[test]
    fn every_screen_reads_in_spanish() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["words::tests::screens_in_spanish", "--exact", "--ignored", "--test-threads=1", "--nocapture"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
    }

    #[test]
    #[ignore = "run by every_screen_reads_in_spanish, in a process of its own"]
    fn screens_in_spanish() {
        use crate::{Panel, View};
        use i_slint_backend_testing::{AccessibleRole, ElementQuery};
        use slint::ComponentHandle;
        let es: serde_json::Value = serde_json::from_str(include_str!("../../../i18n/es.json")).unwrap();
        // The English the catalog turns into other words: names it keeps (AutoMix, nori) are no sign.
        let english: std::collections::HashSet<&str> = es["strings"].as_object().unwrap().iter().filter(|(en, tr)| tr.as_str() != Some(en.as_str()) && en.chars().filter(|c| c.is_alphabetic()).count() > 2).map(|(en, _)| en.as_str()).collect();
        // Every word the Spanish catalog uses: a drawn word outside it is a literal no entry translates.
        fn walk(v: &serde_json::Value, out: &mut std::collections::HashSet<String>) {
            match v {
                serde_json::Value::String(s) => out.extend(s.split(|c: char| !c.is_alphabetic()).map(str::to_lowercase)),
                serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
                serde_json::Value::Object(o) => o.values().for_each(|v| walk(v, out)),
                _ => {}
            }
        }
        let mut spanish = std::collections::HashSet::new();
        walk(&es, &mut spanish);
        // Names no language changes.
        let names = ["nori"];
        let bare = |text: &str| -> Vec<String> {
            text.split(|c: char| !c.is_alphabetic())
                .filter(|w| w.len() > 2 && w.chars().all(|c| c.is_ascii_alphabetic()) && !spanish.contains(&w.to_lowercase()) && !names.iter().any(|n| n.eq_ignore_ascii_case(w)))
                .map(str::to_string)
                .collect()
        };
        nori_words::set_language("es");
        slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
            i_slint_backend_testing::TestingBackendOptions { mock_time: true, renderer_name: Some("skia-software".into()), ..Default::default() },
        )))
        .unwrap();
        let ui = crate::app::tests::window();
        crate::eq::fill(&ui, &nori_core::settings::StoredPrefs::default());
        ui.window().set_size(slint::LogicalSize::new(1280.0, 900.0));
        ui.show().unwrap();
        // The pills are windows of their own, each with its words bound.
        let (top, bar) = (crate::TopBar::new().unwrap(), crate::PlayerBar::new().unwrap());
        bind(top.global::<crate::L10n>());
        bind(bar.global::<crate::L10n>());
        top.window().set_size(slint::LogicalSize::new(1000.0, 48.0));
        bar.window().set_size(slint::LogicalSize::new(1000.0, 72.0));
        top.show().unwrap();
        bar.show().unwrap();
        let views = [View::Home, View::Search, View::Albums, View::Artists, View::Playlists, View::Songs, View::Page, View::Login, View::Settings, View::Equalizer, View::Shelf, View::Favorites, View::Support, View::Genres, View::History, View::Downloads, View::Stats, View::Decades, View::Radio];
        let mut left = Vec::new();
        let mut look = |what: String| {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            ui.window().take_snapshot().unwrap();
            let found = [ElementQuery::from_root(&ui), ElementQuery::from_root(&top), ElementQuery::from_root(&bar)].into_iter().flat_map(|q| q.match_descendants().match_accessible_role(AccessibleRole::Text).find_all());
            for t in found {
                let shown = t.computed_opacity() > 0.0 && t.size().width > 0.0;
                let Some(text) = t.accessible_label().filter(|_| shown) else { continue };
                if english.contains(text.trim()) {
                    left.push(format!("{what}: {text}"));
                }
                left.extend(bare(&text).into_iter().map(|w| format!("{what}: {w} (in no catalog entry, in “{text}”)")));
            }
        };
        for v in views {
            ui.set_view(v);
            look(format!("{v:?}"));
        }
        ui.set_full_player(true);
        for p in [Panel::Queue, Panel::Lyrics, Panel::Devices] {
            ui.set_full_panel(p);
            look(format!("Now Playing, {p:?}"));
        }
        // Pairing and sync, whose words reach the window only while devices pair or something happens.
        use nori_core::sync::{PairingRefused as P, Refusal as R, SyncEvent as E, SyncState as S};
        let (al, bo, cy) = (String::from("Al"), String::from("Bo"), String::from("Cy"));
        let refusals = [R::Limit, R::DailyWall, R::Version, R::WrongSecret, R::Unavailable, R::Invalid];
        let mut said: Vec<String> = [
            your_devices(), pair_a_device(), unpair_this_device(), unpair(), unpair_note(), unpair_note_auth_key(), unpair_failed(), devices_section(), sync_server_section(),
            use_sync_server(), sync_address(), server_nori(), server_nori_detail(), server_own(), server_fixed(), server_bad(), tr("Use your own sync server"), auth_key(), auth_key_placeholder(), auth_key_wrong(), keep_copy(), keep_copy_detail(), not_paired(), pairing_not_restored(), sync_this_profile(), tr("Advanced"),
            merge(), keep_both(), merge_title(), tr("Unavailable"), remove_there(), keep_there(), plugins_needed(), installed_from_file(), pair_reaching_server(), paired(),
            new_code(), tr("Use the other"), tr("Restore"), reset_pairing().0, reset_pairing().1, stop_syncing("Al").1,
            address_asked().0, address_asked().1, address_asked().2, address_asked().3,
        ]
        .map(String::from)
        .into();
        said.extend([unpair_device("Al"), stop_syncing("Al").0, other_account(Some("Al")), other_account(None), give_sign_ins("Al", 0), join_devices("Al"), waiting_for("Al"), your_devices_count(false, 0)]);
        for n in [1, 3] {
            said.extend([give_sign_ins("Al", n), leaves_group("Al", n), your_devices_count(true, n as usize - 1)]);
        }
        let p = pair_words();
        said.extend([p.title, p.show_code, p.paste_link, p.copy_link, p.valid, p.valid_typed, p.placeholder, p.pair, p.cancel, p.done, p.nearby, p.check, p.join, p.keep_title, p.keep_line].map(String::from));
        let refused = [P::NotACode, P::Newer, P::Older, P::Expired, P::AlreadyPaired, P::Gone, P::Tampered, P::Spent, P::SyncOff, P::NoDevice { server: al.clone() }, P::WrongCode];
        said.extend(refused.iter().flat_map(|r| [pairing_refused(r, true), pairing_refused(r, false)]));
        said.extend(refusals.into_iter().flat_map(|refused| [sync_state(S::Refused { refused, retry_ms: 0 }, 0), sync_state(S::Stopped { refused }, 0)]));
        said.extend([S::Connecting, S::Connected, S::Offline { retry_ms: 0 }, S::Resting].map(|state| sync_state(state, 0)));
        said.extend([0, 1, 5, 60, 300, 1_500, 9_000].map(|minutes| {
            last_seen(&nori_core::sync::Seen { device: al.clone(), name: al.clone(), kind: Default::default(), last_ms: 0, online: false, own_name: String::new(), chosen_name: None }, minutes * 60_000)
        }));
        said.push(last_seen(&nori_core::sync::Seen { device: al.clone(), name: al.clone(), kind: Default::default(), last_ms: 0, online: true, own_name: String::new(), chosen_name: None }, 0));
        let id = String::new;
        said.extend([
            E::NewDevice { name: al.clone() }, E::DeviceLeft { name: al.clone() }, E::Unpaired { name: al.clone() }, E::UpdateThis, E::UpdateOther { name: al.clone() }, E::CopyTooLarge,
            E::Conflict { id: id(), profile: al.clone(), kept: bo.clone(), other: cy.clone() },
            E::RemovedWhileChanged { id: id(), profile: al.clone(), removed: bo.clone(), changed: cy.clone() },
            E::CertificateDropped { profile: al.clone() },
        ].iter().map(sync_notice));
        for text in said {
            if english.contains(text.trim()) {
                left.push(format!("sync: {text}"));
            }
            left.extend(bare(&text).into_iter().map(|w| format!("sync: {w} (in no catalog entry, in “{text}”)")));
        }
        left.sort();
        left.dedup();
        assert!(left.is_empty(), "English in Spanish:\n{}", left.join("\n"));
    }
}
