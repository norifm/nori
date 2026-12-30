//! Drawing: a line of tabs, the page, two lines of the song playing and a line of keys; the full player
//! takes the window with its song and a panel. The page is painted in the season's colors. Every clickable
//! area is recorded in `App::hits` as it is drawn. Lists draw only visible rows.

use crate::i18n_gen::{tr, tr_dyn};
use std::borrow::Cow;
use std::collections::HashSet;
use std::time::Instant;

use nori_core::client::Starrable;
use crate::app::Seals;
use nori_core::providers::flow::SignInWhy;
use nori_core::providers::LibraryWait;
use nori_core::search::SearchShown;
use nori_core::sketch::{Art as Pictured, Reading, Sketch};
use nori_core::{Keyed, Song};
use nori_engine::State;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Widget};
use ratatui::Frame;
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use nori_core::browse::{AlbumSort, SongsView};

use crate::app::{App, Button, DeviceRow, Entry, Focus, HomeLine, Hit, LibLine, ListRef, Load, LoginLine, LoginOption, Overlay, Page, Panel, Place, SearchRow, Sel, Target, View, CERT_FIELDS, PANELS, PROXY_FIELDS};
use crate::art::{Art, Theme};
use crate::lyrics::Words;
use crate::keys::{Scope, BINDINGS};
use crate::settings_view::{self, EqRow, Line as SLine, SettingsView};
use crate::text::clock;

/// `s` cut to `w` columns, with an ellipsis if cut.
pub fn fit(s: &str, w: usize) -> Cow<'_, str> {
    if s.width() <= w {
        return Cow::Borrowed(s);
    }
    if w == 0 {
        return Cow::Borrowed("");
    }
    let mut out = String::with_capacity(w + 3);
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw + 1 > w {
            break;
        }
        used += cw;
        out.push(c);
    }
    out.push('…');
    Cow::Owned(out)
}

/// `s` cut or space-padded to exactly `w` columns.
fn pad(s: &str, w: usize) -> String {
    let cut = fit(s, w);
    let used = cut.width();
    let mut out = cut.into_owned();
    out.extend(std::iter::repeat_n(' ', w.saturating_sub(used)));
    out
}

/// `left` and right-aligned `right` in `w` columns, cutting `left` to fit.
fn spread<'a>(left: Vec<Span<'a>>, right: Span<'a>, w: usize) -> Line<'a> {
    let rw = right.content.width();
    let room = w.saturating_sub(rw + 1);
    let mut used = 0;
    let mut spans = Vec::with_capacity(left.len() + 2);
    for s in left {
        let sw = s.content.width();
        if used + sw <= room {
            used += sw;
            spans.push(s);
        } else {
            let cut = fit(&s.content, room - used).into_owned();
            used += cut.width();
            spans.push(Span::styled(cut, s.style));
            break;
        }
    }
    spans.push(Span::raw(" ".repeat(w.saturating_sub(used + rw))));
    spans.push(right);
    Line::from(spans)
}

/// Renders `w` clipped to the frame.
fn put<W: Widget>(f: &mut Frame, w: W, r: Rect) {
    let r = r.intersection(f.area());
    if r.width > 0 && r.height > 0 {
        f.render_widget(w, r);
    }
}

fn text(f: &mut Frame, r: Rect, s: &str, style: Style) {
    put(f, Paragraph::new(Span::styled(fit(s, r.width as usize).into_owned(), style)), Rect { height: r.height.min(1), ..r });
}

fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

/// A row `n` rows into `r`.
fn row_of(r: Rect, n: u16) -> Rect {
    Rect { y: r.y + n, height: 1, ..r }
}

/// `r` without its first `n` rows.
fn below(r: Rect, n: u16) -> Rect {
    Rect { y: r.y + n.min(r.height), height: r.height.saturating_sub(n), ..r }
}

/// A scrolling list with the selection kept in view and a scrollbar when it overflows.
#[allow(clippy::too_many_arguments)]
fn list<'a>(f: &mut Frame, area: Rect, sel: &mut Sel, len: usize, lref: ListRef, hits: &mut Vec<(Rect, Hit)>, t: &Theme, focused: bool, row: &dyn Fn(usize, usize) -> Line<'a>) {
    hits.push((area, Hit::List(lref)));
    let h = area.height as usize;
    sel.fit(h, len);
    let width = if len > h { area.width.saturating_sub(1) } else { area.width };
    for (n, i) in (sel.top..len.min(sel.top + h)).enumerate() {
        let r = Rect { x: area.x, y: area.y + n as u16, width, height: 1 };
        let mut line = row(i, width as usize);
        if i == sel.at {
            // The raised surface under every span, which keep their colors.
            let st = t.select(focused);
            line.spans.iter_mut().for_each(|s| s.style = s.style.patch(st));
            line = line.style(st);
        }
        put(f, Paragraph::new(line), r);
        hits.push((r, Hit::Row(lref, i)));
    }
    if len > h && area.width > 2 && h > 0 {
        let x = area.x + area.width - 1;
        let thumb = (h * h / len).clamp(1, h);
        let y0 = (sel.top * h) / len.max(1);
        for y in 0..h {
            let lit = y >= y0 && y < y0 + thumb;
            put(f, Paragraph::new(Span::styled(if lit { "┃" } else { "│" }, Style::default().fg(if lit { t.quiet } else { t.hair }))), Rect { x, y: area.y + y as u16, width: 1, height: 1 });
        }
    }
}

fn centred(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

/// A titled box on the raised surface over `r`, outlined; returns its inner area.
fn popup(f: &mut Frame, r: Rect, title: Span, t: &Theme) -> Rect {
    let block = Block::default().borders(Borders::ALL).border_type(BorderType::Rounded).title(title).border_style(Style::default().fg(t.line)).style(t.raised());
    let inner = block.inner(r);
    put(f, Clear, r);
    put(f, block, r);
    inner
}

/// A bold page title with a quiet line under it (none when empty); returns the area below plus a blank line.
fn heading(f: &mut Frame, area: Rect, title: &str, caption: &str, t: &Theme) -> Rect {
    if area.height < 3 {
        return area;
    }
    text(f, area, title, bold().fg(t.ink));
    if caption.is_empty() {
        return below(area, 2);
    }
    text(f, row_of(area, 1), caption, t.dim());
    below(area, 3)
}

// ---- songs as a table ----

/// Song table column widths in `w`: number, title, artist, album, time. Album only if asked and room;
/// artist dropped first.
fn columns(w: usize, album: bool) -> [usize; 5] {
    let num = 4;
    let time = 6;
    let rest = w.saturating_sub(num + time);
    if album && rest >= 66 {
        let title = rest * 44 / 100;
        let artist = rest * 28 / 100;
        [num, title, artist, rest - title - artist, time]
    } else if rest >= 34 {
        let title = rest * 60 / 100;
        [num, title, rest - title, 0, time]
    } else {
        [num, rest, 0, 0, time]
    }
}

fn table_head(f: &mut Frame, area: Rect, t: &Theme, album: bool) -> Rect {
    if area.height < 3 {
        return area;
    }
    let c = columns(area.width as usize, album);
    let mut s = String::new();
    s.push_str(&pad(" #", c[0]));
    s.push_str(&pad(tr("Title"), c[1]));
    if c[2] > 0 {
        s.push_str(&pad(tr("Artist"), c[2]));
    }
    if c[3] > 0 {
        s.push_str(&pad(tr("Album"), c[3]));
    }
    s.push_str(&format!("{:>w$}", format!("{} ", tr("Time")), w = c[4]));
    put(f, Paragraph::new(Span::styled(s, t.dim())), row_of(area, 0));
    below(area, 1)
}

/// What a song row marks after its title: that a jam guest asked for the song, else its seal where the
/// profile has favorites, as the core has it, else that it is a provider's.
struct Marks<'a> {
    stars: &'a Seals,
    hearts: bool,
    asked: HashSet<&'a str>,
    tags: Tags<'a>,
}

/// What names a profile's sources in rows: where the profile in use shows them
/// (`source_marks_shown`), an item of a source shows its tag before its name.
#[derive(Clone, Copy)]
struct Tags<'a> {
    prefs: &'a nori_core::settings::StoredPrefs,
    kinds: &'a nori_core::providers::Kinds,
    shown: bool,
}

impl<'a> Tags<'a> {
    fn of(prefs: &'a nori_core::settings::StoredPrefs, kinds: &'a nori_core::providers::Kinds) -> Tags<'a> {
        let list = nori_core::settings::ServerList { servers: prefs.servers.clone(), active_server_id: prefs.active_server_id.clone() };
        Tags { prefs, kinds, shown: nori_core::settings::source_marks_shown(list) }
    }

    /// `name`, after the tag of the source it comes from.
    fn named(&self, name: &str, source: &Option<String>) -> String {
        if self.shown && source.is_some() { format!("{} {name}", crate::text::source_tag(self.prefs, self.kinds, source)) } else { name.to_string() }
    }
}

impl<'a> Marks<'a> {
    fn of(stars: &'a Seals, rules: &nori_core::browse::ProfileRules, devices: &'a crate::app::Devices, tags: Tags<'a>) -> Marks<'a> {
        Marks { stars, hearts: rules.stars, asked: devices.asked(), tags }
    }

    fn mark(&self, s: &Song) -> (&'static str, bool) {
        if self.asked.contains(s.id.as_str()) {
            (crate::text::asked(), false)
        } else if self.hearts && self.stars.starred(Starrable::Song, &s.key(), s.starred) {
            (SEAL, true)
        } else if s.is_provider() {
            (crate::text::remote(), false)
        } else {
            ("", false)
        }
    }
}

/// The seal: a liked song's mark in rows.
const SEAL: &str = "好";

/// Each season's mark, in `Season` order.
const KANJI: [&str; 4] = ["春", "夏", "秋", "冬"];

/// A song table row; `number` 0 shows none, `playing` shows a marker instead; its mark as `marks` say.
fn song_line(s: &Song, marks: &Marks, number: usize, w: usize, t: &Theme, playing: bool, album: bool) -> Line<'static> {
    let c = columns(w, album);
    let num = if playing {
        Span::styled(pad("  ▶", c[0]), t.current())
    } else if number == 0 {
        Span::raw(pad("", c[0]))
    } else {
        Span::styled(pad(&format!("{number:>3}"), c[0]), t.dim())
    };
    let (mark, sealed) = marks.mark(s);
    let title_style = if playing { t.current() } else { Style::default().fg(t.ink) };
    let tw = c[1].saturating_sub(mark.width() + 2);
    let mut spans = vec![num, Span::styled(pad(&marks.tags.named(&s.title, &s.source), tw), title_style), Span::styled(pad(mark, mark.width() + 2), if sealed { Style::default().fg(t.accent) } else { t.dim() })];
    if c[2] > 0 {
        spans.push(Span::styled(pad(&s.artist, c[2].saturating_sub(2)), t.dim()));
        spans.push(Span::raw("  "));
    }
    if c[3] > 0 {
        spans.push(Span::styled(pad(&s.album, c[3].saturating_sub(2)), t.dim()));
        spans.push(Span::raw("  "));
    }
    // A station runs on without an end.
    let length = if nori_core::is_radio(&s.id) { String::new() } else { clock(s.duration as i64 * 1000) };
    spans.push(Span::styled(format!("{length:>w$} ", w = c[4] - 1), t.dim()));
    Line::from(spans)
}

/// An album, artist, playlist or song as one row: its name, then what it is by, and its year or count at
/// the end.
fn item_line(item: Entry, w: usize, t: &Theme, starred: bool, playing: bool, tags: Tags) -> Line<'static> {
    item_line_led(item, w, t, starred, playing, tags, "")
}

/// [`item_line`] with `lead` before its maker ("Album · Artist").
fn item_line_led(item: Entry, w: usize, t: &Theme, starred: bool, playing: bool, tags: Tags, lead: &str) -> Line<'static> {
    let (name, by, end) = match item {
        Entry::Album(a) => (tags.named(&a.name, &a.source), a.artist.clone(), if a.year > 0 { a.year.to_string() } else { String::new() }),
        Entry::Song(s) => (tags.named(&s.title, &s.source), s.artist.clone(), clock(s.duration as i64 * 1000)),
        Entry::Playlist(p) | Entry::DownloadedPlaylist(p) => (tags.named(&p.name, &p.source), p.owner.clone().unwrap_or_default(), crate::text::playlist_line(p)),
        Entry::Mix(m) => (crate::text::mix_name(m.name).to_string(), String::new(), String::new()),
        Entry::Genre(g) => (g.name.clone(), String::new(), crate::text::count(g.song_count as u64, "song", "songs")),
        Entry::Decade(d) => (crate::text::decade(d.start), String::new(), crate::text::count(d.song_count as u64, "song", "songs")),
        Entry::Folder(f) => (tags.named(&crate::text::folder_title(&f.name), &f.source), String::new(), String::from("/")),
        Entry::Artist(a) => (tags.named(&a.name, &a.source), String::new(), a.album_count.map(crate::text::albums).unwrap_or_default()),
    };
    let by = match (lead.is_empty(), by.is_empty()) {
        (true, _) => by,
        (false, true) => lead.to_string(),
        (false, false) => format!("{lead} · {by}"),
    };
    let name = name.as_str();
    let name_w = (w * 11 / 20).max(12);
    let seal = if starred { format!(" {SEAL}") } else { String::new() };
    let name_style = if playing { t.current() } else { Style::default().fg(t.ink) };
    let left = vec![Span::styled(pad(&format!("{}{seal}", fit(name, name_w.saturating_sub(seal.width() + 2))), name_w), name_style), Span::styled(by, t.dim())];
    spread(left, Span::styled(format!("{end} "), t.dim()), w)
}

// ---- the frame ----

/// Draws the frame showing the app at `now`.
#[allow(clippy::needless_option_as_deref)]
pub fn draw(f: &mut Frame, app: &mut App, mut art: Option<&mut Art>, now: Instant) {
    app.hits.clear();
    (app.shown.clock, app.shown.clock_at) = (false, None);
    if app.full || app.view == View::Login || app.setup.is_some() {
        app.shown.reveal = None;
    }
    let previous = app.shown.sketch.take().filter(|area| app.shown.sketch_due && !area.is_empty());
    app.shown.sketch_due = app.sketch_from.is_some_and(|at| now.saturating_duration_since(at) >= crate::app::QUICK_LOAD);
    app.shown.position_ms = app.now.position(now);
    let area = f.area();
    let t = app.look;
    put(f, Block::default().style(t.ground()), area);
    let area = standing_notice(f, area, app, &t);
    if app.view == View::Login || app.setup.is_some() {
        if app.setup.is_some() {
            setup(f, area, app, &t);
        } else {
            login(f, area, app, &t);
        }
        overlay(f, area, app, &t);
        crate::art::finish(f.buffer_mut(), app.colors);
        return;
    }
    let rows = crate::chrome::rows(area);
    if app.full {
        let body = Rect { height: area.height.saturating_sub(rows.foot.height), ..area };
        full_player(f, body, app, art.as_deref_mut());
    } else {
        tab_line(f, rows.head, app, &t);
        page_view(f, rows.page, app, &t);
        sketch_motion(f, rows.page, app, previous, now);
        now_playing(f, rows.now, app, &t);
    }
    foot(f, rows.foot, app, &t);
    if !(app.full && app.panel == Panel::Devices) {
        jam_call(f, area, app, &t);
    }
    // In the player the output picker and a device's page take the place of Devices, leaving the song visible.
    if !(app.full && app.panel == Panel::Devices && app.over_devices()) {
        overlay(f, area, app, &t);
    }
    if let Some(j) = app.devices.jam.as_ref().filter(|j| j.peer_prompt) {
        app.hits.clear();
        let width = area.width.min(56);
        let message = if j.hosting { crate::text::jam_peer_host() } else { crate::text::jam_peer_guest() };
        let lines = wrap(message, width.saturating_sub(4).max(1) as usize);
        let height = (lines.len() as u16 + 4).min(area.height);
        let r = Rect { x: area.x + (area.width - width) / 2, y: area.y + (area.height - height) / 2, width, height };
        let inner = popup(f, r, Span::styled(tr("Use P2P for this Jam?"), bold().fg(t.ink)), &t);
        for (i, line) in lines.iter().take(inner.height.saturating_sub(1) as usize).enumerate() {
            text(f, row_of(inner, i as u16), line, t.dim());
        }
        let answers = [(Span::styled(format!("Y {}", tr("Use P2P")), t.current()), Button::JamAnswer(true)), (Span::styled(format!("Esc {}", tr("Cancel")), Style::default().fg(t.ink)), Button::JamAnswer(false))];
        buttons(f, &mut app.hits, row_of(inner, inner.height.saturating_sub(1)), &answers);
    }
    crate::art::finish(f.buffer_mut(), app.colors);
}

/// Who knocks at the jam, or the song asked for, over the page's top until answered or listed by the devices.
fn jam_call(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    use nori_core::remote::JamCall;
    let Some(asked) = app.devices.jam.as_ref().map(|j| &j.asked).filter(|a| !a.is_empty()) else { return };
    let (yes, downloads) = match &asked[0] {
        JamCall::Knock { .. } => (tr("Let in"), false),
        JamCall::Song { provider, .. } => (tr("Accept"), *provider),
    };
    let width = area.width.saturating_sub(4).min(52);
    let room = width.saturating_sub(4) as usize;
    let mut lines: Vec<(String, Style)> = wrap(&crate::text::jam_call(&asked[0]), room).into_iter().take(2).map(|l| (l, bold().fg(t.ink))).collect();
    if downloads {
        lines.extend(wrap(crate::text::jam_downloads(), room).into_iter().map(|l| (l, t.dim())));
    }
    let more = asked.len() - 1;
    let height = lines.len() as u16 + 3;
    if width < 24 || area.height < height + 2 {
        return;
    }
    let r = Rect { x: area.x + (area.width - width) / 2, y: area.y + 1, width, height };
    // A click beside the answers opens the devices, which list everyone who waits.
    app.hits.push((r, Hit::Button(Button::Panel(Panel::Devices))));
    let inner = popup(f, r, Span::styled(format!(" {} ", crate::text::jam_guest()), t.dim()), t);
    let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
    for (i, (line, style)) in lines.iter().enumerate() {
        text(f, row_of(inner, i as u16), line, *style);
    }
    let foot = row_of(inner, lines.len() as u16);
    if more > 0 {
        let more = format!("+{more}");
        let w = more.len() as u16;
        text(f, Rect { x: foot.x + foot.width.saturating_sub(w), width: w, ..foot }, &more, t.dim());
    }
    let answers = [(Span::styled(format!("Y {yes}"), t.current()), Button::JamAnswer(true)), (Span::styled(format!("Z {}", tr("Decline")), Style::default().fg(t.ink)), Button::JamAnswer(false))];
    buttons(f, &mut app.hits, foot, &answers);
}

/// The standing notice along the top while it stands, on the raised surface over a hairline: its words
/// whole, wrapped, and the key that closes it. The repair's first, then that another device unpaired this
/// computer. Returns the area under it.
fn standing_notice(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) -> Rect {
    let unpaired = || app.unpaired.clone().map(|name| (crate::text::sync_event(&nori_core::sync::SyncEvent::Unpaired { name }), true));
    let Some((words, saved)) = app.repair.as_ref().map(|r| (crate::text::repaired(r), r.saved)).or_else(unpaired) else { return area };
    let close = keys_line(crate::text::hints::NOTICE, t);
    let close_w = close.width() as u16;
    let words_w = area.width.saturating_sub(close_w + 4);
    let lines = wrap(&words, words_w as usize);
    let height = (lines.len() as u16 + 1).min(area.height);
    put(f, Block::default().style(t.raised()), Rect { height, ..area });
    let style = Style::default().fg(if saved { t.ink } else { Color::LightRed });
    for (n, l) in lines.into_iter().enumerate() {
        put(f, Paragraph::new(Span::styled(l, style)), Rect { x: area.x + 1, y: area.y + n as u16, width: words_w, height: 1 });
    }
    let r = Rect { x: area.x + area.width.saturating_sub(close_w + 1), y: area.y, width: close_w.min(area.width), height: 1 };
    put(f, Paragraph::new(close), r);
    app.hits.push((r, Hit::Button(Button::CloseNotice)));
    put(f, Paragraph::new(Span::styled("─".repeat(area.width as usize), Style::default().fg(t.hair))), row_of(area, height.saturating_sub(1)));
    below(area, height)
}

/// The tabs, the one open in the accent; on the right the server, and how it answers when it does not.
fn tab_line(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    if area.height == 0 {
        return;
    }
    let open = crate::chrome::tab_name(app.view);
    let tabs = crate::chrome::tabs(area);
    let used = tabs.last().map_or(area.x, |(_, r)| r.x + r.width);
    for (view, r) in tabs {
        let name = crate::chrome::tab_name(view);
        put(f, Paragraph::new(Span::styled(name, if name == open { t.current() } else { t.dim() })), r);
        // The library's tab opens the section last open.
        let to = if view == View::Albums { app.library() } else { view };
        app.hits.push((r, Hit::Tab(to)));
    }
    let (state, colour) = if app.offline {
        (crate::text::offline(), Some(Color::Yellow))
    } else if app.unreachable.is_some() {
        (crate::text::unreachable(), Some(Color::LightRed))
    } else {
        ("", None)
    };
    let server = fit(&app.profile_name(), 24).into_owned();
    let w = (server.width() + if state.is_empty() { 0 } else { state.width() + 2 }) as u16;
    if used + 4 + w > area.x + area.width {
        return;
    }
    let mut spans = Vec::new();
    if let Some(c) = colour.filter(|_| !t.mono) {
        spans.push(Span::styled(format!("{state}  "), Style::default().fg(c)));
    } else if !state.is_empty() {
        spans.push(Span::styled(format!("{state}  "), bold()));
    }
    spans.push(Span::styled(server, t.dim()));
    put(f, Paragraph::new(Line::from(spans)), Rect { x: area.x + area.width - w - 1, width: w, ..area });
}

/// The keys of what has them, or the last note while it shows, and at the end what the downloads are
/// doing. A click shows every key.
fn foot(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    if area.height == 0 {
        return;
    }
    let mut r = Rect { x: area.x + 1, width: area.width.saturating_sub(2), ..area };
    app.hits.push((r, Hit::Button(Button::Help)));
    if let Some(w) = &app.work {
        let line = work_line(w, t);
        let width = (line.width() as u16).min(r.width);
        put(f, Paragraph::new(line), Rect { x: r.x + r.width - width, width, ..r });
        r.width = r.width.saturating_sub(width + 2);
    }
    if let Some((msg, error, _)) = &app.note {
        let style = if *error { Style::default().fg(Color::LightRed) } else { Style::default().fg(t.ink) };
        return text(f, r, msg, style);
    }
    let line = keys_line(hints(app), t);
    let line = if line.width() > r.width as usize { spread(line.spans, Span::raw(""), r.width as usize) } else { line };
    put(f, Paragraph::new(line), r);
}

/// Keys, each in ink with what it does quiet after it.
fn keys_line(keys: &[(&'static str, &'static str)], t: &Theme) -> Line<'static> {
    let mut spans = Vec::new();
    for &(k, word) in keys {
        if !spans.is_empty() {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(k, Style::default().fg(t.ink)));
        spans.push(Span::styled(format!(" {}", tr(word)), t.dim()));
    }
    Line::from(spans)
}

/// What the downloads are doing, a bar of how far, and what is left: the bytes, then the work after them.
fn work_line(w: &nori_core::transfers::Progress, t: &Theme) -> Line<'static> {
    use nori_core::transfers::Progress;
    const BAR: usize = 10;
    let (what, left) = crate::text::progress(w);
    let done = match w {
        Progress::Fetching(n) => n.permille as f32 / 1000.0,
        Progress::Processing { work, after_fetching } => (*after_fetching as u8 as f32 + work.permille as f32 / 1000.0) / (1.0 + *after_fetching as u8 as f32),
    };
    let filled = ((done.clamp(0.0, 1.0) * BAR as f32).round() as usize).min(BAR);
    let mut spans = vec![Span::styled(format!("{what} "), Style::default().fg(t.ink)), Span::styled("━".repeat(filled), Style::default().fg(t.ink)), Span::styled("─".repeat(BAR - filled), t.dim())];
    if !left.is_empty() {
        spans.push(Span::styled(format!(" {left}"), t.dim()));
    }
    Line::from(spans)
}

/// The keys the line along the bottom shows for what has them.
fn hints(app: &App) -> &'static [(&'static str, &'static str)] {
    use crate::text::hints as h;
    if app.choosing_output() {
        return h::DEVICE_CHOICE;
    }
    if matches!(app.overlay, Some(Overlay::DevicePage { .. })) {
        return h::DEVICE_LINK;
    }
    if app.view == View::Search && app.search.editing && !app.full {
        return h::TYPING;
    }
    if app.full {
        return match app.panel {
            Panel::Queue => h::QUEUE,
            Panel::Lyrics => h::LYRICS,
            Panel::Devices => match app.devices.rows().get(app.devices.sel.at) {
                Some(DeviceRow::Offline) => h::DEVICE_SWITCH,
                Some(DeviceRow::Here) if app.devices.picks_output() => h::DEVICE_OPEN,
                Some(DeviceRow::Manage | DeviceRow::Pair | DeviceRow::Controlled(_)) => h::DEVICE_OPEN,
                Some(DeviceRow::Device(_)) => match app.devices.page_selected() {
                    Some(i) if app.devices.controls_at(i) => h::DEVICE_OPEN,
                    Some(_) => h::DEVICE_MENU,
                    None => h::DEVICES,
                },
                _ => h::DEVICES,
            },
            Panel::Playing => h::PLAYING,
        };
    }
    if app.library_waits().is_some() {
        return h::FILES_AWAY;
    }
    let filtering = app.page().is_none() && app.library.find.typing || app.page().and_then(Page::find).is_some_and(|f| f.typing);
    if filtering {
        return h::FILTERING;
    }
    if let Some(p) = app.page() {
        if let Page::Playlist { detail: Load::Ready(d), filter, .. } = p {
            return if nori_core::pages::filter_offered(d.songs.len() as u32, filter.shown()) { h::FILTERED_PLAYLIST } else { h::PLAYLIST };
        }
        // A genre's or a decade's page showing one of the Library's lists: its keys, as the Library's.
        return match p.scoped().map(|(_, view)| view) {
            Some(View::Albums) if app.library.album_order.sort != AlbumSort::Random => h::SCOPE_ALBUMS,
            Some(View::Albums) => h::SCOPE_SORTED,
            Some(View::Artists) => h::SCOPE_ARTISTS,
            Some(_) => h::SCOPE_SONGS,
            None => h::PAGE,
        };
    }
    match app.view {
        View::Home if app.home.line() == Some(crate::app::HomeLine::Offer) => h::OFFER,
        View::Home => h::HOME,
        View::Settings => app.settings.hints(),
        View::Equalizer => h::EQUALIZER,
        View::Support => h::SUPPORT,
        View::Downloads => h::DOWNLOADS,
        View::Search => h::RESULTS,
        View::Albums if app.rules.indexed && app.library.album_order.sort != AlbumSort::Random => h::ALBUMS,
        View::Albums | View::Songs => h::SORTED,
        View::All => h::ALL,
        View::History => h::HISTORY,
        View::Stats if !app.stats.dated() => h::RECENT_STATS,
        View::Stats => h::STATS,
        View::Artists => h::ARTISTS,
        _ => h::LIBRARY,
    }
}

// ---- the page ----

fn page_view(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    if area.width < 4 || area.height < 2 {
        return;
    }
    let mut area = Rect { x: area.x + 1, width: area.width - 2, ..area };
    if let Some(e) = &app.unreachable {
        text(f, area, &crate::text::stored_only(e), Style::default().fg(Color::LightRed));
        area = below(area, 1);
    }
    let inner = below(area, 1);
    let focused = app.focus == Focus::Main;
    if !app.pages.is_empty() {
        return page(f, inner, app, t, focused);
    }
    if let Some(wait) = app.library_waits() {
        let title = if app.view == View::Home { crate::text::listen_now() } else { app.view.name() };
        if wait == LibraryWait::Host {
            let body = heading(f, inner, title, "", t);
            return empty(f, body, t, tr("Waiting for the host to let you in"));
        }
        if wait == LibraryWait::Profile {
            let body = heading(f, inner, title, "", t);
            empty(f, body, t, tr("Nothing here yet"));
            return buttons(f, &mut app.hits, Rect { height: 1, ..below(body, 2) }, &[(Span::styled(format!(" {} ", tr("Add profile")), t.select(focused)), Button::AddProfile)]);
        }
        let body = heading(f, inner, title, tr("On another device"), t);
        return empty(f, body, t, tr("These files are on another device. Open nori there."));
    }
    match app.view {
        View::Home => home(f, inner, app, t, focused),
        View::Search => search(f, inner, app, t, focused),
        View::All | View::Albums | View::Artists | View::Songs | View::Playlists | View::Genres | View::Folders | View::Radio => {
            let body = sections(f, inner, app, t);
            library_section(f, body, app, t, focused);
        }
        View::History => history(f, inner, app, t, focused),
        View::Stats => stats(f, inner, app, t),
        View::Favorites => favorites(f, inner, app, t, focused),
        View::Downloads => downloads(f, inner, app, t, focused),
        View::Equalizer => equalizer(f, inner, app, t, focused),
        View::Settings => settings(f, inner, app, t, focused),
        View::Support => support(f, inner, app, t, focused),
        View::Login => {}
    }
}

fn section_style(t: &Theme, selected: bool) -> Style {
    if selected { bold().fg(t.ink).add_modifier(Modifier::UNDERLINED) } else { t.dim() }
}

/// The library's head, as the phone's: its places on a row, then its sections' chips, the chosen one bold
/// and underlined (All has none: it is the page with none chosen), a blank line under each row; returns the
/// area under them.
fn sections(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) -> Rect {
    let mut area = area;
    // The places, with what the downloads weigh.
    let places = app.places();
    if !places.is_empty() {
        let size = app.library.downloads_bytes.map(|b| nori_core::numbers::bytes(b, nori_core::numbers::POINT));
        let mut x = area.x;
        for p in places {
            let mut spans = vec![Span::styled(crate::text::place(p), Style::default().fg(t.ink))];
            if let Some(size) = size.as_ref().filter(|_| p == Place::Downloads) {
                spans.push(Span::styled(format!(" {size}"), t.dim()));
            }
            let line = Line::from(spans);
            let w = line.width() as u16;
            if x + w > area.x + area.width {
                break;
            }
            let r = Rect { x, width: w, ..row_of(area, 0) };
            put(f, Paragraph::new(line), r);
            app.hits.push((r, Hit::Place(p)));
            x += w + 3;
        }
        area = below(area, 2);
    }
    // The sections' chips, All first.
    let chips = app.sections();
    if !chips.is_empty() {
        let mut x = area.x;
        for v in chips {
            let name = v.name();
            let w = name.width() as u16;
            if x + w > area.x + area.width {
                break;
            }
            let style = section_style(t, v == app.view);
            let r = Rect { x, width: w, ..row_of(area, 0) };
            put(f, Paragraph::new(Span::styled(name, style)), r);
            app.hits.push((r, Hit::Chip(v)));
            x += w + 3;
        }
        area = below(area, 2);
    }
    area
}

fn failed(f: &mut Frame, area: Rect, t: &Theme, e: &str) {
    let text = vec![
        Line::from(Span::styled(tr("Could not load this page"), Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD))),
        Line::from(Span::styled(e.to_string(), Style::default().fg(t.ink))),
        Line::from(""),
        Line::from(Span::styled(tr("R tries again"), t.dim())),
    ];
    put(f, Paragraph::new(text).wrap(ratatui::widgets::Wrap { trim: true }), Rect { height: area.height.min(6), ..area });
}

/// A band of lighter ink crosses the placeholders. The answer takes their cells and gains ink in place.
fn sketch_motion(f: &mut Frame, page: Rect, app: &mut App, previous: Option<Rect>, now: Instant) {
    if !app.sketch_moves() {
        app.shown.reveal = None;
        return;
    }
    let t = app.look;
    let shown = &mut app.shown;
    if let Some(area) = shown.sketch {
        shown.reveal = None;
        if !shown.sketch_due {
            return;
        }
        let elapsed = now.saturating_duration_since(app.sketch_from.unwrap_or(now)).saturating_sub(crate::app::QUICK_LOAD);
        let center = (elapsed.as_secs_f32() / shown.sheen.as_secs_f32()).fract() * 1.5 - 0.25;
        let buf = f.buffer_mut();
        for x in area.left()..area.right() {
            let distance = ((x - area.x) as f32 / area.width as f32 - center).abs();
            let ink = crate::art::blend(t.quiet, t.ink, (1.0 - 4.0 * distance).max(0.0));
            for y in area.top()..area.bottom() {
                let cell = &mut buf[(x, y)];
                if cell.symbol() == "░" {
                    cell.fg = ink;
                }
            }
        }
    } else {
        if let Some(area) = previous {
            shown.reveal = Some((area, now));
        }
        let Some((area, start)) = shown.reveal else { return };
        let progress = now.saturating_duration_since(start).as_secs_f32() / shown.fade.as_secs_f32();
        if progress >= 1.0 {
            shown.reveal = None;
            return;
        }
        let area = area.intersection(page);
        let buf = f.buffer_mut();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                let cell = &mut buf[(x, y)];
                cell.fg = crate::art::blend(t.line, cell.fg, progress);
            }
        }
    }
}

/// A loading page's placeholders, as the core sketches `reading` (`sketch`, `known`: its head shows
/// already): dim blocks where its lines will stand. Shown once the read outlasts the core's
/// quick-load time (`Shown::sketch_due`); until then the page is blank.
fn sketch(f: &mut Frame, area: Rect, t: &Theme, shown: &mut crate::app::Shown, reading: Reading, known: bool) {
    shown.sketch = Some(area);
    if !shown.sketch_due {
        return;
    }
    let w = area.width.saturating_sub(4) as usize;
    let bar = |share: f32| "░".repeat(((w as f32 * share) as usize).max(1));
    // Lines of their own lengths, so rows read as titles.
    const SHARES: [f32; 8] = [0.32, 0.24, 0.38, 0.28, 0.35, 0.21, 0.3, 0.36];
    let mut lines: Vec<Line> = Vec::new();
    let row = |i: usize, art: Pictured| {
        let lead = if art == Pictured::Number { format!("{:>3}  ", "░") } else { "  ".to_string() };
        let second = match art {
            Pictured::Bare => String::new(),
            _ => format!("   {}", bar(SHARES[(i + 3) % 8] * 0.7)),
        };
        Line::from(Span::styled(format!("{lead}{}{second}", bar(SHARES[i % 8])), t.dim()))
    };
    for part in nori_core::sketch::sketch(reading, known) {
        match part {
            Sketch::Head { .. } => {
                lines.extend([bar(0.4), bar(0.25), bar(0.3)].map(|b| Line::from(Span::styled(format!("  {b}"), t.dim()))));
                lines.push(Line::from(""));
            }
            Sketch::Shelf { art } => {
                lines.push(Line::from(Span::styled(format!("  {}", bar(0.18)), t.dim())));
                lines.extend((0..4).map(|i| row(i, art)));
                lines.push(Line::from(""));
            }
            Sketch::Grid { art } | Sketch::Rows { art } => lines.extend((0..area.height as usize).map(|i| row(i, art))),
        }
    }
    put(f, Paragraph::new(lines), area);
}

fn empty(f: &mut Frame, area: Rect, t: &Theme, text: &str) {
    put(f, Paragraph::new(Span::styled(text.to_string(), t.dim())).wrap(ratatui::widgets::Wrap { trim: true }), Rect { height: area.height.min(2), ..area });
}

fn home(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, focused: bool) {
    let area = heading(f, area, crate::text::listen_now(), "", t);
    let lines = app.home.lines();
    if lines.is_empty() {
        match &app.home.shelves {
            Load::Failed(e) => failed(f, area, t, e),
            Load::Ready(rows) if rows.iter().all(Option::is_some) => empty(f, area, t, tr("Nothing here yet")),
            _ => sketch(f, area, t, &mut app.shown, Reading::Home, false),
        }
        return;
    }
    let playing = app.song.as_ref().map(nori_core::Keyed::key);
    let App { home, hits, seals, rules, prefs, settings, .. } = app;
    let tags = Tags::of(prefs, &settings.own.kinds);
    let h = &*home;
    let row = |i: usize, w: usize| match lines[i] {
        HomeLine::Offline => Line::from(Span::styled(format!("{} · {}", tr("Offline mode"), tr("Turn off")), t.current())),
        HomeLine::Filters => {
            let label = h.selected.as_ref().map_or_else(|| tr("All"), |f| f.label.as_str());
            let mark = if h.selected.is_some() && h.filtered.is_none() { "…" } else { " ▾" };
            Line::from(Span::styled(format!("{label}{mark}"), bold().fg(t.ink)))
        }
        HomeLine::Offer => offer_line(h.offer.shown(), w, t),
        HomeLine::Shelf(at) => {
            let more = if h.count(at) > crate::app::HOME_ENTRIES { crate::text::show_all() } else { "" };
            spread(vec![Span::styled(h.title(at).to_string(), bold().fg(t.ink))], Span::styled(format!("{more} "), t.dim()), w)
        }
        HomeLine::Entry(at, n) => {
            let Some(item) = h.entry(at, n) else { return Line::from("") };
            let mut line = item_line(item, w.saturating_sub(2), t, starred(item, seals, rules.stars), is_playing(item, playing.as_ref()), tags);
            line.spans.insert(0, Span::raw("  "));
            line
        }
        HomeLine::Gap => Line::from(""),
    };
    let mut sel = home.sel;
    list(f, area, &mut sel, lines.len(), ListRef::Home, hits, t, focused, &row);
    home.sel = sel;
    // The offer's own words act on it too.
    if let Some(r) = app.hits.iter().find(|(_, h)| *h == Hit::Row(ListRef::Home, 0)).map(|(r, _)| *r).filter(|_| app.home.offer.shown().is_some() && sel.top == 0) {
        let words = [(Span::styled(crate::text::resume(), bold().fg(t.ink)), Button::Resume), (Span::styled(crate::text::close(), t.dim()), Button::Dismiss)];
        let w: u16 = words.iter().map(|(s, _)| s.width() as u16 + 3).sum::<u16>() - 3;
        let at = Rect { x: r.x + r.width.saturating_sub(w + 2), width: w, ..r };
        buttons(f, &mut app.hits, at, &words);
    }
}

/// The queue another device left, offered to carry on here: what it is called, the song, and where it
/// stands; its Resume and Close are drawn over its end.
fn offer_line(offer: Option<&nori_core::library::QueueOffer>, w: usize, t: &Theme) -> Line<'static> {
    let Some(o) = offer else { return Line::from("") };
    let Some(song) = o.songs.get(o.index as usize) else { return Line::from("") };
    let place = crate::text::offer_place(&song.artist, o.index + 1, o.songs.len());
    let left = vec![Span::styled(format!("{}  ", crate::text::continue_label()), t.dim()), Span::styled(song.title.clone(), bold().fg(t.ink)), Span::styled(format!("  {place}"), t.dim())];
    let room = crate::text::resume().width() + crate::text::close().width() + 6;
    spread(left, Span::raw(" ".repeat(room)), w)
}

/// Whether `item` shows its seal: starred, as the core has it.
fn starred(item: Entry, seals: &Seals, stars: bool) -> bool {
    stars
        && match item {
            Entry::Album(a) => seals.starred(Starrable::Album, &a.key(), a.starred),
            Entry::Artist(a) => seals.starred(Starrable::Artist, &a.key(), a.starred),
            Entry::Song(s) => seals.starred(Starrable::Song, &s.key(), s.starred),
            Entry::Playlist(p) => p.starred.is_some_and(|listed| seals.starred(Starrable::Playlist, &p.key(), listed)),
            Entry::DownloadedPlaylist(_) | Entry::Mix(_) | Entry::Genre(_) | Entry::Decade(_) | Entry::Folder(_) => false,
        }
}

fn is_playing(item: Entry, playing: Option<&nori_core::ItemKey>) -> bool {
    matches!(item, Entry::Song(s) if playing.is_some_and(|p| nori_core::Keyed::is(s, p)))
}

/// How far a list has loaded: its length once read, or why it was not.
fn state<T>(load: &Load<Vec<T>>) -> Result<Option<usize>, String> {
    match load {
        Load::Ready(v) | Load::Replacing(v) => Ok(Some(v.len())),
        Load::Failed(e) => Err(e.clone()),
        _ => Ok(None),
    }
}

/// A library section: how many it holds and its order on one line, then shuffling it (an
/// account's albums or songs), then its entries; in Artist order the albums under a line for each artist.
fn library_section(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, focused: bool) {
    let view = app.view;
    let lines = app.library_lines();
    let playing = app.song.as_ref().map(nori_core::Keyed::key);
    let App { library: l, hits, seals, rules, devices, prefs, settings, shown, .. } = app;
    let tags = Tags::of(prefs, &settings.own.kinds);
    let d = Drawn { t, focused, hits, seals, stars: rules.stars, tags, marks: Marks::of(seals, rules, devices, tags), playing, song: app.song.as_ref(), shown };
    let (sel, lref) = match view {
        View::Albums => (l.lists.albums_sel, ListRef::Albums),
        View::Artists => (l.lists.artists_sel, ListRef::Artists),
        View::Songs => (l.lists.songs_sel, ListRef::Songs),
        View::Genres => (l.genres_sel, ListRef::Genres),
        View::Folders => (l.folders_sel, ListRef::Folders),
        View::Radio => (l.stations_sel, ListRef::Radio),
        View::All => (l.all_sel, ListRef::All),
        _ => (l.playlists_sel, ListRef::Playlists),
    };
    let sel = section_list(f, area, d, l, Listed { view, lines: &lines, lists: &l.lists, find: &l.find, sel, lref });
    *match view {
        View::Albums | View::Artists | View::Songs => l.lists.sel_mut(view),
        View::Genres => &mut l.genres_sel,
        View::Folders => &mut l.folders_sel,
        View::Radio => &mut l.stations_sel,
        View::All => &mut l.all_sel,
        _ => &mut l.playlists_sel,
    } = sel;
}

/// What a list's rows are drawn with beside the list: the theme, whether it has the keys, where its rows
/// are hit, the seals and source tags of its items, the song playing, and what its sketch showed.
struct Drawn<'a> {
    t: &'a Theme,
    focused: bool,
    hits: &'a mut Vec<(Rect, Hit)>,
    seals: &'a Seals,
    stars: bool,
    tags: Tags<'a>,
    marks: Marks<'a>,
    playing: Option<nori_core::ItemKey>,
    song: Option<&'a Song>,
    shown: &'a mut crate::app::Shown,
}

/// A library section to draw: section `view` of the Library (its Albums, Artists and Songs those of `lists`,
/// the Library's or a genre's or a decade's page's), its `lines` as `find` keeps them, its selection, and
/// what its rows say when hit.
struct Listed<'a> {
    view: View,
    lines: &'a [LibLine],
    lists: &'a crate::app::Lists,
    find: &'a crate::app::Filter,
    sel: Sel,
    lref: ListRef,
}

/// Section `s` of the Library `l` as the Library draws it ([`library_section`]), and its selection after.
fn section_list(f: &mut Frame, area: Rect, d: Drawn, l: &crate::app::Library, s: Listed) -> Sel {
    let Drawn { t, focused, hits, seals, stars, tags, marks, playing, song: now, shown } = d;
    let Listed { view, lines, lists, find, mut sel, lref } = s;
    let reading = match view {
        View::Albums => Reading::Albums,
        View::Artists => Reading::Artists,
        View::Songs => Reading::Songs,
        View::Genres | View::Folders | View::Radio => Reading::Genres,
        _ => Reading::Playlists,
    };
    let (loaded, more, one, many) = match view {
        View::All => (state(&l.all), false, "item", "items"),
        View::Albums => (state(&lists.albums), lists.album_pages.more(), "album", "albums"),
        View::Artists => (state(&lists.artists), false, "artist", "artists"),
        View::Songs => (state(&lists.songs), lists.song_pages.more(), "song", "songs"),
        View::Genres => (state(&l.genres), false, "genre", "genres"),
        View::Folders => (state(&l.folders), false, "folder", "folders"),
        View::Radio => (state(&l.stations), false, "", ""),
        _ => (state(&l.playlists), false, "playlist", "playlists"),
    };
    use nori_core::browse::{library_sort_direction, sort_way, SortDirection};
    let arrow = |way| match way {
        SortDirection::Ascending => " ↑",
        SortDirection::Descending => " ↓",
        SortDirection::Shuffled => "",
    };
    let direction = match view {
        View::All => arrow(sort_way(library_sort_direction(l.library_sort), l.library_reversed)),
        View::Albums => arrow(l.album_order.way(l.album_order.sort)),
        _ => "",
    };
    let (order, favorites, chips) = match view {
        View::All => (Some(crate::text::library_sort(l.library_sort)), false, Vec::new()),
        View::Albums => (Some(crate::text::album_sort(l.album_order.sort)), lists.albums_favorites, crate::text::filter_chips(&lists.albums_filter)),
        View::Artists => (Some(crate::text::artist_sort(l.artist_sort)), false, Vec::new()),
        View::Playlists => (Some(crate::text::playlist_sort(l.playlist_sort)), false, Vec::new()),
        View::Songs => (Some(crate::text::song_sort(&l.song_sort)), lists.songs_favorites, crate::text::filter_chips(&lists.songs_filter)),
        _ => (None, false, Vec::new()),
    };
    let filtered = !chips.is_empty();
    let caption = match &loaded {
        // The All page's shelves are each a section's head: no count stands for them.
        Ok(Some(n)) if !matches!(view, View::All | View::Radio) => crate::text::count(*n as u64, one, many) + if more { "+" } else { "" },
        _ => String::new(),
    };
    let active = if chips.is_empty() { String::new() } else { format!("{}   ", chips.join(" · ")) };
    let only = if favorites { format!("{}   ", crate::text::favorites_only()) } else { String::new() };
    let sort = order.map_or_else(String::new, |o| format!("{active}{only}{}  {o}{direction} ", crate::text::sort_by()));
    put(f, Paragraph::new(spread(vec![Span::styled(caption, t.dim())], Span::styled(sort, t.dim()), area.width as usize)), row_of(area, 0));
    let mut body = below(area, 1);
    if find.shown() {
        filter_line(f, row_of(body, 0), find, t);
        body = below(body, 2);
    }
    match loaded {
        Err(e) => {
            failed(f, body, t, &e);
            return sel;
        }
        Ok(None) => {
            sketch(f, body, t, shown, reading, false);
            return sel;
        }
        // Adding one stands over the stations, there being none or not.
        Ok(Some(0)) if view == View::Radio => empty(f, below(body, 2), t, tr("No stations yet")),
        Ok(Some(_)) if lines.is_empty() => {
            empty(f, body, t, if find.shown() || filtered { tr("Nothing matches") } else { tr("Nothing here yet") });
            return sel;
        }
        Ok(Some(_)) => {}
    }
    let albums = lists.albums.ready().map_or(&[][..], Vec::as_slice);
    let row = |i: usize, w: usize| match lines[i] {
        LibLine::Place(p) => Line::from(Span::styled(crate::text::place(p), Style::default().fg(t.ink))),
        LibLine::Gap => Line::from(""),
        LibLine::PlaylistSection(shared) => {
            let title = if shared { crate::text::shared_playlists() } else { crate::text::my_playlists() };
            Line::from(Span::styled(title, bold().fg(t.ink)))
        }
        LibLine::Section(k) => {
            let section = l.all.ready().and_then(|v| v.get(k)).map(|s| s.section);
            // Decades have no section of their own here: their heading names them alone.
            let title = match section {
                Some(nori_core::settings::LibrarySection::Decades) => crate::text::decades(),
                s => s.and_then(crate::app::section_view).map_or("", View::name),
            };
            Line::from(Span::styled(title, bold().fg(t.ink)))
        }
        LibLine::Shelf(start) => {
            let a = &albums[start];
            let n = albums[start..].iter().take_while(|x| x.artist_id == a.artist_id && x.artist == a.artist).count();
            spread(vec![Span::styled(a.artist.clone(), bold().fg(t.ink))], Span::styled(format!("{} ", crate::text::albums(n as u32)), t.dim()), w)
        }
        LibLine::Entry(k) => match view {
            View::All => {
                let Some(item) = l.all.ready().and_then(|v| v.iter().flat_map(|s| &s.items).nth(k)) else { return Line::from("") };
                item_line(item.entry(), w, t, starred(item.entry(), seals, stars), false, tags)
            }
            View::Radio => {
                let Some(s) = l.stations.ready().and_then(|v| v.get(k)) else { return Line::from("") };
                let song = s.song();
                let on = playing.as_ref().is_some_and(|p| nori_core::Keyed::is(&song, p));
                let (lead, style) = if on { ("▶ ", t.current()) } else { ("  ", Style::default().fg(t.ink)) };
                // Beside its name the site it is from, or what is on.
                let line = now.filter(|now| on && now.title != s.name)
                    .map_or(song.artist, |now| format!("{} · {}", now.title, now.artist));
                let name_w = (w * 9 / 20).max(12);
                let name = pad(&fit(&tags.named(&s.name, &s.source), name_w.saturating_sub(4)), name_w.saturating_sub(2));
                Line::from(vec![Span::styled(lead, style), Span::styled(name, style), Span::styled(fit(&line, w.saturating_sub(name_w + 1)).into_owned(), t.dim())])
            }
            View::Songs => {
                let v = lists.songs.ready().map_or(&[][..], Vec::as_slice);
                song_line(&v[k], &marks, k + 1, w, t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(&v[k], p)), true)
            }
            View::Albums if l.album_order.sort == AlbumSort::ArtistRows => {
                // Under its artist: the album and its year.
                let a = &albums[k];
                let seal = if starred(Entry::Album(a), seals, stars) { format!(" {SEAL}") } else { String::new() };
                spread(vec![Span::raw("  "), Span::styled(format!("{}{seal}", a.name), Style::default().fg(t.ink))], Span::styled(if a.year > 0 { format!("{} ", a.year) } else { String::new() }, t.dim()), w)
            }
            _ => {
                let item = match view {
                    View::Albums => Some(Entry::Album(&albums[k])),
                    View::Artists => lists.artists.ready().map(|v| Entry::Artist(&v[k])),
                    View::Genres => l.genres.ready().map(|v| Entry::Genre(&v[k])),
                    View::Folders => l.folders.ready().map(|v| Entry::Folder(&v[k])),
                    _ => l.playlists.ready().map(|v| Entry::Playlist(&v[k])),
                };
                item.map(|item| item_line(item, w, t, starred(item, seals, stars), false, tags)).unwrap_or_default()
            }
        },
    };
    list(f, body, &mut sel, lines.len(), lref, hits, t, focused, &row);
    sel
}

/// What this device played, newest first.
fn history(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, focused: bool) {
    let playing = app.song.as_ref().map(nori_core::Keyed::key);
    let App { library: l, hits, seals, rules, devices, prefs, settings, .. } = app;
    let tags = Tags::of(prefs, &settings.own.kinds);
    let marks = Marks::of(seals, rules, devices, tags);
    let body = heading(f, area, View::History.name(), "", t);
    let words = [(Span::styled(crate::text::listening_stats(), Style::default().fg(t.ink)), Button::Stats), (Span::styled(crate::text::clear_history(), t.dim()), Button::ClearHistory)];
    let w: u16 = words.iter().map(|(s, _)| s.width() as u16 + 3).sum::<u16>() - 3;
    buttons(f, hits, Rect { x: area.x + area.width.saturating_sub(w + 1), width: w, ..row_of(area, 0) }, &words);
    match &l.history {
        Load::Ready(v) if v.is_empty() => empty(f, body, t, tr("Nothing played yet")),
        Load::Ready(v) => {
            l.history_sel.fit(body.height as usize, v.len());
            let first = l.history_sel.top;
            let date = |i: usize| {
                let ms = v[i].started_ms;
                (ms > 0).then(|| ms.saturating_add(nori_core::library::local_offset_s(ms / 1000) * 1000).div_euclid(86_400_000))
            };
            let row = |i: usize, w: usize| {
                let dates = w >= 40;
                let mut line = song_line(&v[i].song, &marks, 0, w.saturating_sub(if dates { 10 } else { 0 }), t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(&v[i].song, p)), true);
                if dates {
                    let label = date(i).filter(|day| i == first || date(i - 1) != Some(*day)).map(|d| {
                        let (year, month, day, _) = nori_core::smart::civil_from_ms(d * 86_400_000);
                        format!("{year:04}-{month:02}-{day:02}")
                    }).unwrap_or_default();
                    line.spans.insert(0, Span::styled(pad(&label, 10), t.dim()));
                }
                line
            };
            list(f, body, &mut l.history_sel, v.len(), ListRef::History, hits, t, focused, &row);
        }
        Load::Failed(e) => failed(f, body, t, e),
        _ => sketch(f, body, t, &mut app.shown, Reading::Songs, false),
    }
}

/// A list's filter: the slash, the words typed, and the cursor while typing.
fn filter_line(f: &mut Frame, r: Rect, filter: &crate::app::Filter, t: &Theme) {
    let mut spans = vec![Span::styled("/ ", t.dim()), Span::styled(filter.text.clone(), Style::default().fg(t.ink))];
    if filter.typing {
        spans.push(Span::styled("▏", Style::default().fg(t.accent)));
    }
    put(f, Paragraph::new(Line::from(spans)), r);
}

/// One ranking at a time. Its rows and the activity chart scroll under the period and source.
fn stats(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    use crate::app::Ranking;
    use nori_core::browse::{StatsPeriod, StatsSource};
    let body = heading(f, area, View::Stats.name(), "", t);
    let App { stats: st, hits, .. } = app;
    // The choices, one line.
    let mut x = body.x;
    let chosen = |on: bool| if on { bold().fg(t.ink).add_modifier(Modifier::UNDERLINED) } else { t.dim() };
    let sources = StatsSource::ALL.iter().enumerate().map(|(i, s)| (crate::text::stats_source(*s), *s == st.source, Button::StatsSource(i as u8)));
    let periods = StatsPeriod::ALL.iter().enumerate().map(|(i, p)| (crate::text::stats_period(*p), *p == st.period, Button::StatsPeriod(i as u8)));
    for (k, (name, on, b)) in sources.chain(periods.filter(|_| st.dated())).enumerate() {
        let w = name.width() as u16;
        if x + w > body.x + body.width {
            break;
        }
        let r = Rect { x, width: w, ..row_of(body, 0) };
        put(f, Paragraph::new(Span::styled(name, chosen(on))), r);
        hits.push((r, Hit::Button(b)));
        x += w + if k == StatsSource::ALL.len() - 1 { 6 } else { 3 };
    }
    let body = below(body, 2);
    let page = match &st.page {
        Load::Ready(p) => p,
        Load::Failed(e) => return failed(f, body, t, e),
        _ => return sketch(f, body, t, &mut app.shown, Reading::Genres, false),
    };
    let w = body.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![Span::styled(page.stats.plays.to_string(), bold().fg(t.ink)), Span::styled(format!(" {}", crate::text::stats_headline(page)), t.dim())]));
    let mut tiles: Vec<Span<'static>> = Vec::new();
    for (i, tile) in page.tiles.iter().enumerate() {
        if i > 0 {
            tiles.push(Span::styled("  ·  ", t.dim()));
        }
        tiles.push(Span::styled(tile.value.to_string(), Style::default().fg(t.ink)));
        tiles.push(Span::styled(format!(" {}", crate::text::stat_kind(tile.kind)), t.dim()));
    }
    lines.push(Line::from(tiles));
    if page.source == StatsSource::ServerAccount {
        lines.extend(wrapped(crate::text::stats_server_note(st.server), w).into_iter().map(|l| Line::from(Span::styled(l, t.dim()))));
    }
    let stats = &page.stats;
    let rank = st.ranking;
    let count = rank.len(stats);
    let shown = st.shown(count);
    let mut actions = Vec::new();
    if count > 0 {
        lines.push(Line::from(""));
        let mut tabs = vec![Span::styled("#  ", t.dim())];
        let mut x = 3;
        for r in Ranking::ALL.into_iter().filter(|r| r.len(stats) > 0) {
            let title = match r {
                Ranking::Songs => crate::text::top_songs(),
                Ranking::Artists => crate::text::top_artists(),
                Ranking::Albums => crate::text::top_albums(),
                Ranking::Genres => crate::text::top_genres(),
            };
            if x + title.width() > w && tabs.len() > 1 {
                lines.push(Line::from(tabs));
                tabs = Vec::new();
                x = 0;
            }
            actions.push((lines.len(), x, title.width(), Button::StatsRanking(r)));
            tabs.push(Span::styled(title, chosen(rank == r)));
            tabs.push(Span::raw("   "));
            x += title.width() + 3;
        }
        lines.push(Line::from(tabs));
    }
    let first = lines.len();
    let server = page.source == StatsSource::ServerAccount;
    let entry = |e: &nori_core::TopEntry| (e.name.clone(), String::new(), e.plays);
    for i in 0..shown {
        let (name, sub, plays) = match rank {
            Ranking::Songs => {
                let s = &stats.top_songs[i];
                (s.song.title.clone(), s.song.artist.clone(), s.plays)
            }
            Ranking::Artists => {
                let e = &stats.top_artists[i];
                (e.name.clone(), crate::text::stats_duration(e.listened_ms, server), e.plays)
            }
            Ranking::Albums => entry(&stats.top_albums[i]),
            Ranking::Genres => entry(&stats.top_genres[i]),
        };
        let left = vec![Span::styled(format!("{:>2}  ", i + 1), t.dim()), Span::styled(name, Style::default().fg(t.ink)), Span::styled(if sub.is_empty() { sub } else { format!("  {sub}") }, t.dim())];
        lines.push(spread(left, Span::styled(plays.to_string(), t.dim()), w));
    }
    if count > 5 {
        let text = if st.expanded { tr("Show less") } else { crate::text::show_all() };
        lines.push(Line::from(Span::styled(format!("    {text}"), bold().fg(t.ink))));
    }
    let selectable = lines.len() - first;
    if let Some(habit) = crate::text::stats_habit(page) {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(crate::text::when_you_listen(), bold().fg(t.ink))));
        lines.extend(hour_bars(&page.hours, w, t));
        lines.push(Line::from(Span::styled(habit, t.dim())));
    }
    let height = body.height as usize;
    // Continue into the chart on terminals too short to show all of it.
    let overflow = lines.len().saturating_sub(height);
    st.room = selectable.max(1) + overflow.min(lines.len() - first - selectable);
    st.sel.at = st.sel.at.min(st.room - 1);
    let top = if st.sel.at >= selectable.max(1) {
        overflow - (st.room - 1 - st.sel.at)
    } else {
        (first + st.sel.at + 1).saturating_sub(height)
    };
    for i in 0..selectable {
        actions.push((first + i, 0, w, Button::StatsRow(i)));
        if st.sel.at == i {
            lines[first + i].style = t.select(app.focus == Focus::Main);
        }
    }
    for (line, x, width, button) in actions {
        if line >= top && line - top < height {
            hits.push((Rect { x: body.x + x as u16, width: width as u16, ..row_of(body, (line - top) as u16) }, Hit::Button(button)));
        }
    }
    put(f, Paragraph::new(lines).scroll((top as u16, 0)), body);
}

/// `words` in lines at most `w` wide, broken between words.
fn wrapped(words: &str, w: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in words.split(' ') {
        match out.last_mut() {
            Some(line) if line.width() + 1 + word.width() <= w => {
                line.push(' ');
                line.push_str(word);
            }
            _ => out.push(word.to_string()),
        }
    }
    out
}

/// The listening day: a bar an hour, four lines tall in eighths, the hours marked under them.
fn hour_bars(hours: &[f32], w: usize, t: &Theme) -> Vec<Line<'static>> {
    const EIGHTHS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    const TALL: usize = 4;
    let step = (w / 24).clamp(2, 4);
    let bar = step - 1;
    let mut out: Vec<Line<'static>> = (0..TALL)
        .map(|row| {
            let from_top = TALL - 1 - row;
            let cells: String = hours
                .iter()
                .map(|share| {
                    let eighths = (share * (TALL * 8) as f32).round() as usize;
                    let here = eighths.saturating_sub(from_top * 8).min(8);
                    // A play at all shows.
                    let here = if row == TALL - 1 && *share > 0.0 { here.max(1) } else { here };
                    format!("{}{}", EIGHTHS[here].to_string().repeat(bar), " ".repeat(step - bar))
                })
                .collect();
            Line::from(Span::styled(cells, Style::default().fg(t.ink)))
        })
        .collect();
    let mut ticks = String::new();
    for h in [0, 6, 12, 18, 23] {
        let at = h * step;
        ticks.push_str(&" ".repeat(at.saturating_sub(ticks.width())));
        ticks.push_str(&format!("{h:02}"));
    }
    out.push(Line::from(Span::styled(ticks, t.dim())));
    out
}

fn favorites(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, focused: bool) {
    let playing = app.song.as_ref().map(nori_core::Keyed::key);
    let App { library: l, hits, seals, rules, devices, prefs, settings, shown, .. } = app;
    let tags = Tags::of(prefs, &settings.own.kinds);
    let marks = Marks::of(seals, rules, devices, tags);
    let caption = l.favorites.ready().map_or(String::new(), |v| crate::text::count(v.len() as u64, "song", "songs"));
    let mut body = heading(f, area, View::Favorites.name(), &caption, t);
    if l.find.shown() {
        filter_line(f, row_of(body, 0), &l.find, t);
        body = below(body, 2);
    }
    match &l.favorites {
        Load::Ready(v) if v.is_empty() => empty(f, body, t, tr("No favorites yet · f marks one")),
        Load::Ready(v) => {
            let kept = l.find.songs(v);
            if kept.is_empty() {
                return empty(f, body, t, tr("Nothing matches"));
            }
            let body = table_head(f, body, t, true);
            let row = |i: usize, w: usize| {
                let s = &v[kept[i]];
                song_line(s, &marks, i + 1, w, t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(s, p)), true)
            };
            list(f, body, &mut l.favorites_sel, kept.len(), ListRef::Favorites, hits, t, focused, &row);
        }
        Load::Failed(e) => failed(f, body, t, e),
        // The terminal lists the favorite songs alone.
        _ => sketch(f, body, t, shown, Reading::Songs, false),
    }
}

/// The search: what is typed after a slash, where it was found, then the results under their kinds.
fn search(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, focused: bool) {
    if area.height < 3 {
        return;
    }
    let s = &app.search;
    let editing = s.editing;
    let cursor = if editing { "▏" } else { "" };
    let room = area.width.saturating_sub(3) as usize;
    // The end of what is typed, where the cursor is.
    let typed = format!("{}{cursor}", s.text);
    let tail: String = typed.chars().rev().take(room).collect::<Vec<_>>().into_iter().rev().collect();
    let prompt = Line::from(vec![Span::styled("/ ", if editing { t.current() } else { t.dim() }), Span::styled(tail, bold().fg(t.ink))]);
    let field = row_of(area, 0);
    put(f, Paragraph::new(prompt), field);
    app.hits.push((field, Hit::SearchField));
    let view = s.view.as_ref();
    // A plugin's group shows while the server is still asked.
    let nothing_yet = view.is_some_and(|v| matches!(v.answer, SearchShown::Asking { index: None }) && v.groups.is_empty());
    let (words, style) = match view.map(|v| &v.answer) {
        Some(SearchShown::Failed { fallback, .. }) => (crate::text::search_fallback(fallback.reason.as_deref()), Style::default().fg(Color::LightRed)),
        Some(SearchShown::Asking { index: None }) if nothing_yet && !app.shown.sketch_due => (String::new(), t.dim()),
        Some(SearchShown::Asking { .. }) => (tr("Asking the server…").to_string(), t.dim()),
        Some(SearchShown::NothingFound) => (tr("Nothing found").to_string(), t.dim()),
        Some(SearchShown::Found { .. }) => (String::new(), t.dim()),
        Some(SearchShown::Blank) | None => (tr("Songs, albums and artists, from the library").to_string(), t.dim()),
    };
    // Keep the search status and the same tabs in reach on a narrow terminal.
    let mut line: Vec<Span> = Vec::new();
    if let Some(v) = view.filter(|v| !v.kinds.is_empty()) {
        let mut tabs = vec![(crate::text::search_all(), None, String::new())];
        for &kind in &v.kinds {
            let name = crate::text::search_title(crate::app::SearchTitle::Kind(kind));
            let count = v.answer.result().map(|r| format!(" {}", nori_core::search::chip_count(r, kind, v.has_more(kind)))).unwrap_or_default();
            tabs.push((name, Some(kind), count));
        }
        let width = tabs.iter().map(|(name, _, count)| name.width() + count.len() + 3).sum::<usize>();
        let show_counts = width + words.width() <= area.width as usize;
        let mut x = area.x;
        for (name, kind, count) in tabs {
            let width = (name.width() + if show_counts { count.len() } else { 0 }) as u16 + 2;
            let rect = Rect { x, width, ..row_of(area, 1) }.intersection(area);
            app.hits.push((rect, Hit::SearchKind(kind)));
            let selected = v.kind == kind;
            line.push(Span::raw(" "));
            line.push(Span::styled(name, section_style(t, selected)));
            if show_counts && !count.is_empty() {
                line.push(Span::styled(count, if selected { t.current().add_modifier(Modifier::UNDERLINED) } else { t.dim() }));
            }
            line.push(Span::raw("  "));
            x += width + 1;
        }
    }
    if !words.is_empty() {
        line.push(Span::styled(words, style));
    }
    put(f, Paragraph::new(Line::from(line)), row_of(area, 1));
    let body = below(area, 3);
    if (s.text.trim().is_empty() && s.browse.is_none()) || nothing_yet {
        return sketch(f, body, t, &mut app.shown, Reading::Search, false);
    }
    let playing = app.song.as_ref().map(nori_core::Keyed::key);
    let App { search: s, hits, seals, rules, devices, prefs, settings, .. } = app;
    let tags = Tags::of(prefs, &settings.own.kinds);
    let stars = rules.stars;
    let marks = Marks::of(seals, rules, devices, tags);
    let lit = focused && !s.editing;
    let mut sel = s.sel;
    let rows = s.rows();
    if rows.is_empty() {
        return;
    }
    let len = rows.len();
    let row = |i: usize, w: usize| {
        let entry = |item: Entry| {
            let mut line = item_line(item, w.saturating_sub(2), t, starred(item, seals, stars), false, tags);
            line.spans.insert(0, Span::raw("  "));
            line
        };
        let mut line = match &rows[i] {
            SearchRow::Title(title, n) => {
                let more = matches!(title, crate::app::SearchTitle::Kind(k) if s.view.as_ref().is_some_and(|v| v.layout.sections.iter().any(|section| section.kind == *k && section.more)));
                let count = if more { format!("{n}+ ") } else { format!("{n} ") };
                spread(vec![Span::styled(crate::text::search_title(*title).to_string(), bold().fg(t.ink))], Span::styled(count, t.dim()), w)
            }
            SearchRow::Group(g, n) => spread(vec![Span::styled(g.title.as_str(), bold().fg(t.ink))], Span::styled(format!("{n} "), t.dim()), w),
            SearchRow::Song(song) => song_line(song, &marks, 0, w, t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(*song, p)), true),
            SearchRow::Album(a) => entry(Entry::Album(a)),
            SearchRow::Artist(a) => entry(Entry::Artist(a)),
            SearchRow::Playlist(p) => entry(Entry::Playlist(p)),
            SearchRow::Genre(g) => entry(Entry::Genre(g)),
            SearchRow::Recent(q) => Line::from(vec![Span::styled("  ↺ ", t.dim()), Span::styled(q.to_string(), Style::default().fg(t.ink))]),
            SearchRow::AllGenres => Line::from(vec![Span::raw("  "), Span::styled(format!("{} →", crate::text::all_genres()), t.dim())]),
            SearchRow::LoadingMore => Line::from(vec![Span::raw("  "), Span::styled(crate::text::loading().to_string(), t.dim())]),
            SearchRow::Decade(d) => spread(vec![Span::raw("  "), Span::styled(crate::text::decade(d.start), Style::default().fg(t.ink))], Span::styled(format!("{} ", crate::text::count(d.song_count as u64, "song", "songs")), t.dim()), w),
        };
        if s.dimmed(&rows[i]) {
            for span in &mut line.spans {
                span.style = t.dim().add_modifier(Modifier::DIM);
            }
        }
        line
    };
    list(f, body, &mut sel, len, ListRef::Search, hits, t, lit, &row);
    drop(rows);
    s.sel = sel;
}

/// A cover in `area`, or nothing while it is not loaded.
fn cover(f: &mut Frame, area: Rect, art: Option<&mut Art>, key: Option<&str>) {
    let area = area.intersection(f.area());
    if area.width < 2 || area.height < 1 {
        return;
    }
    let Some(p) = art.zip(key).and_then(|(a, k)| a.get(k)) else { return };
    let resize = Resize::Scale(Some(image::imageops::FilterType::Triangle));
    let encode = ratatui_image::ResizeEncodeRender::needs_resize(p, &resize, area.as_size());
    f.render_stateful_widget(StatefulImage::<StatefulProtocol>::default().resize(resize), area, p);
    // Encoded for this area now: this frame transmits it.
    if let Some(rect) = encode {
        match p.last_encoding_result() {
            Some(Err(e)) => crate::term::debug!("cover {} would not encode for {}x{} cells: {e}", key.unwrap_or_default(), rect.width, rect.height),
            _ => crate::term::debug!("cover {} encoded for {}x{} cells at {},{}: sent with this frame", key.unwrap_or_default(), rect.width, rect.height, area.x, area.y),
        }
    }
}

/// Words that act, from `x` on row `r`, two columns apart; each one clicked is its button.
/// The part of `r` at its right, where the rows end, that `words` take as [buttons] lays them out.
fn right_of(r: Rect, words: &[(Span<'static>, Button)]) -> Rect {
    let w = words.iter().map(|(s, _)| s.width() as u16 + 3).sum::<u16>().saturating_sub(3);
    Rect { x: r.x + r.width.saturating_sub(w), width: w, ..r }
}

fn buttons(f: &mut Frame, hits: &mut Vec<(Rect, Hit)>, r: Rect, words: &[(Span<'static>, Button)]) {
    let mut x = r.x;
    for (word, b) in words {
        let w = word.width() as u16;
        if x + w > r.x + r.width {
            return;
        }
        let at = Rect { x, width: w, ..r };
        put(f, Paragraph::new(word.clone()), at);
        hits.push((at, Hit::Button(*b)));
        x += w + 3;
    }
}

/// An album's, artist's, playlist's or mix's page: its name with the seal; who made it, with Play and
/// Shuffle (and a mix's Save as playlist); the list's head, what it holds and what the core offers to do with
/// it (`menus::page_actions`); then its songs, or an artist's albums under their shelves.
fn page(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, focused: bool) {
    let playing = app.song.as_ref().map(nori_core::Keyed::key);
    let stars = app.rules.stars;
    let actions = app.page_actions();
    let missing = app.page_missing();
    let App { pages, library, hits, seals, rules, devices, prefs, settings, shown, .. } = app;
    let tags = Tags::of(prefs, &settings.own.kinds);
    let marks = Marks::of(seals, rules, devices, tags);
    let Some(p) = pages.last_mut() else { return };
    let reading = match p {
        Page::Album { .. } | Page::DownloadedAlbum { .. } => Reading::Album,
        Page::Artist { .. } | Page::DownloadedArtist { .. } => Reading::Artist,
        Page::Playlist { .. } | Page::DownloadedPlaylist { .. } | Page::Import { .. } => Reading::Playlist,
        Page::Genre { .. } | Page::Decade { .. } => Reading::Grouped,
        Page::Folder { .. } => Reading::Songs,
        _ => Reading::Mix,
    };
    // star: None when the page has no seal (where the profile keeps none, or a playlist that shows none).
    let (title, by, caption, star): (String, String, String, Option<bool>) = match p {
        Page::Album { detail: Load::Ready(d), .. } | Page::DownloadedAlbum { detail: Load::Ready(d), .. } => (d.album.name.clone(), d.album.artist.clone(), crate::text::album_caption(d), stars.then(|| marks.stars.starred(Starrable::Album, &d.album.key(), d.album.starred))),
        Page::Artist { detail: Load::Ready(d), .. } | Page::DownloadedArtist { detail: Load::Ready(d), .. } => (d.artist.name.clone(), String::new(), crate::text::artist_caption(d), stars.then(|| marks.stars.starred(Starrable::Artist, &d.artist.key(), d.artist.starred))),
        Page::Playlist { detail: Load::Ready(d), .. } | Page::DownloadedPlaylist { detail: Load::Ready(d), .. } => {
            // Saved to the account's library, or sealed on this device where the account can't keep it.
            let star = d.playlist.starred.map(|listed| marks.stars.starred(Starrable::Playlist, &d.playlist.key(), listed));
            (d.playlist.name.clone(), d.playlist.owner.clone().unwrap_or_default(), crate::text::playlist_caption(d), star)
        }
        Page::Row { title, items, .. } => (title.clone(), String::new(), crate::text::count(items.len() as u64, "entry", "entries"), None),
        Page::Mix { detail: Load::Ready(m), .. } => (crate::text::mix_name(m.name).to_string(), String::new(), crate::text::songs_caption(m.songs.len() as u32, m.seconds), None),
        Page::Mix { detail: Load::Failed(e), .. } => return failed(f, area, t, e),
        Page::Import { review: Load::Ready(r), left, .. } => (crate::text::import_name(&r.list), String::new(), crate::text::import_caption(r, *left), None),
        Page::Import { review: Load::Failed(e), .. } => return failed(f, area, t, e),
        Page::Genre { name, songs: Load::Ready(g), .. } => (name.clone(), String::new(), crate::text::songs_caption(g.songs.len() as u32, g.songs.iter().map(|s| s.duration as u64).sum()), None),
        Page::Decade { start, songs: Load::Ready(g), .. } => (crate::text::decade(*start), String::new(), crate::text::songs_caption(g.songs.len() as u32, g.songs.iter().map(|s| s.duration as u64).sum()), None),
        Page::Folder { detail: Load::Ready(d), .. } => (crate::text::folder_title(&d.name), String::new(), crate::text::folder_caption(d.folders.len(), d.songs.len(), d.songs.iter().map(|s| s.duration as u64).sum()), None),
        Page::Genre { songs: Load::Failed(e), .. } | Page::Decade { songs: Load::Failed(e), .. } | Page::Folder { detail: Load::Failed(e), .. } => return failed(f, area, t, e),
        Page::Album { detail: Load::Failed(e), .. } | Page::DownloadedAlbum { detail: Load::Failed(e), .. } | Page::Artist { detail: Load::Failed(e), .. } | Page::DownloadedArtist { detail: Load::Failed(e), .. } | Page::Playlist { detail: Load::Failed(e), .. } | Page::DownloadedPlaylist { detail: Load::Failed(e), .. } => {
            return failed(f, area, t, e);
        }
        // Until it is read, what the entry that opened it knew.
        Page::Album { known: Some(a), .. } => (a.name.clone(), a.artist.clone(), crate::text::known_caption(a.year, a.song_count, a.duration), stars.then(|| marks.stars.starred(Starrable::Album, &a.key(), a.starred))),
        Page::Artist { known: Some(a), .. } => (a.name.clone(), String::new(), a.album_count.filter(|&n| n > 0).map(|n| crate::text::count(n as u64, "release", "releases")).unwrap_or_default(), stars.then(|| marks.stars.starred(Starrable::Artist, &a.key(), a.starred))),
        Page::Playlist { known: Some(p), .. } => (p.name.clone(), p.owner.clone().unwrap_or_default(), crate::text::known_caption(0, p.song_count.unwrap_or(0), p.duration), p.starred.map(|listed| marks.stars.starred(Starrable::Playlist, &p.key(), listed))),
        _ => return sketch(f, area, t, shown, reading, false),
    };
    if area.height < 5 {
        return;
    }
    if matches!(p, Page::Playlist { detail: Load::Ready(_), .. }) {
        hits.push((row_of(area, 0), Hit::PlaylistTitle));
    }
    // The title, and the seal at its end.
    let sealed = star;
    let seal_w = if sealed.is_some() { 3 } else { 0 };
    text(f, Rect { width: area.width.saturating_sub(seal_w), ..row_of(area, 0) }, &title, bold().fg(t.ink));
    if let Some(on) = sealed {
        let r = Rect { x: area.x + (title.width() as u16 + 1).min(area.width.saturating_sub(2)), width: 2, ..row_of(area, 0) };
        put(f, Paragraph::new(seal(on, false, t.dim(), t)), r);
        hits.push((r, Hit::Button(Button::Star)));
    }
    // Words that act, right-aligned on `r` beside `left`.
    let mut line = |r: Rect, left: &str, words: Vec<(Span<'static>, Button)>| {
        let w: u16 = words.iter().map(|(w, _)| w.width() as u16 + 3).sum::<u16>().saturating_sub(3);
        text(f, Rect { width: r.width.saturating_sub(w + 2), ..r }, left, t.dim());
        buttons(f, hits, Rect { x: r.x + r.width.saturating_sub(w + 1), width: w, ..r }, &words);
    };
    let mut plays: Vec<(Span<'static>, Button)> = Vec::new();
    if let Page::Import { review: Load::Ready(r), to, .. } = p {
        if matches!(to, crate::app::ImportTo::Missed { .. }) {
            plays.push((Span::styled(crate::text::done(), bold().fg(t.ink)), Button::CreateImport));
        } else if r.ready() {
            plays.push((Span::styled(crate::text::create_playlist(), bold().fg(t.ink)), Button::CreateImport));
        }
    } else if !matches!(p, Page::Row { .. }) {
        plays.push((Span::styled(crate::text::play(), bold().fg(t.ink)), Button::PlayAll));
        plays.push((Span::styled(crate::text::shuffle(), Style::default().fg(t.ink)), Button::ShuffleAll));
    }
    if matches!(p, Page::Mix { detail: Load::Ready(m), .. } if rules.playlists && !m.songs.is_empty()) {
        plays.push((Span::styled(crate::text::save_as_playlist(), Style::default().fg(t.ink)), Button::SaveMix));
    }
    line(row_of(area, 1), &by, plays);
    let head: Vec<(Span<'static>, Button)> = actions.iter().map(|a| (Span::styled(crate::text::page_action(*a, missing), t.dim()), Button::Page(*a))).collect();
    // A genre's or a decade's views stand where its caption would, each saying what it holds ("48 albums",
    // "8 artists", "312 songs"), the one shown bold and underlined as the library's sections are; [ and ]
    // step through them.
    let views = p.songs_views();
    line(row_of(area, 2), if views.is_empty() { &caption } else { "" }, head);
    let summary = match &*p {
        Page::Genre { songs: Load::Ready(g), .. } | Page::Decade { songs: Load::Ready(g), .. } => g.summary.as_ref(),
        _ => None,
    };
    if let (Some(summary), Some(shown)) = (summary.filter(|_| !views.is_empty()), p.songs_view()) {
        let r = row_of(area, 2);
        let words: Vec<(Span<'static>, Button)> = views
            .iter()
            .map(|&v| {
                let name = match v {
                    SongsView::Albums => crate::text::albums(summary.albums),
                    SongsView::Artists => crate::text::artists(summary.artists),
                    SongsView::Songs => crate::text::count(summary.songs as u64, "song", "songs"),
                };
                (Span::styled(name, if v == shown { bold().fg(t.ink).add_modifier(Modifier::UNDERLINED) } else { t.dim() }), Button::SongsView(v))
            })
            .collect();
        let w = words.iter().map(|(s, _)| s.width() as u16 + 3).sum::<u16>();
        buttons(f, hits, Rect { width: w.min(r.width), ..r }, &words);
    }
    // How many of an import's songs were looked for, while they are: a bar along the row under the caption.
    if let Page::Import { review: Load::Ready(r), .. } = p {
        if r.looked() < r.picks.len() {
            let bar = row_of(area, 3);
            let filled = (bar.width as usize * r.looked() / r.picks.len().max(1)) as u16;
            let line = Line::from(vec![Span::styled("━".repeat(filled as usize), Style::default().fg(t.ink)), Span::styled("─".repeat(bar.width.saturating_sub(filled) as usize), t.dim())]);
            f.render_widget(Paragraph::new(line), bar);
        }
    }
    // A playlist's order, under its actions as the Library's lists show theirs: S and V change it.
    if let Page::Playlist { detail: Load::Ready(_), order, .. } = p {
        use nori_core::browse::{playlist_song_sort_direction, sort_way, SortDirection};
        let arrow = match sort_way(playlist_song_sort_direction(order.sort), order.reversed) {
            SortDirection::Ascending => " ↑",
            SortDirection::Descending => " ↓",
            SortDirection::Shuffled => "",
        };
        let sort = format!("{}  {}{arrow} ", crate::text::sort_by(), crate::text::playlist_song_sort(order.sort));
        put(f, Paragraph::new(spread(Vec::new(), Span::styled(sort, t.dim()), area.width as usize)), row_of(area, 3));
    }
    let mut body = below(area, 4);
    if let Page::Artist { about: Some(a), whole, detail: Load::Ready(_), .. } = p {
        body = about(f, body, a, *whole, hits, t);
    }
    match p {
        Page::Album { detail: Load::Ready(d), sel, .. } | Page::DownloadedAlbum { detail: Load::Ready(d), sel, .. } => {
            let multi = d.discs.len() > 1;
            let songs = &d.songs;
            list(f, body, sel, songs.len(), ListRef::Page, hits, t, focused, &|i, w| {
                let n = if multi { songs[i].disc_number as usize * 100 + songs[i].track as usize } else { songs[i].track as usize };
                song_line(&songs[i], &marks, if n > 0 { n } else { i + 1 }, w, t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(&songs[i], p)), false)
            });
        }
        Page::Playlist { detail: Load::Ready(d), sel, filter, places, .. } => {
            let songs = &d.songs;
            let mut body = body;
            if filter.shown() {
                filter_line(f, row_of(body, 0), filter, t);
                body = below(body, 2);
            }
            // Each row keeps its number in the playlist's own order, whichever order shows it.
            let kept = filter.songs_in(songs, places);
            if kept.is_empty() && !songs.is_empty() {
                return empty(f, body, t, tr("Nothing matches"));
            }
            list(f, body, sel, kept.len(), ListRef::Page, hits, t, focused, &|i, w| {
                let s = &songs[kept[i]];
                song_line(s, &marks, kept[i] + 1, w, t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(s, p)), true)
            });
        }
        Page::DownloadedPlaylist { detail: Load::Ready(d), sel, .. } => {
            let songs = &d.songs;
            list(f, body, sel, songs.len(), ListRef::Page, hits, t, focused, &|i, w| {
                song_line(&songs[i], &marks, i + 1, w, t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(&songs[i], p)), true)
            });
        }
        Page::Artist { detail: Load::Ready(d), sel, .. } | Page::DownloadedArtist { detail: Load::Ready(d), sel, .. } if d.albums.is_empty() && !d.songs.is_empty() => {
            let songs = &d.songs;
            list(f, body, sel, songs.len(), ListRef::Page, hits, t, focused, &|i, w| song_line(&songs[i], &marks, i + 1, w, t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(&songs[i], p)), true));
        }
        Page::DownloadedArtist { detail: Load::Ready(d), sel, .. } => {
            let lines = crate::app::artist_lines(d, None);
            list(f, body, sel, lines.len(), ListRef::Page, hits, t, focused, &|i, w| match lines[i] {
                crate::app::ArtistLine::Shelf(k) => spread(vec![Span::styled(crate::text::release_shelf(&d.groups[k]), bold().fg(t.ink))], Span::styled(format!("{} ", d.groups[k].albums.len()), t.dim()), w),
                crate::app::ArtistLine::Album(k) => {
                    let a = &d.albums[k];
                    let seal = if starred(Entry::Album(a), seals, stars) { format!(" {SEAL}") } else { String::new() };
                    spread(vec![Span::raw("  "), Span::styled(format!("{}{seal}", a.name), Style::default().fg(t.ink))], Span::styled(if a.year > 0 { format!("{} ", a.year) } else { String::new() }, t.dim()), w)
                }
                _ => Line::default(),
            });
        }
        Page::Artist { detail: Load::Ready(d), about, sel, .. } => {
            let lines = crate::app::artist_lines(d, about.as_deref());
            let similar = about.as_ref().map(|a| a.similar.as_slice()).unwrap_or_default();
            list(f, body, sel, lines.len(), ListRef::Page, hits, t, focused, &|i, w| match lines[i] {
                crate::app::ArtistLine::Similar => Line::from(Span::styled(crate::text::similar_artists(), bold().fg(t.ink))),
                crate::app::ArtistLine::SimilarArtist(k) => Line::from(vec![Span::raw("  "), Span::styled(similar[k].name.clone(), Style::default().fg(t.ink))]),
                crate::app::ArtistLine::Shelf(k) => spread(vec![Span::styled(crate::text::release_shelf(&d.groups[k]), bold().fg(t.ink))], Span::styled(format!("{} ", d.groups[k].albums.len()), t.dim()), w),
                crate::app::ArtistLine::Album(k) => {
                    let a = &d.albums[k];
                    let seal = if starred(Entry::Album(a), seals, stars) { format!(" {SEAL}") } else { String::new() };
                    spread(vec![Span::raw("  "), Span::styled(format!("{}{seal}", a.name), Style::default().fg(t.ink))], Span::styled(if a.year > 0 { format!("{} ", a.year) } else { String::new() }, t.dim()), w)
                }
            });
        }
        // The Library's list it shows, locked to it, drawn as the Library's.
        Page::Genre { .. } | Page::Decade { .. } if p.songs_view().is_some() => {
            let Some((scoped, view)) = p.scoped() else { return };
            let lines = scoped.lists.lines(view, &scoped.find);
            let d = Drawn { t, focused, hits, seals, stars, tags, marks, playing, song: None, shown };
            let sel = section_list(f, body, d, library, Listed { view, lines: &lines, lists: &scoped.lists, find: &scoped.find, sel: scoped.lists.sel(view), lref: ListRef::Page });
            *p.sel() = sel;
        }
        // Without an index, its songs alone.
        Page::Genre { songs: Load::Ready(g), sel, .. } | Page::Decade { songs: Load::Ready(g), sel, .. } => {
            let songs = &g.songs;
            list(f, body, sel, songs.len(), ListRef::Page, hits, t, focused, &|i, w| song_line(&songs[i], &marks, i + 1, w, t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(&songs[i], p)), true));
        }
        Page::Folder { detail: Load::Ready(d), sel, .. } => {
            let n = d.folders.len() + d.songs.len();
            list(f, body, sel, n, ListRef::Page, hits, t, focused, &|i, w| {
                if i < d.folders.len() {
                    item_line(Entry::Folder(&d.folders[i]), w, t, false, false, tags)
                } else {
                    let s = &d.songs[i - d.folders.len()];
                    song_line(s, &marks, i - d.folders.len() + 1, w, t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(s, p)), true)
                }
            });
        }
        Page::Mix { detail: Load::Ready(m), sel, .. } => {
            let songs = &m.songs;
            list(f, body, sel, songs.len(), ListRef::Page, hits, t, focused, &|i, w| song_line(&songs[i], &marks, i + 1, w, t, playing.as_ref().is_some_and(|p| nori_core::Keyed::is(&songs[i], p)), true));
        }
        Page::Row { items, sel, .. } => {
            list(f, body, sel, items.len(), ListRef::Page, hits, t, focused, &|i, w| item_line(items[i].entry(), w, t, starred(items[i].entry(), seals, stars), is_playing(items[i].entry(), playing.as_ref()), tags));
        }
        Page::Import { review: Load::Ready(r), sel, .. } => {
            list(f, body, sel, r.picks.len(), ListRef::Page, hits, t, focused, &|i, w| {
                use nori_core::m3u::ImportPick;
                let e = &r.list.songs[i];
                let why = match &r.picks[i] {
                    ImportPick::Found { song } => return song_line(song, &marks, i + 1, w, t, false, true),
                    ImportPick::Looking => "…",
                    ImportPick::Missing => crate::text::not_found(),
                    ImportPick::LeftOut => crate::text::left_out(),
                };
                let by = if e.artist.is_empty() { e.title.clone() } else { format!("{} · {}", e.title, e.artist) };
                spread(vec![Span::styled(format!("{:>3}  ", i + 1), t.dim()), Span::styled(by, t.dim())], Span::styled(format!("{why} "), t.dim()), w)
            });
        }
        _ => sketch(f, body, t, shown, reading, true),
    }
}

/// Lines of an artist's biography shown until More.
const BIOGRAPHY_LINES: usize = 4;

/// An artist's about part over its list, in `area`: the biography at a reading width, four lines until
/// More (`whole`: all of it, up to half the area), then More or Less and the pages to read on. The area
/// left under it.
fn about(f: &mut Frame, area: Rect, a: &nori_core::pages::ArtistAbout, whole: bool, hits: &mut Vec<(Rect, Hit)>, t: &Theme) -> Rect {
    let width = area.width.min(100) as usize;
    let lines = a.biography.as_deref().map(|b| wrap(&b.replace('\n', " "), width)).unwrap_or_default();
    let cap = if whole { (area.height as usize / 2).max(BIOGRAPHY_LINES) } else { BIOGRAPHY_LINES };
    let shown = lines.len().min(cap);
    for (i, l) in lines.iter().take(shown).enumerate() {
        let cut = i + 1 == shown && shown < lines.len();
        let words = if cut { format!("{}…", fit(l, width.saturating_sub(1)).trim_end_matches('…')) } else { l.clone() };
        text(f, Rect { y: area.y + i as u16, height: 1, ..area }, &words, Style::default().fg(t.ink));
    }
    let mut words: Vec<(Span<'static>, Button)> = Vec::new();
    if lines.len() > BIOGRAPHY_LINES {
        words.push((Span::styled(if whole { crate::text::less() } else { crate::text::more() }, bold().fg(t.ink)), Button::Biography));
    }
    for (i, (name, _)) in crate::app::about_links(a).into_iter().enumerate() {
        words.push((Span::styled(name, Style::default().fg(t.ink)), Button::AboutLink(i)));
    }
    let mut used = shown as u16;
    if !words.is_empty() {
        buttons(f, hits, Rect { y: area.y + used + u16::from(shown > 0), height: 1, ..area }, &words);
        used += 1 + u16::from(shown > 0);
    }
    if used == 0 {
        return area;
    }
    below(area, used + 1)
}

fn downloads(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, focused: bool) {
    // While songs arrive, how far they are; while saved ones are worked on, on what; otherwise how to download.
    let head = match app.work.as_deref() {
        Some(nori_core::transfers::Progress::Fetching(n)) => crate::text::downloads_head(n),
        Some(p) => {
            let (what, left) = crate::text::progress(p);
            [what, left].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
        }
        None => tr("D on a song, an album or a playlist downloads it").into(),
    };
    let mut body = heading(f, area, View::Downloads.name(), &head, t);
    match &app.downloads {
        Load::Failed(e) => return failed(f, body, t, &e.clone()),
        Load::Ready(_) => {}
        _ => return sketch(f, body, t, &mut app.shown, Reading::Songs, false),
    }
    let more = [(Span::styled(format!("⋯ {}  F2", crate::text::more()), t.dim()), Button::DownloadsMenu)];
    let menu = right_of(row_of(area, 0), &more);
    if area.height >= 3 && menu.x > area.x + View::Downloads.name().width() as u16 {
        buttons(f, &mut app.hits, menu, &more);
    }
    let App { downloads, downloads_sel, hits, prefs, settings, .. } = app;
    let tags = Tags::of(prefs, &settings.own.kinds);
    let kinds = downloads.ready().map(|d| nori_core::library::download_kinds(&d.stored)).unwrap_or_default();
    if !kinds.is_empty() && body.height >= 2 {
        let active = downloads.ready().and_then(|d| d.kind);
        let mut line: Vec<Span> = Vec::new();
        let chips = std::iter::once((crate::text::search_all(), active.is_none())).chain(kinds.iter().map(|&k| (crate::text::download_kind(k), active == Some(k))));
        for (name, lit) in chips {
            line.push(Span::raw(" "));
            line.push(Span::styled(name, section_style(t, lit)));
            line.push(Span::raw("  "));
        }
        put(f, Paragraph::new(Line::from(line)), row_of(body, 0));
        body = below(body, 2);
    }
    let Some(downloads) = downloads.ready() else { return };
    let rows = downloads.rows();
    if rows.is_empty() {
        return empty(f, body, t, tr("Nothing downloaded yet"));
    }
    list(f, body, downloads_sel, rows.len(), ListRef::Downloads, hits, t, focused, &|i, w| match &rows[i] {
        crate::app::DownloadRow::Header(title) => Line::from(Span::styled(title.clone(), bold().fg(t.ink))),
        crate::app::DownloadRow::Album(a) => {
            let mut line = item_line(Entry::Album(a), w.saturating_sub(2), t, false, false, tags);
            line.spans.insert(0, Span::raw("  "));
            line
        }
        crate::app::DownloadRow::Artist(a) => {
            let mut line = item_line(Entry::Artist(a), w.saturating_sub(2), t, false, false, tags);
            line.spans.insert(0, Span::raw("  "));
            line
        }
        crate::app::DownloadRow::Playlist(p) => {
            let mut line = item_line(Entry::DownloadedPlaylist(p), w.saturating_sub(2), t, false, false, tags);
            line.spans.insert(0, Span::raw("  "));
            line
        }
        crate::app::DownloadRow::Song(list, i, Some(why)) => {
            let failure = crate::text::download_failure(*why);
            let song = &list[*i];
            let title = tags.named(&song.title, &song.source);
            let title = fit(&title, w.saturating_sub(failure.width() + 5).max(8));
            Line::from(vec![Span::styled(format!("  {title}"), Style::default().fg(t.ink)), Span::styled(format!(" · {failure}"), t.dim())])
        }
        crate::app::DownloadRow::Song(list, i, None) | crate::app::DownloadRow::Queued(list, i) => {
            let mut line = item_line(Entry::Song(&list[*i]), w.saturating_sub(2), t, false, false, tags);
            line.spans.insert(0, Span::raw("  "));
            line
        }
        crate::app::DownloadRow::More(n) => Line::from(Span::styled(format!("  {}", crate::text::downloads_more(*n)), t.dim())),
        crate::app::DownloadRow::RetryAll => Line::from(Span::styled(format!("  ↻ {}", crate::text::retry_all()), Style::default().fg(t.ink))),
    });
}

/// The equalizer, an editor first, as Android's: the master switch on the title line and the notice that
/// applies under it, then the editor (the two equalizers and Reset over the curve, the chosen band in words
/// under it, then the pre-amp), the sound actions, and Output. ← → walk the controls in that order; ↑ ↓
/// change the selected one. The curve takes the room left over; on a terminal too short for the lot the
/// page scrolls, so the selected control stays in sight.
fn equalizer(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, focused: bool) {
    use settings_view::EqGroup;
    let p = app.prefs.clone();
    let bypass = nori_core::settings::eq_bypass(p.bit_perfect, p.sound_bypass);
    let head: &str = match bypass {
        Some(why) => crate::text::eq_bypass(why),
        None if p.eq_enabled => tr("On · heard at once while this is open"),
        None => tr("Off · switch it on to hear the bands"),
    };
    let body = heading(f, area, View::Equalizer.name(), head, t);
    let body = onboard(f, body, app, t);
    let rows = crate::settings_view::eq_rows(&p);
    app.eq_sel.at = app.eq_sel.at.min(rows.len().saturating_sub(1));
    let chosen = app.eq_sel.at;
    app.eq_plot = Rect::default();
    // One column, its trailing edge where Settings has its own.
    let body = Rect { width: body.width.min(110), ..body };
    if area.height < 3 || body.width < 30 {
        return;
    }
    let on_ = p.eq_enabled && bypass.is_none();
    let App { hits, .. } = app;
    let control = |i: usize| (i == chosen).then(|| t.select(focused));
    // The master switch, at the end of the title line.
    if let Some(i) = rows.iter().position(|r| *r == EqRow::Enabled) {
        let word = format!(" {} ", crate::text::on_off(p.eq_enabled));
        let w = word.width() as u16;
        let r = Rect { x: body.x + body.width.saturating_sub(w), y: area.y, width: w.min(body.width), height: 1 };
        let style = Style::default().fg(if p.eq_enabled { t.on } else { t.ink }).patch(control(i).unwrap_or_default());
        put(f, Paragraph::new(Span::styled(word, style)), r);
        hits.push((r, Hit::Row(ListRef::Eq, i)));
    }

    // The page from the editor down, each part with its height. A USB DAC's region (where equalization runs
    // and what the DAC has saved) would be a part of its own before the bar, under the notice.
    #[derive(Clone, Copy, PartialEq)]
    enum Part {
        Bar,
        Curve,
        /// The chosen band in words and its keys, or the curve's keys: two lines that stay put whatever is
        /// chosen, so the curve never moves.
        Band,
        /// A control on a line of its own: the pre-amp's and Output's.
        Row(usize),
        Actions,
        OutputTitle,
        Gap,
    }
    const CURVE_MIN: u16 = 5;
    const CURVE_MAX: u16 = 22;
    let listed = &rows;
    let in_group = move |g: EqGroup| (0..listed.len()).filter(move |&i| listed[i].group() == g);
    let mut parts: Vec<(Part, u16)> = vec![(Part::Bar, 1), (Part::Curve, 0), (Part::Band, 2)];
    parts.extend(in_group(EqGroup::Preamp).map(|i| (Part::Row(i), 1)));
    parts.extend([(Part::Gap, 1), (Part::Actions, 1), (Part::Gap, 1), (Part::OutputTitle, 1)]);
    parts.extend(in_group(EqGroup::Output).map(|i| (Part::Row(i), 1)));
    let fixed: u16 = parts.iter().map(|(_, h)| h).sum();
    parts[1].1 = body.height.saturating_sub(fixed).clamp(CURVE_MIN, CURVE_MAX);
    let total: u16 = parts.iter().map(|(_, h)| h).sum();
    let tops: Vec<u16> = parts.iter().scan(0u16, |y, (_, h)| {
        let top = *y;
        *y += h;
        Some(top)
    }).collect();
    let span_of = |part: Part| parts.iter().position(|(q, _)| *q == part).map(|k| (tops[k], tops[k] + parts[k].1));
    // The lines the selected control needs in sight: a band's point on the curve and its words under it
    // (the words alone where both don't fit).
    let view = body.height;
    let need = match rows.get(chosen).map(|r| r.group()) {
        // The switch is on the title line, always in sight; with it chosen the page goes back to its top.
        Some(EqGroup::Title | EqGroup::Bar) => span_of(Part::Bar),
        Some(EqGroup::Bands) => span_of(Part::Curve).zip(span_of(Part::Band)).map(|((a, _), (_, b))| (a.max(b.saturating_sub(view)), b)),
        Some(EqGroup::Actions) => span_of(Part::Actions),
        Some(EqGroup::Preamp | EqGroup::Output) => span_of(Part::Row(chosen)),
        None => None,
    };
    let sel = &mut app.eq_sel;
    let mut top = sel.top as u16;
    if let Some((a, b)) = need {
        if a < top {
            top = a;
        } else if b > top + view {
            top = b - view;
        }
    }
    top = top.min(total.saturating_sub(view));
    sel.top = top as usize;
    let scrolls = total > view;
    let w = if scrolls { body.width - 1 } else { body.width };
    let graphic = p.eq_mode == nori_core::settings::EqMode::Graphic;
    let mut curve_at = None;
    for (k, &(part, h)) in parts.iter().enumerate() {
        // Only what fits whole: half a curve or a cut-off row says nothing.
        if tops[k] < top || tops[k] + h > top + view {
            continue;
        }
        let y = body.y + tops[k] - top;
        let r = Rect { x: body.x, y, width: w, height: h };
        match part {
            Part::Bar => {
                let mut x = body.x + 1;
                for i in in_group(EqGroup::Bar) {
                    let spans = match rows[i] {
                        // Both equalizers on view, the one playing underlined, as Settings draws a few choices.
                        EqRow::Mode => vec![
                            Span::raw(" "),
                            Span::styled(tr("Graphic"), section_style(t, graphic)),
                            Span::raw("  "),
                            Span::styled(tr("Parametric"), section_style(t, !graphic)),
                            Span::raw(" "),
                        ],
                        EqRow::Layout => vec![Span::styled(format!(" ‹ {} › ", rows[i].words(&p).1), Style::default().fg(t.ink))],
                        EqRow::AddBand => vec![Span::styled(format!(" + {} ", tr("Add band")), Style::default().fg(t.ink))],
                        EqRow::Reset => {
                            let style = if EqRow::resets(&p) { Style::default().fg(t.ink) } else { t.dim() };
                            let word = format!(" {} ", tr("Reset"));
                            // At the trailing edge, apart from the choices.
                            x = x.max((body.x + w).saturating_sub(word.width() as u16));
                            vec![Span::styled(word, style)]
                        }
                        _ => continue,
                    };
                    x += eq_control(f, x, y, spans, control(i), Hit::Row(ListRef::Eq, i), hits) + 2;
                }
            }
            Part::Curve => curve_at = Some(r),
            Part::Band => {
                let keys = crate::text::eq_curve_keys(graphic);
                let band = rows.get(chosen).and_then(|r| r.band(&p)).map(|(i, _)| i);
                let x = body.x + 6;
                let mut line = |n: u16, span: Span<'static>| put(f, Paragraph::new(Line::from(span)), Rect { x, y: y + n, width: w.saturating_sub(6), height: 1 });
                match band {
                    Some(i) => {
                        let words = format!(" {} ", crate::text::band_line(&p, i));
                        let style = Style::default().fg(if on_ { t.accent } else { t.ink }).patch(t.select(focused));
                        line(0, Span::styled(fit(&words, w.saturating_sub(6) as usize).into_owned(), style));
                        line(1, Span::styled(fit(&format!(" {keys}"), w.saturating_sub(6) as usize).into_owned(), t.dim()));
                    }
                    None => line(0, Span::styled(fit(&format!(" {keys}"), w.saturating_sub(6) as usize).into_owned(), t.dim())),
                }
            }
            Part::Row(i) => {
                let line = eq_row_line(&rows[i], &p, w as usize, t);
                let line = match control(i) {
                    Some(st) => {
                        let mut line = line;
                        line.spans.iter_mut().for_each(|s| s.style = s.style.patch(st));
                        line.style(st)
                    }
                    None => line,
                };
                put(f, Paragraph::new(line), r);
                hits.push((r, Hit::Row(ListRef::Eq, i)));
            }
            Part::Actions => {
                let mut x = body.x + 2;
                for i in in_group(EqGroup::Actions) {
                    let spans = vec![Span::styled(format!("[ {} ]", rows[i].words(&p).0), Style::default().fg(t.ink))];
                    x += eq_control(f, x, y, spans, control(i), Hit::Row(ListRef::Eq, i), hits) + 2;
                }
            }
            Part::OutputTitle => text(f, r, &format!("  {}", tr("Output").to_uppercase()), t.dim()),
            Part::Gap => {}
        }
    }
    if scrolls && view > 0 {
        let x = body.x + body.width - 1;
        let thumb = (view * view / total).clamp(1, view);
        // Scrolled to the end, the thumb is at the end, whatever the rounding.
        let y0 = if top + view >= total { view - thumb } else { top * view / total };
        for y in 0..view {
            let lit = y >= y0 && y < y0 + thumb;
            put(f, Paragraph::new(Span::styled(if lit { "┃" } else { "│" }, Style::default().fg(if lit { t.quiet } else { t.hair }))), Rect { x, y: body.y + y, width: 1, height: 1 });
        }
    }
    if let Some(r) = curve_at {
        let bands: Vec<usize> = in_group(EqGroup::Bands).collect();
        curve(f, r, &rows, &bands, &p, chosen, on_, app, t);
    }
}

/// An equalizer control drawn at `x`, `y`, raised by `selected`; returns its width.
fn eq_control(f: &mut Frame, x: u16, y: u16, spans: Vec<Span<'static>>, selected: Option<Style>, hit: Hit, hits: &mut Vec<(Rect, Hit)>) -> u16 {
    let mut line = Line::from(spans);
    if let Some(st) = selected {
        line.spans.iter_mut().for_each(|s| s.style = s.style.patch(st));
    }
    let width = line.width() as u16;
    let r = Rect { x, y, width, height: 1 };
    put(f, Paragraph::new(line), r);
    hits.push((r, hit));
    width
}

/// A control on its own line, as a settings row: its name in from the edge (a dependent one step further),
/// its value or switch at the trailing edge, a level with its bar.
fn eq_row_line(row: &EqRow, p: &nori_core::settings::StoredPrefs, w: usize, t: &Theme) -> Line<'static> {
    let (title, value) = row.words(p);
    let indent = match row {
        EqRow::AutoPreamp => 2,
        EqRow::Preamp | EqRow::Balance | EqRow::Mono | EqRow::Limiter => 4,
        _ => 6,
    };
    let mut left = vec![Span::styled(format!("{}{title}", " ".repeat(indent)), Style::default().fg(t.ink))];
    if *row == EqRow::Limiter {
        left.push(Span::styled(format!("  {}", tr("Prevents clipping. Adds 5 ms of delay.")), t.dim()));
    }
    let switched = |on: bool| Span::styled(crate::text::on_off(on).to_string(), Style::default().fg(if on { t.on } else { t.ink }));
    let r = nori_core::settings::EQ_RANGES;
    let level = |v: f32, min: f32, max: f32, centred: bool| {
        let share = ((v - min) / (max - min).max(1e-6)).clamp(0.0, 1.0);
        vec![Span::styled(slider_bar(share, centred, (w / 4).clamp(8, 24)), Style::default().fg(t.ink)), Span::styled(format!("  {value:>10}"), Style::default().fg(t.ink))]
    };
    let right = match row {
        // The level it plays at always, then whether that is automatic.
        EqRow::AutoPreamp => vec![Span::styled(format!("{value}   "), t.dim()), switched(p.eq_preamp_db.is_none())],
        EqRow::Preamp => level(p.eq_preamp_db.unwrap_or(0.0), r.preamp.min, r.preamp.max, false),
        EqRow::Balance => level(p.balance, r.balance.min, r.balance.max, true),
        EqRow::Ceiling => level(p.limiter_threshold_db, r.limiter.min, r.limiter.max, false),
        EqRow::Mono => vec![switched(p.mono)],
        EqRow::Limiter => vec![switched(p.limiter)],
        _ => vec![Span::styled(value, Style::default().fg(t.ink))],
    };
    let rw: usize = right.iter().map(|s| s.content.width()).sum::<usize>() + 1;
    // The name cut to leave the value its room, one column short of the edge as Settings' values are.
    let mut line = spread(left, Span::raw(""), w.saturating_sub(rw));
    line.spans.extend(right);
    line
}

/// The lines on the playing device's own equalizer (crate::onboard::lines) under the Equalizer's title, as
/// many as leave the editor its room; the area left.
fn onboard(f: &mut Frame, area: Rect, app: &App, t: &Theme) -> Rect {
    let lines = crate::onboard::lines(app.onboard.as_ref(), &app.prefs);
    let n = (lines.len() as u16).min(area.height.saturating_sub(9));
    if n == 0 {
        return area;
    }
    for (i, line) in lines.iter().take(n as usize).enumerate() {
        let style = if i == 0 { Style::default().fg(t.ink) } else { t.dim() };
        text(f, Rect { y: area.y + i as u16, height: 1, ..area }, &fit(&format!(" {line}"), area.width as usize), style);
    }
    Rect { y: area.y + n + 1, height: area.height - n - 1, ..area }
}

/// The Support page: the stamp book, a seal per payment in the accent of its season, then what to give,
/// always on view at the foot; the book shows its newest seals when they don't all fit. While a payment
/// waits on its checkout page, the page's link and QR code are under Give.
fn support(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, focused: bool) {
    use crate::support::Line as L;
    let area = heading(f, area, crate::text::support_title(), crate::text::support_line(), t);
    if area.height < 8 || area.width < 24 {
        return;
    }
    let supporter = &app.prefs.support;
    let p = &app.support;
    let c = &p.choice;
    let chosen = |l: L| focused && p.line(supporter) == Some(l);
    let label = |l: L, words: &str| Span::styled(format!(" {} ", pad(words, 16)), if chosen(l) { t.select(focused) } else { Style::default().fg(t.ink) });
    let mut foot: Vec<Line> = Vec::new();
    if crate::support::Support::lines(supporter).contains(&L::Monthly) {
        foot.push(Line::from(vec![label(L::Monthly, crate::text::support_monthly_title()), Span::styled(format!(" {} ›", crate::text::support_monthly(supporter.ends)), t.dim())]));
        foot.push(Line::default());
    }
    let mut amounts = vec![label(L::Amount, crate::text::support_amount())];
    let at = match c.pick {
        nori_core::support::SupportPick::Offered { index } => Some(index as usize),
        nori_core::support::SupportPick::Other => None,
    };
    for (i, a) in c.offered.iter().enumerate() {
        let lit = at == Some(i);
        amounts.push(Span::styled(format!(" {} ", nori_host::support::number(*a, &c.currency)), if lit { bold().fg(t.ink).add_modifier(Modifier::UNDERLINED) } else { t.dim() }));
    }
    amounts.push(Span::styled(format!(" {} ", crate::text::support_other()), if at.is_none() { bold().fg(t.ink).add_modifier(Modifier::UNDERLINED) } else { t.dim() }));
    foot.push(Line::from(amounts));
    if at.is_none() {
        let typed = if c.other.is_empty() { Span::styled("0", t.dim()) } else { Span::styled(c.other.clone(), bold().fg(t.ink)) };
        let mut l = vec![Span::raw(format!(" {} ", pad("", 16))), typed];
        if let Some(limit) = crate::text::support_limit(c) {
            l.push(Span::styled(format!("   {limit}"), t.dim()));
        }
        foot.push(Line::from(l));
    }
    let on = c.cadence == nori_core::support::Cadence::Monthly;
    foot.push(Line::from(vec![label(L::EveryMonth, crate::text::support_every_month()), Span::styled(format!(" {}", crate::text::on_off(on)), if on { t.current() } else { t.dim() })]));
    foot.push(Line::from(vec![label(L::Currency, crate::text::support_currency()), Span::styled(format!(" ‹ {} ›", tr_dyn(nori_host::support::currency_name(&c.currency.code))), t.dim())]));
    foot.push(Line::default());
    let give = Span::styled(format!(" [ {} ] ", crate::text::support_give(c)), if chosen(L::Give) { t.select(focused) } else if c.amount.is_some() { bold().fg(t.ink) } else { t.dim() });
    foot.push(Line::from(give));
    if let Some(g) = &p.given {
        foot.push(Line::default());
        foot.push(Line::from(Span::styled(format!(" {}", crate::text::support_in_browser()), t.dim())));
        foot.push(Line::from(Span::styled(format!(" {}", g.url), Style::default().fg(t.ink))));
        // The code only where it fits whole under the rest, with room for the book.
        if let Some(code) = nori_core::remote::qr_code(g.url.clone()) {
            let qr = qr_lines(&code);
            if (foot.len() + qr.len() + 4) as u16 <= area.height && qr.first().is_some_and(|l| (l.width() as u16) < area.width) {
                foot.push(Line::default());
                foot.extend(qr.into_iter().map(|l| Line::from([vec![Span::raw(" ")], l.spans].concat())));
            }
        }
    }
    let foot_h = (foot.len() as u16).min(area.height);
    let foot_area = Rect { y: area.y + area.height - foot_h, height: foot_h, ..area };
    put(f, Paragraph::new(foot), foot_area);
    // The book: each seal its season's kanji in its paid season's accent, the next one's place quiet.
    let book = Rect { height: area.height.saturating_sub(foot_h + 1), ..area };
    let day = crate::art::Day::now();
    let stamps = nori_core::support::support_stamps(app.prefs.support.paid.clone(), day.southern);
    let next = nori_look::theme::season_now(day.month, day.day, day.southern).season;
    let kanji = |s: nori_look::theme::Season| KANJI[s as usize];
    let mut cells: Vec<Span> = stamps
        .iter()
        .map(|s| {
            let accent = nori_look::theme::palette(Some(s.season), 1, 1, false, app.dark, false).accent;
            Span::styled(format!(" {} ", kanji(s.season)), Style::default().bg(crate::art::argb(accent)).fg(t.page).add_modifier(Modifier::BOLD))
        })
        .collect();
    cells.push(Span::styled(format!("[{}]", kanji(next)), t.dim()));
    let per_row = ((book.width as usize + 1) / 5).max(1);
    let mut rows: Vec<Line> = cells.chunks(per_row).map(|r| Line::from(r.iter().flat_map(|c| [c.clone(), Span::raw(" ")]).collect::<Vec<_>>())).collect();
    let fits = book.height as usize / 2;
    if rows.len() > fits {
        rows.drain(..rows.len() - fits);
    }
    let spaced: Vec<Line> = rows.into_iter().flat_map(|r| [r, Line::default()]).collect();
    put(f, Paragraph::new(spaced), book);
}

/// The curve the equalizer plays, in braille dots (2 across and 4 down a cell), with a point on it for
/// each band: the one chosen in the accent, and a parametric band's own shape shaded. Under it the scale.
#[allow(clippy::too_many_arguments)]
fn curve(f: &mut Frame, area: Rect, rows: &[EqRow], bands: &[usize], p: &nori_core::settings::StoredPrefs, chosen: usize, on_: bool, app: &mut App, t: &Theme) {
    const SCALE_W: u16 = 5;
    if area.height < 4 || area.width < SCALE_W + 20 {
        return;
    }
    let reach = nori_core::dsp::CURVE_DB;
    let h = (area.height - 1).min(21);
    let plot = Rect { x: area.x + SCALE_W + 1, y: area.y, width: area.width - SCALE_W - 2, height: h };
    app.eq_plot = plot;
    app.hits.push((plot, Hit::Curve));
    let (dw, dh) = (plot.width as usize * 2, plot.height as usize * 4);
    let drawing = nori_core::dsp::eq_drawing(p, dw as u32);
    let dot_y = |db: f32| ((1.0 - db.clamp(-reach, reach) / reach) / 2.0 * (dh - 1) as f32).round() as usize;
    let dot_x = |x: f32| ((x.clamp(0.0, 1.0)) * (dw - 1) as f32).round() as usize;
    // Four layers of dots, from the back: the grid, the area under the curve, the chosen band's shape,
    // the curve itself. A cell takes the colour of its frontmost layer.
    let mut layers = vec![vec![0u8; plot.width as usize * plot.height as usize]; 4];
    let mut dot = |layer: usize, x: usize, y: usize| {
        const BITS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
        if x < dw && y < dh {
            layers[layer][(y / 4) * plot.width as usize + x / 2] |= BITS[y % 4][x % 2];
        }
    };
    let zero = dot_y(0.0);
    for x in (0..dw).step_by(2) {
        dot(0, x, zero);
        for db in [-12.0, 12.0] {
            if x % 8 == 0 {
                dot(0, x, dot_y(db));
            }
        }
    }
    let ticks = [(100.0f32, "100"), (1000.0, "1k"), (10_000.0, "10k")];
    for (freq, _) in ticks {
        let x = dot_x(nori_core::dsp::band_position(freq));
        for y in (0..dh).step_by(4) {
            dot(0, x, y);
        }
    }
    let shade = |layer: usize, r: &[f32], dot: &mut dyn FnMut(usize, usize, usize)| {
        for (x, db) in r.iter().enumerate() {
            let y = dot_y(*db);
            for y in y.min(zero)..=y.max(zero) {
                if x % 2 == 0 && y % 2 == 0 {
                    dot(layer, x, y);
                }
            }
        }
    };
    shade(1, &drawing.curve, &mut dot);
    let chosen_band = rows.get(chosen).and_then(|r| r.band(p)).map(|(i, _)| i);
    if let Some(own) = chosen_band.and_then(|i| drawing.each.get(i)) {
        shade(2, own, &mut dot);
    }
    let mut last: Option<usize> = None;
    for (x, db) in drawing.curve.iter().enumerate() {
        let y = dot_y(*db);
        let from = last.unwrap_or(y);
        for y in y.min(from)..=y.max(from) {
            dot(3, x, y);
        }
        last = Some(y);
    }
    let colours = [t.quiet, t.quiet, if on_ { t.accent } else { t.quiet }, if on_ { t.accent } else { t.ink }];
    let buf = f.buffer_mut();
    for cy in 0..plot.height {
        for cx in 0..plot.width {
            let k = cy as usize * plot.width as usize + cx as usize;
            let bits = layers.iter().fold(0u8, |a, l| a | l[k]);
            if bits == 0 {
                continue;
            }
            let front = (0..4).rev().find(|&l| layers[l][k] != 0).unwrap_or(0);
            let style = if front == 0 { t.dim() } else { Style::default().fg(colours[front]) };
            if let Some(cell) = buf.cell_mut((plot.x + cx, plot.y + cy)) {
                cell.set_char(char::from_u32(0x2800 + bits as u32).unwrap_or(' ')).set_style(style);
            }
        }
    }
    // The points, over the curve; each answers a click on it and the cell either side.
    for (k, &i) in bands.iter().enumerate() {
        let Some(point) = drawing.points.get(k) else { continue };
        let cx = plot.x + (dot_x(point.x) / 2) as u16;
        let cy = plot.y + (dot_y(point.db) / 4) as u16;
        let is = i == chosen;
        let style = Style::default().fg(if !on_ { t.quiet } else if is { t.accent } else { t.ink }).add_modifier(Modifier::BOLD);
        put(f, Paragraph::new(Span::styled(if is { "◆" } else { "●" }, style)), Rect { x: cx, y: cy, width: 1, height: 1 });
        app.hits.push((Rect { x: cx.saturating_sub(1), y: cy, width: 3, height: 1 }.intersection(plot), Hit::Row(ListRef::Eq, i)));
    }
    for (db, s) in [(12.0, "+12"), (0.0, "0 dB"), (-12.0, "−12")] {
        let y = plot.y + (dot_y(db) / 4) as u16;
        put(f, Paragraph::new(Span::styled(format!("{s:>w$}", w = SCALE_W as usize), t.dim())), Rect { x: area.x, y, width: SCALE_W, height: 1 });
    }
    let scale_y = plot.y + plot.height;
    for (freq, name) in ticks {
        let x = plot.x + (dot_x(nori_core::dsp::band_position(freq)) / 2) as u16;
        put(f, Paragraph::new(Span::styled(name, t.dim())), Rect { x, y: scale_y, width: name.len() as u16, height: 1 });
    }
}

fn settings(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, focused: bool) {
    let prefs = app.prefs.clone();
    let own = app.settings.own.clone();
    // Past the four columns a row is indented by.
    let wrap = (area.width.min(110) as usize).saturating_sub(5);
    if wrap != own.wrap {
        app.settings.invalidate();
    }
    app.settings.own = settings_view::Own { mouse: app.mouse, images: app.images, paint: app.paint, protocol: app.protocol.to_string(), dark: app.dark, wrap, ..own };
    let body = heading(f, area, View::Settings.name(), "", t);
    let App { settings: v, hits, .. } = app;
    let pages = v.pages(&prefs).to_vec();
    let lines = SettingsView::lines(&pages);
    let len = lines.len();
    if v.row.at == 0 && len > 0 {
        v.skip_titles(true);
    }
    // The groups down the left when wide enough.
    let body = if body.width >= 96 && v.alone == settings_view::Alone::No && !v.deep() {
        let at = v.group_at();
        for (g, group) in settings_view::groups().enumerate() {
            let r = Rect { x: body.x, y: body.y + g as u16, width: 18, height: 1 };
            if r.y >= body.y + body.height {
                break;
            }
            let style = if g == at { bold().fg(t.ink) } else { t.dim() };
            put(f, Paragraph::new(Span::styled(group.title, style)), r);
            hits.push((r, Hit::Group(g)));
        }
        Rect { x: body.x + 20, width: (body.width - 20).min(110), ..body }
    } else {
        Rect { width: body.width.min(110), ..body }
    };
    let (at, across) = (v.row.at, v.row.across());
    list(f, body, &mut v.row, len, ListRef::Settings, hits, t, focused, &|i, w| setting_line(&lines[i], (i == at).then_some(across), w, t));
}

/// A level as a bar `bar_w` wide, its knob `share` along; `centred`, a mark at the middle.
fn slider_bar(share: f32, centred: bool, bar_w: usize) -> String {
    let at = (share * (bar_w - 1) as f32).round() as usize;
    (0..bar_w)
        .map(|i| if i == at {
            '●'
        } else if centred && i == bar_w / 2 {
            '┼'
        } else if i < at {
            '━'
        } else {
            '─'
        })
        .collect()
}

/// One settings page line; `across`, the option its cursor is on while selected.
fn setting_line(line: &SLine<'_>, across: Option<usize>, w: usize, t: &Theme) -> Line<'static> {
    let row = match line {
        SLine::Group(title, summary) => return Line::from(vec![Span::styled(title.to_string(), bold().fg(t.ink)), Span::styled(format!("   {summary}"), t.dim())]),
        SLine::Title(title) => return Line::from(Span::styled(format!("  {}", title.to_uppercase()), t.dim())),
        SLine::Row(r) => *r,
    };
    if let settings_view::Row::Prose { text, quiet } = row {
        return Line::from(Span::styled(fit(&format!("    {text}"), w).into_owned(), if *quiet { t.dim() } else { Style::default().fg(t.ink) }));
    }
    let (title, detail) = settings_view::row_words(row);
    let live = settings_view::row_enabled(row);
    let text_style = if live { Style::default().fg(t.ink) } else { t.dim() };
    // A season: its kanji in its accent, then its name; the one worn ticked, its name in ink.
    if let settings_view::Row::Season { kanji, name, accent, worn, .. } = row {
        return Line::from(vec![
            Span::styled(if *worn { "  ✓ " } else { "    " }, t.current()),
            Span::styled(*kanji, bold().fg(crate::art::argb(*accent))),
            Span::styled(format!("  {name}"), if *worn { bold().fg(t.ink) } else { t.dim() }),
        ]);
    }
    // A few options, all on view: the chosen one (a flags row's, those on) in ink, underlined; on a
    // selected flags row the cursor's option in brackets.
    let (chips, cursor): (Option<Vec<(&str, bool)>>, _) = match row {
        settings_view::Row::Choice { options, shown, chips: true, .. } => (Some(options.iter().map(|o| (o.0.as_str(), o.0 == *shown)).collect()), None),
        settings_view::Row::Flags { options, lit, .. } => (Some(options.iter().zip(lit).map(|(o, on)| (o.0.as_str(), *on)).collect()), across),
        _ => (None, None),
    };
    if let Some(chips) = chips {
        let mut spans = vec![Span::styled(format!("    {}", pad(&title, 23)), text_style)];
        for (at, (label, on)) in chips.into_iter().enumerate() {
            let style = if on && live { bold().fg(t.ink).add_modifier(Modifier::UNDERLINED) } else { t.dim() };
            let (open, close) = if cursor == Some(at) { ("[", "]") } else { (" ", " ") };
            spans.extend([Span::styled(open, Style::default().fg(t.ink)), Span::styled(label.to_string(), style), Span::styled(close, Style::default().fg(t.ink)), Span::raw(" ")]);
        }
        return Line::from(spans);
    }
    if let Some((share, centred)) = settings_view::slider_share(row) {
        let mut bar = slider_bar(share, centred, (w / 3).clamp(8, 30));
        bar.push(' ');
        return spread(vec![Span::styled(format!("    {title}"), text_style)], Span::styled(bar, text_style), w);
    }
    if title.is_empty() && !detail.is_empty() {
        return Line::from(Span::styled(fit(&format!("    {detail}"), w).into_owned(), t.dim().add_modifier(Modifier::ITALIC)));
    }
    let value = match row {
        settings_view::Row::Toggle { on, .. } | settings_view::Row::Ranked { on, .. } => crate::text::on_off(*on).to_string(),
        _ => settings_view::row_value(row),
    };
    let mut left = vec![Span::styled(format!("    {title}"), text_style)];
    if !detail.is_empty() && (across.is_some() || !matches!(row, settings_view::Row::Ranked { .. })) {
        left.push(Span::styled(format!("  {detail}"), t.dim()));
    }
    let switched = matches!(row, settings_view::Row::Toggle { on: true, .. } | settings_view::Row::Ranked { on: true, .. } | settings_view::Row::Plugin { on: true, .. });
    let value_style = if !live { t.dim() } else if switched { Style::default().fg(t.on) } else { Style::default().fg(t.ink) };
    spread(left, Span::styled(value + " ", value_style), w)
}

fn output_note() -> &'static str {
    tr("System default follows your computer. A named output stays selected for nori only.")
}

/// Local sound, playback destinations, pairing and Jam actions.
fn devices(f: &mut Frame, area: Rect, app: &mut App, focused: bool, t: &Theme) {
    use nori_core::places::PlaceDetail;
    if let Some(Overlay::Picker { target: Target::Device, title, options, sel }) = &mut app.overlay {
        text(f, area, title, bold().fg(t.ink));
        let body = below(area, 1);
        if options.is_empty() {
            return text(f, body, tr("Loading…"), t.dim());
        }
        let current = &app.settings.own.device;
        list(f, body, sel, options.len(), ListRef::Picker, &mut app.hits, t, focused, &|i, w| {
            let (label, value) = &options[i];
            let checked = value == current;
            let tick = if checked { "✓ " } else { "  " };
            let style = if checked { t.current() } else { Style::default().fg(t.ink) };
            Line::from(Span::styled(fit(&format!("{tick}{label}"), w).into_owned(), style))
        });
        let note = below(body, options.len() as u16 + 1);
        let lines = wrap(output_note(), note.width as usize);
        if lines.len() <= note.height as usize {
            for (i, line) in lines.iter().enumerate() {
                text(f, row_of(note, i as u16), line, t.dim());
            }
        }
        return;
    }
    if let Some(Overlay::DevicePage { id }) = &app.overlay {
        let Some((d, page)) = app.devices.with_page(id).and_then(|d| Some((d, d.page?))) else { return };
        text(f, area, &d.name, bold().fg(t.ink));
        let body = below(area, 1);
        if let Some(song) = &d.now {
            text(f, body, &song.title, Style::default().fg(t.ink));
            text(f, below(body, 1), &song.artist, t.dim());
        }
        let (what, then) = crate::text::device_page(page, d.state.as_ref().is_some_and(|s| s.playing));
        let act = below(body, 3);
        let row = Rect { height: act.height.min(1), ..act };
        list(f, row, &mut Sel::default(), 1, ListRef::Picker, &mut app.hits, t, focused, &|_, w| Line::from(Span::styled(fit(&format!("  {what}"), w).into_owned(), bold().fg(t.ink))));
        text(f, below(act, 1), &format!("  {then}"), t.dim());
        return;
    }
    app.devices.width = area.width;
    let places = app.devices.places();
    let rows = app.devices.rows_for(&places);
    let guest = app.guest();
    let heading = if guest { tr("Listening along") } else { tr("Playing on") };
    text(f, area, heading, bold().fg(t.ink));
    let area = below(area, 1);
    let body = Rect { height: area.height.min(rows.len() as u16), ..area };
    let App { devices, hits, .. } = app;
    let d = &*devices;
    let plugin = |kind, i, id: &str| {
        if places.rows.iter().any(|r| r.kind == kind && r.index as usize == i && r.detail == PlaceDetail::Plugin) {
            match id {
                "nori.dlna" | "community.dlna" => "DLNA".to_string(),
                "nori.chromecast" => "Chromecast".to_string(),
                _ => d.plugins.iter().find(|c| c.id == id).map_or_else(|| id.into(), |c| c.name.clone()),
            }
        } else { String::new() }
    };
    let active = d.active.as_ref().map(|(id, _)| id.as_str());
    let tick = |on: bool| Span::styled(if on { "✓ " } else { "  " }, t.current());
    let name = |s: &str, on: bool| Span::styled(s.to_string(), if on { t.current() } else { bold().fg(t.ink) });
    let (asks, jam_note, along, downloads) = (d.asks(), d.jam_note(), d.along_note(), d.downloads_note());
    let note = |line: &str| Line::from(Span::styled(format!("{:>w$}{line}", "", w = crate::app::JAM_NOTE_INDENT), t.dim()));
    // The keys show on the row chosen.
    let keys = |i: usize, keys: &'static str| Span::styled(if i == d.sel.at { keys } else { "" }, t.dim());
    let mut sel = d.sel;
    list(f, body, &mut sel, rows.len(), ListRef::Devices, hits, t, focused, &|i, w| match rows[i] {
        DeviceRow::Offline => Line::from(vec![tick(app.effective.offline_mode), name(tr("Offline mode"), app.effective.offline_mode)]),
        DeviceRow::Here => {
            let (title, here) = (crate::text::this_computer(), d.local_audio());
            let detail = places.rows.iter().find(|r| r.kind == nori_core::places::PlaceKind::Here).map(|r| r.detail);
            let own = &app.settings.own.device;
            let line = match (detail, &app.song) {
                (Some(PlaceDetail::Bring), _) => crate::text::move_here().into(),
                (Some(PlaceDetail::Playing), Some(s)) if own.is_empty() && app.now.state == State::Playing => crate::text::playing_song(&s.title),
                _ if d.picks_output() => own.clone(),
                _ => String::new(),
            };
            let line = fit(&line, w.saturating_sub(title.width() + 5));
            let value = if d.picks_output() { format!("{line} ›") } else { line.into_owned() };
            spread(vec![tick(here), name(title, here)], Span::styled(value, t.dim()), w)
        }
        DeviceRow::Cast => {
            let c = d.cast.as_ref().expect("a cast row has its cast");
            spread(vec![tick(active.is_none()), name(&c.device, active.is_none())], Span::styled(plugin(nori_core::places::PlaceKind::Cast, 0, &c.plugin), t.dim()), w)
        }
        DeviceRow::Target(k) => spread(vec![tick(false), name(&d.targets[k].name, false)], Span::styled(plugin(nori_core::places::PlaceKind::Target, k, &d.targets[k].plugin), t.dim()), w),
        DeviceRow::Reached(k) => spread(vec![tick(false), name(&d.reached[k].output.name, false)], Span::styled(crate::text::through(&d.reached[k].via), t.dim()), w),
        DeviceRow::Device(k) => {
            let x = &d.list[k];
            let on = active == Some(x.id.as_str());
            spread(vec![tick(on), name(&x.name, on)], Span::styled(if x.page.is_some() { "›" } else { "" }, t.dim()), w)
        }
        DeviceRow::Detail(k, detail) => {
            let x = &d.list[k];
            Line::from(Span::styled(fit(&format!("  {}", crate::text::device_line(x, detail)), w).into_owned(), if x.refused.is_some() { Style::default().fg(Color::LightRed) } else { t.dim() }))
        }
        DeviceRow::Pair => Line::from(vec![Span::raw("  "), name(crate::text::pair_a_device(), false)]),
        DeviceRow::Manage => spread(vec![Span::raw("  "), name(tr("Manage devices"), false)], Span::styled("›", t.dim()), w),
        DeviceRow::Divider => Line::from(Span::styled("─".repeat(w), t.dim())),
        DeviceRow::More(n) => Line::from(Span::styled(format!("  ↓ {}", tr("{n} more").replace("{n}", &n.to_string())), t.dim())),
        DeviceRow::JamDevice => {
            let device = d.jam.as_ref().and_then(|j| j.device.as_deref()).unwrap_or_default();
            Line::from(vec![Span::raw("  "), Span::styled(tr("On %1$s").replace("%1$s", device), t.dim())])
        }
        // Its host is known once this guest is in.
        DeviceRow::Jam if guest => spread(vec![name(&if d.host().is_empty() { crate::text::jam_guest().into() } else { crate::text::nearby_jam(d.host()) }, true)], Span::styled(tr("Leave"), t.dim()), w),
        DeviceRow::Jam if d.jam.is_some() => spread(vec![name(tr("Your Jam"), true)], Span::styled(crate::text::jam_invite(), t.dim()), w),
        DeviceRow::Jam => spread(vec![Span::raw("  "), Span::styled(crate::text::jam_start(), if d.jam_start == Some(nori_core::remote::JamStart::Offered) { bold().fg(t.ink) } else { t.dim() })], Span::styled(format!("o  {}", tr("Join")), t.dim()), w),
        DeviceRow::Listeners => {
            let people: Vec<String> = d.listeners().iter().map(|m| crate::text::jam_member(&m.name, m.role)).collect();
            Line::from(Span::styled(fit(&format!("  {}", people.join(", ")), w).into_owned(), Style::default().fg(t.ink)))
        }
        DeviceRow::JamNote(n) => note(&jam_note[n]),
        DeviceRow::Knock(k) => {
            let who = d.jam.as_ref().and_then(|j| j.knocking.get(k)).map_or("", |m| m.name.as_str());
            spread(vec![Span::raw("  "), Span::styled(crate::text::jam_knocking(who), Style::default().fg(t.ink))], keys(i, crate::text::jam_admit()), w)
        }
        DeviceRow::Listen => {
            use nori_core::remote::Listening;
            // Asked for, it is lit whether or not the host lets it play (the note under it says why not).
            let words = if d.listening() == Listening::Playing { crate::text::playing_here() } else { crate::text::listen_here() };
            let (what, style) = if d.listening() == Listening::Watching { (crate::text::listen_keys(), Style::default().fg(t.ink)) } else { (crate::text::stop_keys(), t.current()) };
            spread(vec![Span::raw("  "), Span::styled(words, style)], keys(i, what), w)
        }
        DeviceRow::AlongNote(n) => note(&along[n]),
        DeviceRow::Asking => Line::from(Span::styled(format!("  {}", crate::text::you_asked()), t.dim().add_modifier(Modifier::BOLD))),
        DeviceRow::Ask(k) => {
            let p = asks[k];
            let who = if guest { crate::text::jam_waiting(d.host()) } else { crate::text::jam_asked(&p.from_name) };
            let asked = vec![Span::raw("  "), Span::styled(p.song.title.clone(), Style::default().fg(t.ink)), Span::styled(who, t.dim())];
            spread(asked, if guest { Span::raw("") } else { keys(i, crate::text::jam_decide()) }, w)
        }
        DeviceRow::Downloads(_, n) => note(&downloads[n]),
        DeviceRow::JamEnd => Line::from(Span::styled(format!("  {}", crate::text::jam_end()), t.dim())),
        DeviceRow::Hosted(k) => spread(vec![name(&crate::text::nearby_jam(&d.jams[k].host), false)], Span::styled(tr("Join"), t.dim()), w),
        DeviceRow::Controlled(k) => {
            let x = &d.controlled[k];
            spread(vec![Span::raw("  "), name(&x.name, false)], Span::styled(format!("{} ›", crate::text::battery(&x.battery)), t.dim()), w)
        }
        DeviceRow::PluginStopped(c) => {
            let card = &d.plugins[c];
            let reason = card.stopped.map_or("", crate::text::plugin_stopped);
            Line::from(Span::styled(fit(&format!("  {} · {reason}", card.name), w).into_owned(), t.dim()))
        }
        DeviceRow::Plugin(c, r) => d.plugin_row(c, r).map_or_else(Line::default, |row| setting_line(&SLine::Row(&row), (i == d.sel.at).then_some(d.sel.across()), w, t)),
        DeviceRow::PluginHint(c, r) => Line::from(Span::styled(fit(&format!("    {}", d.plugins[c].rows[r].hint.as_deref().unwrap_or_default()), w).into_owned(), t.dim().add_modifier(Modifier::ITALIC))),
    });
    // The arrow opens the device's page; the rest of its row moves the music there.
    for (n, row) in rows.iter().skip(sel.top).take(body.height as usize).enumerate() {
        if let DeviceRow::Device(k) = *row {
            if d.list[k].page.is_some() {
                hits.push((Rect { x: body.x + body.width.saturating_sub(3), y: body.y + n as u16, width: 3, height: 1 }, Hit::Button(Button::DevicePage(k))));
            }
        }
    }
    devices.sel = sel;
    let mut y = body.y + body.height + 1;
    let notes = [(devices.jam_start == Some(nori_core::remote::JamStart::Unsupported), crate::text::jam_unsupported())];
    for (_, note) in notes.into_iter().filter(|(on, _)| *on) {
        for l in wrap(note, area.width as usize) {
            if y >= area.y + area.height {
                return;
            }
            text(f, Rect { y, height: 1, ..area }, &l, t.dim());
            y += 1;
        }
        y += 1;
    }
}

/// The current mix and the planned transition.
fn mix_lines(app: &App, w: usize, t: &Theme) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    // While mixing, `song` is the louder of the two.
    if app.now.mixing {
        let from = app.mixed_in.as_ref().and_then(|n| app.shared.song(&n.outgoing_id)).map(|s| s.title);
        let heard = match &from {
            Some(from) => tr("Mixing in from “{from}”").replace("{from}", from),
            None => tr("Mixing into the next").to_string(),
        };
        lines.push(Line::from(Span::styled(fit(&heard, w).into_owned(), Style::default().fg(t.ink))));
        if let Some(n) = &app.mixed_in {
            lines.push(Line::from(Span::styled(fit(&format!("  {}", how_mixed(n)), w).into_owned(), t.dim())));
        }
    }
    if let Some(n) = &app.transition {
        let next = app.shared.song(&n.incoming_id).map(|s| s.title).unwrap_or_default();
        lines.push(Line::from(Span::styled(fit(&tr("Next: “{next}”").replace("{next}", &next), w).into_owned(), Style::default().fg(t.ink))));
        lines.push(Line::from(Span::styled(fit(&format!("  {}", how_mixed(n)), w).into_owned(), t.dim())));
        if !n.reason.is_empty() {
            lines.push(Line::from(Span::styled(fit(&format!("  {}", n.reason), w).into_owned(), t.dim())));
        }
    } else if app.effective.auto_mix.on() || app.effective.crossfade_sec > 0 {
        let what = if app.effective.auto_mix.on() { "AutoMix" } else { tr("Crossfade") };
        lines.push(Line::from(Span::styled(fit(&tr("{what} on · planned as this plays").replace("{what}", what), w).into_owned(), t.dim())));
    }
    lines
}

/// A transition in words: kind, length, start and tempo ratio.
fn how_mixed(n: &nori_core::automix::planner::TransitionNote) -> String {
    if n.duration_ms <= 0 {
        return tr("Gapless").to_string();
    }
    let tempo = if (n.tempo_ratio - 1.0).abs() > 0.001 { tr(", tempo ×{ratio}").replace("{ratio}", &format!("{:.3}", n.tempo_ratio)) } else { String::new() };
    let how = tr("{kind}, {seconds} s from {start}").replace("{kind}", words_kind(n.kind)).replace("{seconds}", &format!("{:.1}", n.duration_ms as f32 / 1000.0)).replace("{start}", &clock(n.start_ms));
    how + &tempo
}

/// A planner transition kind in words.
fn words_kind(kind: nori_core::automix::planner::TransitionKind) -> &'static str {
    use nori_core::automix::planner::TransitionKind as K;
    match kind {
        K::BeatMatched => tr("AutoMix: beat-matched mix"),
        K::FilterRide => tr("AutoMix: filter ride"),
        K::FilterOut => tr("AutoMix: filter out"),
        K::Brake => tr("AutoMix: brake"),
        K::ReverbWash => tr("AutoMix: reverb wash"),
        K::BeatlessBlend => tr("AutoMix: blend"),
        K::LoopRamp => tr("AutoMix: loop ramp"),
        K::EchoOut => tr("AutoMix: echo out"),
        K::Cut => tr("AutoMix: cut"),
        K::MixRampFade => tr("AutoMix: fade"),
        K::EqualPowerFade => tr("Crossfade"),
        K::Gapless => tr("Gapless"),
    }
}

/// The queue: its head with how much is left, clear, shuffle and repeat, then the songs.
fn queue(f: &mut Frame, area: Rect, app: &mut App, focused: bool, t: &Theme) {
    let rows = app.queue_order();
    let previous = app.queue.as_ref().and_then(|q| q.previous.as_ref()).map(|p| p.songs);
    if rows.is_empty() {
        let lines = vec![Line::from(Span::styled(tr("The queue is empty"), bold())), Line::from(Span::styled(tr("enter plays, a adds to the queue"), t.dim()))];
        put(f, Paragraph::new(lines), Rect { height: area.height.min(2), ..area });
        if let Some(songs) = previous.filter(|_| area.height > 2) {
            previous_queue(f, row_of(area, 2), app, songs, t);
        }
        return;
    }
    if let Some(q) = &app.queue {
        let head = row_of(area, 0);
        // Where what plays next comes from, else how much plays next.
        let (songs, secs) = app.queue_next;
        let about = match app.queue_from.as_deref() {
            Some(album) => crate::text::queue_from(album),
            None => crate::text::queue_next(songs, secs),
        };
        let left: Vec<_> = [Span::styled(crate::text::up_next(), bold().fg(t.ink))].into_iter().chain((!about.is_empty()).then(|| Span::styled(format!("  {about}"), t.dim()))).collect();
        put(f, Paragraph::new(Line::from(left)), head);
        // What the whole queue offers, at the head's right.
        let offers: Vec<_> = app
            .queue_offers()
            .into_iter()
            .map(|a| match a {
                nori_core::menus::QueueAction::Clear => (Span::styled(crate::text::clear(), t.dim()), Button::Clear),
                nori_core::menus::QueueAction::AddToPlaylist => (Span::styled(crate::text::save(), t.dim()), Button::Keep),
            })
            .collect();
        buttons(f, &mut app.hits, right_of(head, &offers), &offers);
        // Under the head, as Android's pills: autoplay and AutoMix, each lit while on with its key (a click or
        // the key opens its choice), then shuffle and repeat at the right, the host's in a jam.
        let lit = |on: bool| if on { t.current() } else { t.dim() };
        let mut settings: Vec<_> = app
            .queue_settings()
            .into_iter()
            .zip(crate::text::QUEUE_SETTING_KEYS)
            .enumerate()
            .filter_map(|(i, ((row, on), key))| match row {
                crate::settings_view::Row::Choice { target: crate::app::Target::QueueSetting(name), title, .. } => {
                    let fill = name == "autoFill";
                    Some((fill, (Span::styled(format!("{key} {}", if fill { crate::text::autoplay() } else { title.as_str() }), lit(on)), Button::QueueSetting(i))))
                }
                _ => None,
            })
            .collect();
        settings.sort_by_key(|(fill, _)| !fill);
        let settings: Vec<_> = settings.into_iter().map(|(_, b)| b).collect();
        let modes = row_of(area, 1);
        buttons(f, &mut app.hits, modes, &settings);
        if !app.guest() {
            let (shuffle, repeat) = (q.shuffle, q.repeat);
            let order = [
                (Span::styled(crate::text::shuffle(), lit(shuffle)), Button::Shuffle),
                (Span::styled(crate::text::repeat_word(repeat), lit(repeat != nori_core::rules::REPEAT_OFF)), Button::Repeat),
            ];
            buttons(f, &mut app.hits, right_of(modes, &order), &order);
        }
    }
    // Above the list, whose rows are all this queue's.
    let previous = previous.filter(|_| area.height > 3);
    if let Some(songs) = previous {
        previous_queue(f, row_of(area, 2), app, songs, t);
    }
    let body = below(area, if previous.is_some() { 3 } else { 2 });
    let App { queue, queue_sel, hits, devices, .. } = app;
    let current = queue.as_ref().map_or(-1, |q| q.index);
    let cur = t.current();
    list(f, body, queue_sel, rows.len(), ListRef::Queue, hits, t, focused, &|row, w| {
        let i = rows[row];
        let Some(s) = queue.as_ref().and_then(|q| q.songs.get(i)) else { return Line::from("") };
        let playing = i as i32 == current;
        let mark = if playing { "▶ " } else { "  " };
        let title_style = if playing { t.current() } else { Style::default().fg(t.ink) };
        // Who asked for it before the artist, which is cut first.
        let by = devices.added.get(&(i as u32)).map(|by| Span::styled(format!(" · {by}"), t.dim()));
        let skipped = devices.jam.as_ref().filter(|j| j.unplayable.contains(&s.id)).map(|_| Span::styled(crate::text::skipped_here(), t.dim()));
        let spans = [Span::styled(mark, cur), Span::styled(s.title.clone(), title_style)].into_iter().chain(by).chain(skipped).chain([Span::styled(format!("  {}", s.artist), t.dim())]);
        spread(spans.collect(), Span::styled(clock(s.duration as i64 * 1000), t.dim()), w)
    });
}

/// The queue played before this one, with the keys that take it back and let it go. It keeps its line over the
/// list: every line of a list here is one the keys move to.
fn previous_queue(f: &mut Frame, line: Rect, app: &mut App, songs: u32, t: &Theme) {
    let restore = [(Span::styled(format!("z {}", tr("Restore")), Style::default().fg(t.ink)), Button::RestoreQueue), (Span::styled("v ×", t.dim()), Button::DismissQueue)];
    let button = right_of(line, &restore);
    put(f, Paragraph::new(Span::styled(crate::text::previous_queue(songs), t.dim())), Rect { width: line.width.saturating_sub(button.width + 2), ..line });
    buttons(f, &mut app.hits, button, &restore);
}

/// `s` word-wrapped to `w` columns.
pub(crate) fn wrap(s: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut out = Vec::new();
    let mut line = String::new();
    for word in s.split(' ') {
        let ww = word.width();
        if !line.is_empty() && line.width() + 1 + ww > w {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        while line.width() > w {
            let cut = fit(&line, w).trim_end_matches('…').to_string();
            let rest = line[cut.len()..].to_string();
            if cut.is_empty() {
                break;
            }
            out.push(cut);
            line = rest;
        }
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

fn lyrics(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    let l = match &app.lyrics {
        Words::Found(l) => l,
        Words::Looking => return empty(f, area, t, tr("Looking for lyrics…")),
        Words::Failed => return empty(f, area, t, crate::text::lyrics_failed()),
        Words::Nothing => return empty(f, area, t, if app.song.is_some() { tr("No lyrics") } else { tr("Nothing playing") }),
    };
    if l.pick.lyrics.lines.is_empty() {
        return empty(f, area, t, tr("No lyrics for this song"));
    }
    let frame = l.clock.shown();
    let synced = l.pick.lyrics.synced;
    let sweep = app.effective.lyrics_sweep && l.clock.timing().sweeps();
    let translate = app.effective.lyrics_translation;
    let active = frame.active;
    // After the last line `active` is past the end; stay on the last line.
    let focus = app.lyrics_sel.map_or(active.max(0) as usize, |(i, _)| i).min(l.pick.lyrics.lines.len().saturating_sub(1));
    let credit = l.credit(&|id| app.settings.own.plugins.iter().find(|c| c.id == id).map(|c| c.name.clone()));
    let follow = synced && app.lyrics_sel.is_some() && area.height > 1;
    let foot = u16::from(credit.is_some()) + u16::from(follow);
    let body = Rect { height: area.height.saturating_sub(foot), ..area };
    let w = body.width as usize;
    // A lyric line's rows: text (0), backing vocals (1), translation (2), each wrapped.
    let block = |i: usize| -> Vec<(String, u8)> {
        let line = &l.pick.lyrics.lines[i];
        let mut v: Vec<(String, u8)> = wrap(&line.text, w.saturating_sub(2)).into_iter().map(|s| (s, 0)).collect();
        if !line.backing.is_empty() {
            v.extend(wrap(&line.backing, w.saturating_sub(2)).into_iter().map(|s| (s, 1)));
        }
        if translate {
            if let Some(tr) = line.translation.as_ref().filter(|x| !x.is_empty()) {
                v.extend(wrap(tr, w.saturating_sub(2)).into_iter().map(|s| (s, 2)));
            }
        }
        v
    };
    // The focused line sits a third of the way down, as on Android.
    let anchor = body.y + body.height / 3;
    let mut y = anchor as i32;
    let mut i = focus as i32;
    while i > 0 && y > body.y as i32 {
        i -= 1;
        y -= block(i as usize).len() as i32 + 1;
    }
    app.hits.push((body, Hit::List(ListRef::Lyrics)));
    let mut at = y;
    for n in (i.max(0) as usize)..l.pick.lyrics.lines.len() {
        if at >= (body.y + body.height) as i32 {
            break;
        }
        let strength = nori_look::lyrics::line_strength(synced, n as i32, active);
        let lit = t.lit(strength);
        let is_active = synced && n as i32 == active;
        let mut sung = if is_active && sweep { l.sung_chars(n, frame.sung) } else { 0 };
        for (part, kind) in block(n) {
            let spans = match kind {
                0 if is_active && sweep => {
                    let chars = part.chars().count();
                    let cut_at = sung.min(chars);
                    sung = sung.saturating_sub(chars + 1);
                    let cut = part.char_indices().nth(cut_at).map_or(part.len(), |(b, _)| b);
                    vec![
                        Span::styled(part[..cut].to_string(), t.current()),
                        Span::styled(part[cut..].to_string(), Style::default().fg(t.lit(nori_look::lyrics::UNSUNG)).add_modifier(Modifier::BOLD)),
                    ]
                }
                0 if is_active => vec![Span::styled(part, t.current())],
                0 => vec![Span::styled(part, Style::default().fg(lit))],
                1 => vec![Span::styled(part, Style::default().fg(t.lit(strength * 0.7)).add_modifier(Modifier::ITALIC))],
                _ => vec![Span::styled(part, Style::default().fg(t.lit(strength * 0.8)))],
            };
            let mut row = Line::from(spans);
            if app.lyrics_sel.is_some_and(|(i, _)| i == n) {
                row = row.style(Style::default().add_modifier(Modifier::UNDERLINED));
            }
            if at >= body.y as i32 && at < (body.y + body.height) as i32 {
                let r = Rect { x: body.x, y: at as u16, width: body.width, height: 1 };
                put(f, Paragraph::new(row), r);
                app.hits.push((r, Hit::Row(ListRef::Lyrics, n)));
            }
            at += 1;
        }
        at += 1;
    }
    if follow {
        let label = format!("Esc  {}", tr("Follow lyrics"));
        let width = area.width.min(label.width() as u16);
        let at = Rect { x: area.x + (area.width - width) / 2, y: body.bottom(), width, height: 1 };
        text(f, at, &label, t.current());
        app.hits.push((at, Hit::Button(Button::FollowLyrics)));
    }
    if let Some(c) = credit.filter(|_| area.height > 0) {
        text(f, row_of(area, area.height - 1), &c, t.dim());
    }
}

// ---- the full player ----

/// The full-window player: the panels' names along the top, then the cover, the title with its seal, the
/// seek bar, the transport and where the music plays on the left, and the open panel beside it. A narrow
/// window gives the panel the room under the song; Playing is the song alone.
fn full_player(f: &mut Frame, area: Rect, app: &mut App, art: Option<&mut Art>) {
    let t = app.theme;
    put(f, Block::default().style(t.ground()), area);
    if area.width < 10 || area.height < 4 {
        return;
    }
    let inner = Rect { x: area.x + 1, width: area.width - 2, ..area };
    panel_tabs(f, app, &t, row_of(inner, 0));
    let inner = below(inner, 2);
    if app.panel == Panel::Playing {
        let w = (inner.height.saturating_sub(SONG_BELOW).min(22) * 2).max(40).min(inner.width);
        let column = Rect { x: inner.x + (inner.width - w) / 2, width: w, ..inner };
        song_column(f, column, app, &t, art);
        return;
    }
    let wide = inner.width >= 84;
    let left_w = if wide { (inner.width * 2 / 5).clamp(32, 46) } else { inner.width };
    let left = Rect { width: left_w, ..inner };
    let used = song_column(f, left, app, &t, art);
    let panel = if wide { Rect { x: left.x + left.width + 4, width: inner.width.saturating_sub(left.width + 4), ..inner } } else { below(inner, used + 1) };
    if panel.height >= 3 && panel.width >= 20 {
        let focused = app.focus == Focus::Panel;
        match app.panel {
            Panel::Lyrics => lyrics(f, panel, app, &t),
            Panel::Queue => queue(f, panel, app, focused, &t),
            Panel::Devices => devices(f, panel, app, focused, &t),
            Panel::Playing => {}
        }
    }
}

/// Rows under the full player's cover: title, artist, quality, a blank, seek, a blank, transport, where it
/// plays, volume.
const SONG_BELOW: u16 = 9;

/// The song in the full player's left column: returns the rows it took.
fn song_column(f: &mut Frame, area: Rect, app: &mut App, t: &Theme, art: Option<&mut Art>) -> u16 {
    let Some(song) = app.song.clone() else {
        text(f, area, tr("Nothing playing · esc goes back"), t.dim());
        return 1;
    };
    let info: Vec<String> = app.slots.info_of(&song.id).iter().flat_map(|g| g.lines.iter().map(|l| crate::text::info_line(&g.name, l))).collect();
    let status = app.slots.status.clone();
    let below = SONG_BELOW + (info.len() + status.len()) as u16;
    let cover_rows = if app.images && art.is_some() { area.height.saturating_sub(below).min(area.width / 2).min(22) } else { 0 };
    let mut y = area.y;
    if cover_rows >= 6 {
        cover(f, Rect { x: area.x, y, width: cover_rows * 2, height: cover_rows }, art, song.cover_art.as_deref());
        y += cover_rows + 1;
    }
    let w = area.width;
    let row = |y: u16| Rect { y, height: 1, ..area };
    // The title with the seal at the right end.
    let sealed = app.rules.stars && nori_core::song_starrable(&song.id);
    text(f, Rect { width: w.saturating_sub(if sealed { 4 } else { 0 }), ..row(y) }, &song.title, bold().fg(t.ink));
    if sealed {
        let liked = app.starred(Starrable::Song, &song.key(), song.starred);
        let r = Rect { x: area.x + w - 2, width: 2, ..row(y) };
        let flash = liked && app.flash.is_some_and(|(b, _)| b == Button::StarSong);
        put(f, Paragraph::new(seal(liked, flash, Style::default().fg(t.ink), t)), r);
        app.hits.push((Rect { x: r.x - 1, width: 3, ..r }, Hit::Button(Button::StarSong)));
    }
    y += 1;
    let by = [song.artist.as_str(), crate::text::album(&song.album, song.album_id.as_deref())].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    text(f, row(y), &by, Style::default().fg(t.ink));
    y += 1;
    if let Some(q) = crate::text::quality(&song) {
        text(f, row(y), &q, t.dim());
        y += 1;
    }
    for l in &info {
        text(f, row(y), l, t.dim());
        y += 1;
    }
    y += 1;
    let time = 5;
    let track_w = w.saturating_sub(2 * (time + 1)).min(60);
    let x = area.x;
    seek_line(f, app, t, [Rect { x, width: time, ..row(y) }, Rect { x: x + time + 1, width: track_w, ..row(y) }, Rect { x: x + time + 2 + track_w, width: time, ..row(y) }]);
    y += 2;
    let buttons = offered_buttons(app);
    let step = 6;
    let span = step * buttons.len().saturating_sub(1) as u16 + 1;
    let x0 = area.x + (time + 1 + track_w.min(w) / 2).saturating_sub(span / 2);
    for (i, b) in buttons.iter().enumerate() {
        transport_button(f, app, t, *b, Rect { x: x0 + i as u16 * step, width: 1, ..row(y) });
    }
    y += 2;
    output_line(f, row(y), app, t);
    y += 1;
    for l in &status {
        text(f, row(y), l, t.dim());
        y += 1;
    }
    volume_line(f, Rect { width: 16.min(w), ..row(y) }, app, t);
    y += 2;
    // The mix being heard or planned, where there is room.
    let lines = mix_lines(app, w as usize, t);
    let room = (area.y + area.height).saturating_sub(y);
    let n = (lines.len() as u16).min(room);
    if n > 0 {
        put(f, Paragraph::new(lines), Rect { y, height: n, ..area });
        y += n;
    }
    y - area.y
}

/// The full player's panels by name, the open one in the accent: the devices only while other devices can
/// play; on the right, the way back.
fn panel_tabs(f: &mut Frame, app: &mut App, t: &Theme, r: Rect) {
    let mut x = r.x;
    for which in PANELS.iter().filter(|p| **p != Panel::Devices || app.devices.shown()) {
        let name = match which {
            Panel::Playing => tr("Playing"),
            Panel::Queue => tr("Queue"),
            Panel::Lyrics => tr("Lyrics"),
            Panel::Devices => tr("Devices"),
        };
        let w = name.width() as u16;
        if x + w > r.x + r.width {
            break;
        }
        let at = Rect { x, width: w, ..r };
        put(f, Paragraph::new(Span::styled(name, if *which == app.panel { t.current() } else { t.dim() })), at);
        app.hits.push((at, Hit::Button(Button::Panel(*which))));
        x += w + 2;
    }
    let back = crate::text::back();
    let w = back.width() as u16;
    if x + w + 2 <= r.x + r.width {
        let at = Rect { x: r.x + r.width - w, width: w, ..r };
        put(f, Paragraph::new(Span::styled(back, t.dim())), at);
        app.hits.push((at, Hit::Button(Button::Full)));
    }
}

/// Where the music plays: another device by name, in bold ink, or this computer's output.
fn output_line(f: &mut Frame, r: Rect, app: &mut App, t: &Theme) {
    let (name, lit) = match &app.devices.active {
        Some((_, name)) => (crate::text::playing_on(name), true),
        // Headphones a plugin controls by their own name, with their battery.
        None => match app.devices.output_device() {
            Some(d) => (crate::text::headphones_line(d), false),
            None => (crate::text::output_name(&app.devices.output), false),
        },
    };
    text(f, r, &name, if lit { bold().fg(t.ink) } else { t.dim() });
    if app.devices.shown() {
        app.hits.push((Rect { width: (name.width() as u16).min(r.width), ..r }, Hit::Button(Button::Panel(Panel::Devices))));
    }
}

/// The volume: its word and a bar the mouse sets.
fn volume_line(f: &mut Frame, r: Rect, app: &mut App, t: &Theme) {
    let word = crate::text::volume();
    let w = word.width() as u16 + 1;
    text(f, Rect { width: w, ..r }, word, t.dim());
    let track = Rect { x: r.x + w, width: r.width.saturating_sub(w), ..r };
    track_bar(f, track, app.volume, nori_engine::MixMarks::NONE, t);
    app.volume_rect = track;
    app.hits.push((track, Hit::Volume));
}

// ---- the song playing ----

/// The seal: not liked the symbol in quiet ink, liked the symbol on the accent (`flash`: the one frame of
/// the stamp, inverted). Two cells wide.
/// The seal, `idle` while the song or page is not a favorite: the ink of the row it sits in.
pub fn seal(liked: bool, flash: bool, idle: Style, t: &Theme) -> Span<'static> {
    let style = if liked { t.liked() } else { idle };
    let style = if flash { style.add_modifier(Modifier::REVERSED) } else { style };
    Span::styled("好", style)
}

/// The song playing, along the bottom on the raised paper: play or pause, the song, shuffle and repeat
/// while on and the seal; under them its clock, where it plays and the volume. A click on the song opens
/// the full player.
fn now_playing(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    if area.height == 0 || area.width < 8 {
        return;
    }
    put(f, Block::default().style(t.raised()), area);
    let bar = crate::chrome::now(area);
    // A jam guest's play is its own listening, with or without a song yet.
    if (app.song.is_some() || app.devices.controls.is_some()) && offered_buttons(app).contains(&Button::Toggle) {
        transport_button(f, app, t, Button::Toggle, bar.toggle);
    }
    let song = app.song.clone();
    // Right-aligned on the song's line: what is on, then the seal.
    let mut marks: Vec<(Span<'static>, Button)> = Vec::new();
    if let Some(strip) = app.devices.jam_strip() {
        marks.push((Span::styled(strip, t.current()), Button::Panel(Panel::Devices)));
    }
    if app.queue_shuffled() {
        marks.push((Span::styled(crate::text::shuffle(), t.current()), Button::Shuffle));
    }
    if app.repeat() != nori_core::rules::REPEAT_OFF {
        marks.push((Span::styled(crate::text::repeat_word(app.repeat()), t.current()), Button::Repeat));
    }
    if let Some(s) = song.as_ref().filter(|s| app.rules.stars && nori_core::song_starrable(&s.id)) {
        let liked = app.starred(Starrable::Song, &s.key(), s.starred);
        marks.push((seal(liked, liked && app.flash.is_some_and(|(b, _)| b == Button::StarSong), t.dim(), t), Button::StarSong));
    }
    let taken = |marks: &[(Span, Button)]| marks.iter().map(|(s, _)| s.width() + 3).sum::<usize>().saturating_sub(3);
    // The jam's words, first, give way where they and the rest are too long (a title asked for, a host's name).
    if let (over @ 1.., Some((strip, _))) = (taken(&marks).saturating_sub(bar.marks.width as usize), marks.first_mut()) {
        strip.content = fit(&strip.content, strip.width().saturating_sub(over)).into_owned().into();
    }
    let w = taken(&marks) as u16;
    let at = Rect { x: bar.marks.x + bar.marks.width.saturating_sub(w), width: w.min(bar.marks.width), ..bar.marks };
    buttons(f, &mut app.hits, at, &marks);
    // The song takes what the marks leave.
    let song_r = Rect { width: at.x.saturating_sub(bar.song.x + 2), ..bar.song };
    match &song {
        Some(s) => {
            let by = [s.artist.as_str(), s.album.as_str()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
            let line = Line::from(vec![Span::styled(s.title.clone(), bold().fg(t.ink)), Span::styled(format!("  {by}"), t.dim())]);
            put(f, Paragraph::new(spread(line.spans, Span::raw(""), song_r.width as usize)), song_r);
            app.hits.push((song_r, Hit::Button(Button::Full)));
        }
        // Where it plays while another device holds the music.
        None => {
            let said = app.devices.active.as_ref().map_or_else(|| crate::text::nothing_playing().to_string(), |(_, name)| crate::text::playing_on(name));
            text(f, song_r, &said, t.dim());
        }
    }
    if song.is_none() {
        return;
    }
    if let Some(clock) = bar.clock {
        seek_line(f, app, t, clock);
    }
    if let Some(r) = bar.output {
        output_line(f, r, app, t);
    }
    if let Some(r) = bar.volume {
        volume_line(f, r, app, t);
    }
}

/// The transport buttons the player offers, in order. A jam guest's are those its role offers.
fn offered_buttons(app: &App) -> Vec<Button> {
    let offered = |b: Button| match b {
        Button::Toggle => app.offers(|c| c.play_pause),
        _ => app.offers(|c| c.skip),
    };
    [Button::Previous, Button::Toggle, Button::Next].into_iter().filter(|b| offered(*b)).collect()
}

/// A transport glyph at `r`: bare, reversed for a moment after a press.
fn transport_button(f: &mut Frame, app: &mut App, t: &Theme, b: Button, r: Rect) {
    let playing = app.devices.controls.map_or(app.now.state == State::Playing, |c| c.playing);
    let glyph = match b {
        Button::Previous => "⏮",
        Button::Toggle if app.now.buffering => "⋯",
        Button::Toggle if playing => "⏸",
        Button::Toggle => "▶",
        _ => "⏭",
    };
    let style = Style::default().fg(t.ink).add_modifier(Modifier::BOLD);
    let style = if app.flash.is_some_and(|(p, _)| p == b) { style.add_modifier(Modifier::REVERSED) } else { style };
    let r = Rect { width: glyph.width() as u16, height: 1, ..r };
    put(f, Paragraph::new(Span::styled(glyph, style)), r);
    app.hits.push((Rect { x: r.x.saturating_sub(1), width: r.width + 2, ..r }, Hit::Button(b)));
}

/// The elapsed time, the seek bar and the length in `[a, track, b]`; the bar takes the seek clicks.
fn seek_line(f: &mut Frame, app: &mut App, t: &Theme, at: [Rect; 3]) {
    clock_line(f, app, t, at);
    (app.shown.clock, app.shown.clock_at) = (true, Some(at));
    app.seek_rect = at[1];
    if app.offers(|c| c.seek) && !on_air(app) {
        app.hits.push((at[1], Hit::Seek));
    }
}

/// The seek line `at` alone over the last frame: all [`draw`] shows differently a second of playback on.
pub fn draw_clock(f: &mut Frame, app: &mut App, at: [Rect; 3], now: Instant) {
    app.shown.position_ms = app.now.position(now);
    clock_line(f, app, &app.look, at);
    crate::art::finish_in(f.buffer_mut(), app.colors, at);
}

/// Whether a radio station plays.
fn on_air(app: &App) -> bool {
    app.song.as_ref().is_some_and(|s| nori_core::is_radio(&s.id))
}

/// The time played, the bar and the song's length; a station, which has none, says that it is live.
fn clock_line(f: &mut Frame, app: &App, t: &Theme, [a, track, b]: [Rect; 3]) {
    if on_air(app) {
        return put(f, Paragraph::new(Span::styled(tr("Live"), Style::default().fg(t.accent))).alignment(Alignment::Center), track);
    }
    let len = app.song.as_ref().map_or(0, |s| s.duration as i64 * 1000);
    let pos = match app.drag {
        Some(crate::app::Drag::Seek(share)) => (share * len as f32) as i64,
        _ => app.shown.position_ms.clamp(0, len.max(0)),
    };
    text(f, a, &format!("{:>5}", clock(pos)), t.dim());
    text(f, b, &clock(len), t.dim());
    let marks = nori_engine::MixMarks::of(app.now.mix_in_ms, app.now.mix_out, len);
    track_bar(f, track, if len > 0 { pos as f32 / len as f32 } else { 0.0 }, marks, t);
}

/// A bar of `share` in `r`: heavy in ink up to it, a hairline after, quiet ink over the mixes.
fn track_bar(f: &mut Frame, r: Rect, share: f32, marks: nori_engine::MixMarks, t: &Theme) {
    let cell = |share: f32| ((share.clamp(0.0, 1.0) * r.width as f32).round() as usize).min(r.width as usize);
    let filled = cell(share);
    let into = cell(marks.into).max(filled);
    let out = cell(marks.out).max(into);
    let line = Line::from(vec![
        Span::styled("━".repeat(filled), Style::default().fg(t.ink)),
        Span::styled("─".repeat(into - filled), t.dim()),
        Span::styled("─".repeat(out - into), Style::default().fg(t.hair)),
        Span::styled("─".repeat(r.width as usize - out), t.dim()),
    ]);
    put(f, Paragraph::new(line), r);
}

// ---- the login and what goes on top ----

fn login(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    if app.welcome() {
        welcome(f, area, app, t)
    } else if app.login_choosing() {
        provider_choice(f, area, app, t)
    } else {
        sign_in_form(f, area, app, t)
    }
}

/// The first screen's lines: each kind a profile can be of with what it is, then the plugins offered, quiet.
fn provider_rows(app: &App) -> Vec<(String, Option<&'static str>, bool)> {
    use crate::app::ProviderLine;
    app.provider_lines()
        .into_iter()
        .map(|p| match p {
            ProviderLine::Kind(kind) => (app.provider_words(&kind).name, crate::text::provider_about(&kind), false),
            ProviderLine::Offered { name, .. } => (name, None, true),
            ProviderLine::NewGroup => (tr("New group").into(), Some(tr("Several profiles as one library")), false),
        })
        .collect()
}

/// One of [`provider_rows`] in `w` columns.
fn provider_row((name, about, offered): &(String, Option<&str>, bool), w: usize, t: &Theme) -> Line<'static> {
    let mut spans = vec![Span::styled(fit(name, w).into_owned(), if *offered { t.dim() } else { Style::default().fg(t.ink) })];
    spans.extend(about.map(|a| Span::styled(format!("  {a}"), t.dim())));
    Line::from(spans)
}

/// Why adding the profile failed, in red, or else `keys`.
fn add_line(app: &App, keys: &str, t: &Theme) -> Span<'static> {
    match app.login.flow.failure().map(crate::text::add_failure) {
        Some(e) => Span::styled(format!("  {e}"), Style::default().fg(Color::LightRed)),
        None => Span::styled(format!("  {keys}"), t.dim()),
    }
}

/// The first run's welcome: where the music is, any number of sources picked (their plugins installing),
/// then, with several picked, each one's sign-in; Continue under them.
fn welcome(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    use crate::app::WelcomeLine;
    use nori_core::providers::flow::{WelcomePage, WelcomeService, WelcomeSource};
    let (split, lines) = app.welcome_lines();
    let flow = &app.welcome;
    let signing = flow.page == WelcomePage::SigningIn;
    let words = |source: &WelcomeSource| match source {
        WelcomeSource::Kind { kind: nori_core::settings::ServerKind::Subsonic } if !signing => ("Navidrome".to_string(), Some(tr("Or another OpenSubsonic server"))),
        WelcomeSource::Kind { kind } => (crate::text::provider_of(&app.settings.own.kinds, kind).name, crate::text::provider_about(kind)),
        WelcomeSource::Offered { plugin } => {
            let name = app.settings.own.offers().iter().find(|o| o.id == *plugin).map_or(plugin, |o| &o.name);
            (name.clone(), None)
        }
    };
    let refused: Vec<String> = flow.refused.iter().map(|id| words(&WelcomeSource::Offered { plugin: id.clone() }).0).collect();
    // Reserve room for the disclosure even while the catalog is in flight. Only the
    // source list scrolls, so picking an extra plugin never moves the recovery actions.
    let col = centred(area, 64, if signing { 12 + lines.len() as u16 } else { 21 });
    text(f, row_of(col, 0), if signing { tr("Sign in") } else { tr("Where's your music?") }, bold().fg(t.ink));
    let separate = !signing && col.height >= 17;
    let rows = col.height.saturating_sub(if separate { 13 } else { 10 }) as usize;
    let mut sel = app.login.choice;
    sel.fit(rows, lines.len() + 1);
    let mut y = col.y + 2;
    let groups = if separate {
        [(0..split, tr("Your library")), (split..lines.len(), tr("Plugins"))]
    } else {
        [(0..lines.len(), ""), (0..0, "")]
    };
    for (range, title) in groups {
        let start = range.start.max(sel.top);
        let end = range.end.min(sel.top + rows);
        if start >= end {
            continue;
        }
        let card = Rect { y, height: (end - start) as u16 + 2, ..col };
        let mut block = card_block(t);
        if !title.is_empty() {
            block = block.title(Span::styled(format!(" {title} "), t.dim()));
        }
        put(f, block, card);
        for (n, i) in (start..end).enumerate() {
            let r = Rect { x: col.x + 2, y: y + 1 + n as u16, width: col.width.saturating_sub(4), height: 1 };
            let (name, about, mark, style) = match &lines[i] {
                WelcomeLine::Source(source) => {
                    let (name, about) = words(source);
                    let mark = match (source, &flow.page) {
                        (WelcomeSource::Kind { kind }, WelcomePage::SigningIn) if flow.added.contains(kind) => Span::styled("✓", t.current()),
                        (_, WelcomePage::SigningIn) => Span::styled(crate::text::welcome_connect(), Style::default().fg(t.ink)),
                        (WelcomeSource::Offered { plugin }, WelcomePage::Installing { left }) if left.contains(plugin) => Span::styled("···", t.dim()),
                        _ if flow.picked.contains(source) => Span::styled("●", Style::default().fg(t.accent)),
                        _ => Span::styled("○", Style::default().fg(t.line)),
                    };
                    (name, about, mark, Style::default().fg(t.ink))
                }
                WelcomeLine::Unavailable(service) => {
                    let name = match service {
                        WelcomeService::YouTubeMusic => "YouTube Music",
                        WelcomeService::SoundCloud => "SoundCloud",
                    };
                    (name.into(), None, Span::styled("–", t.dim()), t.dim())
                }
                WelcomeLine::Checking => (tr("Checking sources…").into(), None, Span::default(), t.dim()),
                WelcomeLine::Retry(problem) => (crate::text::repo_problem(*problem).into(), None, Span::styled(tr("Try again"), t.current()), t.dim()),
                WelcomeLine::More { selected } => {
                    let (label, arrow) = if app.more_plugins { (tr("Show less"), "▴") } else { (tr("More plugins"), "▾") };
                    let mark = if *selected > 0 { format!("{selected}  {arrow}") } else { arrow.into() };
                    let style = Style::default().fg(t.ink);
                    (label.into(), None, Span::styled(mark, style), style)
                }
            };
            let mut left = vec![Span::styled(name, style)];
            left.extend(about.map(|a| Span::styled(format!("  {a}"), t.dim())));
            let mut line = spread(left, mark, r.width as usize);
            if i == sel.at {
                let st = t.select(true);
                line.spans.iter_mut().for_each(|s| s.style = s.style.patch(st));
                line = line.style(st);
            }
            put(f, Paragraph::new(line), r);
            app.hits.push((r, Hit::Row(ListRef::Providers, i)));
        }
        y += card.height + 1;
    }
    app.login.choice = sel;
    let mut y = col.bottom().saturating_sub(6);
    if !refused.is_empty() {
        text(f, Rect { x: col.x + 2, y, width: col.width.saturating_sub(2), height: 1 }, &crate::text::welcome_refused(&refused), Style::default().fg(Color::LightRed));
    }
    y += 1;
    if !signing {
        let restore = format!(" {} ", crate::i18n_gen::tr("Restore a backup"));
        let rr = Rect { x: col.x + 1, y, width: restore.width() as u16, height: 1 };
        put(f, Paragraph::new(Span::styled(restore, t.dim())), rr);
        app.hits.push((rr, Hit::Button(Button::WelcomeRestore)));
        let pair = format!(" {} ", crate::text::pair_a_device());
        let pr = Rect { x: rr.x + rr.width + 2, y, width: pair.width() as u16, height: 1 };
        put(f, Paragraph::new(Span::styled(pair, t.dim())), pr);
        app.hits.push((pr, Hit::Button(Button::WelcomePair)));
    }
    if let Some((said, error, _)) = &app.note {
        text(f, Rect { x: col.x + 2, y: y + 1, width: col.width.saturating_sub(2), height: 1 }, said, if *error { Style::default().fg(Color::LightRed) } else { t.dim() });
    }
    let continues = row_of(col, y + 3 - col.y);
    let (words, enabled) = match &flow.page {
        WelcomePage::Installing { .. } => (crate::text::installing(), false),
        WelcomePage::SigningIn => (crate::text::setup_continue(), !flow.added.is_empty()),
        _ => (crate::text::setup_continue(), !flow.picked.is_empty()),
    };
    pill(f, continues, words, enabled, app.login.choice.at == lines.len(), t);
    app.hits.push((continues, Hit::Button(Button::WelcomeContinue)));
    let keys = if signing { crate::text::welcome_sign_in_keys() } else { crate::text::welcome_keys() };
    let line = add_line(app, keys, t);
    // A hint longer than the column runs on past it, as far as the screen goes.
    let width = (line.width() as u16).max(continues.width).min(area.right().saturating_sub(continues.x));
    put(f, Paragraph::new(line), Rect { width, ..row_of(continues, 1) });
}

/// The first screen when adding another profile: what it plays from, those not on yet quieter, then the
/// saved profiles.
fn provider_choice(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    let shown = nori_core::settings::library_profiles(app.settings.own.kinds.profile_roles(app.prefs.servers.clone()));
    let servers = shown.len() as u16;
    let lines = provider_rows(app);
    let rows = (lines.len() as u16).min(area.height.saturating_sub(10));
    let r = centred(area, 64, 9 + rows + servers);
    let title = format!(" nori · {} ", crate::text::provider_choose());
    let inner = popup(f, r, Span::styled(title, bold().fg(t.ink)), t);
    let bottom = inner.y + inner.height;
    let mut y = inner.y + 1;
    let height = rows.min(bottom.saturating_sub(y));
    let msg = add_line(app, crate::text::provider_saved_keys(), t);
    let App { login, hits, .. } = app;
    let choosing = !login.on_list;
    list(f, Rect { x: inner.x + 2, y, width: inner.width.saturating_sub(4), height }, &mut login.choice, lines.len(), ListRef::Providers, hits, t, choosing, &|i, w| provider_row(&lines[i], w, t));
    y += height + 1;
    let plugins = format!(" {} › ", crate::text::plugins());
    let pr = Rect { x: inner.x + 2, y, width: plugins.width() as u16, height: 1 };
    put(f, Paragraph::new(Span::styled(plugins, t.dim())), pr);
    hits.push((pr, Hit::Button(Button::LoginPlugins)));
    y += 2;
    put(f, Paragraph::new(msg).wrap(ratatui::widgets::Wrap { trim: false }), Rect { x: inner.x, y, width: inner.width, height: 2.min(bottom.saturating_sub(y)) });
    y += 2;
    if servers > 0 && y + 1 < bottom {
        text(f, Rect { x: inner.x + 2, y, width: inner.width.saturating_sub(2), height: 1 }, tr("Or use a saved server"), bold().fg(t.ink));
        y += 1;
        let area = Rect { x: inner.x + 2, y, width: inner.width.saturating_sub(4), height: servers.min(bottom - y) };
        let names: Vec<String> = shown.iter().map(|s| format!("{}  {}", nori_core::settings::label(&s.name, &s.url), s.user)).collect();
        let focused = login.on_list;
        list(f, area, &mut login.sel, names.len(), ListRef::Profiles, hits, t, focused, &|i, w| Line::from(fit(&names[i], w).into_owned()));
    }
}

// ---- the first run's questions ----

/// The first run's page shown, over the app opening under it: a bar with Back, the steps and Skip, then
/// the question with a preview of the answer chosen, its answers and Continue, or the look.
fn setup(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    let Some(s) = app.setup.clone() else { return };
    let step = s.step();
    let look = matches!(step, nori_core::setup::SetupStep::Look | nori_core::setup::SetupStep::Pair);
    let rows = app.setup_rows();
    // After the update that made devices pair, the page says why.
    let (title, why) = if s.update { crate::text::moved_notice() } else { (crate::text::setup_step(step), "") };
    let why = wrap(why, area.width.saturating_sub(4).min(64) as usize);
    let answers = nori_core::setup::setup_answers(step);
    // The online lookups' rows: each section's title, its rows and a line after, then Continue.
    let height = match (look, rows.is_empty()) {
        (true, _) if step == nori_core::setup::SetupStep::Pair => 9 + why.len() as u16 + u16::from(s.update) + rows.iter().map(|s| s.rows.len() as u16 + 2).sum::<u16>(),
        (true, _) => 17,
        (false, false) => 7 + rows.iter().map(|s| s.rows.len() as u16 + 2).sum::<u16>(),
        (false, true) => 14 + 3 * answers.len() as u16,
    };
    let col = centred(Rect { x: area.x + 2, width: area.width.saturating_sub(4), ..area }, 64, height);
    // The bar: Back while there is a page before, the steps as dots (the one shown a pill in the accent), Skip.
    if s.at > 0 {
        let back = format!("‹ {}", crate::text::setup_back());
        let br = Rect { width: back.width() as u16, ..row_of(col, 0) };
        put(f, Paragraph::new(Span::styled(back, t.dim())), br);
        app.hits.push((br, Hit::Button(Button::SetupBack)));
    }
    let dots: Vec<Span> = (0..if s.update { 0 } else { s.steps.len() }).flat_map(|i| [Span::styled(if i == s.at { "━━" } else { "•" }, Style::default().fg(if i == s.at { t.accent } else { t.line })), Span::raw(" ")]).collect();
    put(f, Paragraph::new(Line::from(dots)).alignment(Alignment::Center), row_of(col, 0));
    if !look && !s.update {
        let skip = crate::text::setup_skip();
        let width = (skip.width() as u16).min(col.width);
        let sr = Rect { x: col.x + col.width - width, width, ..row_of(col, 0) };
        put(f, Paragraph::new(Span::styled(skip, t.dim())), sr);
        app.hits.push((sr, Hit::Button(Button::SetupSkip)));
    }
    text(f, row_of(col, 2), title, bold().fg(t.ink));
    for (i, line) in why.iter().enumerate().filter(|_| s.update) {
        text(f, row_of(col, 4 + i as u16), line, t.dim());
    }
    let body = below(col, if s.update { 5 + why.len() as u16 } else { 4 });
    if !rows.is_empty() {
        rows_page(f, body, app, &s, &rows, t);
    } else {
        let chosen = s.answered(step);
        let preview = Rect { height: 5, ..body };
        put(f, card_block(t), preview);
        if step == nori_core::setup::SetupStep::Listening {
            listening_preview(f, Rect { x: preview.x + 2, y: preview.y + 2, width: preview.width.saturating_sub(4), height: 2 }, chosen, t);
        }
        let list = Rect { y: preview.y + 6, height: 3 * answers.len() as u16 + 1, ..body };
        put(f, card_block(t), list);
        for (i, a) in answers.iter().enumerate() {
            let row = Rect { x: list.x + 1, y: list.y + 1 + 3 * i as u16, width: list.width.saturating_sub(2), height: 2 };
            if s.line == i {
                f.buffer_mut().set_style(row.intersection(area), t.select(true));
            }
            let (name, about) = crate::text::setup_answer(*a);
            text(f, Rect { x: row.x + 1, width: row.width.saturating_sub(5), ..row }, name, bold().fg(t.ink));
            text(f, Rect { x: row.x + 1, y: row.y + 1, width: row.width.saturating_sub(2), height: 1 }, about, t.dim());
            if chosen == Some(*a) {
                text(f, Rect { x: row.x + row.width - 3, width: 1, ..row }, "✓", t.current());
            }
            if i + 1 < answers.len() {
                let hair = format!("├{}┤", "─".repeat(row.width as usize));
                text(f, Rect { x: list.x, y: row.y + 2, width: list.width, height: 1 }, &hair, Style::default().fg(t.hair));
            }
            app.hits.push((row, Hit::Row(ListRef::Setup, i)));
        }
        let continues = row_of(col, height - 3);
        pill(f, continues, crate::text::setup_continue(), chosen.is_some(), s.line == answers.len(), t);
        app.hits.push((continues, Hit::Button(Button::SetupContinue)));
    }
    text(f, row_of(col, height - 1), &format!("  {}", crate::text::setup_keys(!rows.is_empty(), s.at > 0)), t.dim());
}

/// A grouped card's outline on the raised surface.
fn card_block(t: &Theme) -> Block<'static> {
    Block::default().borders(Borders::ALL).border_type(BorderType::Rounded).border_style(Style::default().fg(t.hair)).style(t.raised())
}

/// A prominent pill across `r`: the page's paper on the ink; quiet while it can't be used; marked while it
/// has the keys.
fn pill(f: &mut Frame, r: Rect, words: &str, enabled: bool, keys: bool, t: &Theme) {
    let words = if keys { format!("› {words} ‹") } else { words.to_string() };
    let style = match (enabled, t.painted) {
        (true, true) => Style::default().bg(t.ink).fg(t.page).add_modifier(Modifier::BOLD),
        (true, false) => Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
        (false, _) => t.raised().patch(t.dim()),
    };
    put(f, Paragraph::new(Span::styled(words, style)).alignment(Alignment::Center).style(style), r);
}

/// What the listening answer chosen does to four albums, by name: apart with a clean cut with no mixing
/// (and before an answer), each fading in over the one before with AutoMix, drawn close with the DJ,
/// their names' ends fading into each other over the beat.
fn listening_preview(f: &mut Frame, r: Rect, chosen: Option<nori_core::setup::SetupAnswer>, t: &Theme) {
    use nori_core::setup::SetupAnswer as A;
    let names = crate::text::SETUP_ALBUMS;
    // The widest a name is drawn: the longest are cut so the four fit with the widest cut between them.
    let room = (r.width as usize).saturating_sub(9);
    let longest = names.iter().map(|n| n.width()).max().unwrap_or(0);
    let wide = (1..=longest).rev().find(|w| names.iter().map(|n| n.width().min(*w)).sum::<usize>() <= room).unwrap_or(1);
    let ink = |share: f32| Style::default().fg(t.lit(share));
    let shades = |shades: &[(&'static str, f32)]| -> Vec<Span<'static>> { shades.iter().map(|(c, share)| Span::styled(*c, ink(*share))).collect() };
    let (between, edge) = match chosen {
        Some(A::AutoMix) => (shades(&[("░", 0.4), ("▒", 0.6), ("▓", 0.8)]), 0),
        Some(A::AutoMixDj) => (shades(&[("▒", 0.5), ("▓", 0.7)]), 3),
        _ => (vec![Span::styled(" │ ", Style::default().fg(t.line))], 0),
    };
    let mut spans = Vec::new();
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            spans.extend(between.iter().cloned());
        }
        // The first and last `edge` letters fade in from the one before and out into the next.
        let name = fit(name, wide);
        let n = name.chars().count();
        spans.extend(name.chars().enumerate().map(|(j, c)| {
            let fading_in = if i > 0 && j < edge { (j + 1) as f32 / (edge + 1) as f32 } else { 1.0 };
            let fading_out = if i + 1 < names.len() && n - j <= edge { (n - j) as f32 / (edge + 1) as f32 } else { 1.0 };
            Span::styled(c.to_string(), ink(fading_in.min(fading_out)))
        }));
    }
    let line = Line::from(spans);
    let w = (line.width() as u16).min(r.width);
    let group = Rect { x: r.x + (r.width - w) / 2, width: w, height: 1, ..r };
    put(f, Paragraph::new(line), group);
    if chosen == Some(A::AutoMixDj) {
        put(f, Paragraph::new(Span::styled("╵ ".repeat(w as usize / 2), ink(0.32))), Rect { y: group.y + 1, ..group });
    }
}

/// A page of Settings' own sections as Settings draws them, each change taken at once: the online
/// lookups, then Continue; or the look's season and appearance, then Start listening.
fn rows_page(f: &mut Frame, area: Rect, app: &mut App, s: &crate::app::Setup, sections: &[crate::settings_view::Section], t: &Theme) {
    let mut y = area.y;
    let mut at = 0;
    for section in sections {
        put(f, Paragraph::new(setting_line(&SLine::Title(&section.title), None, area.width as usize, t)), Rect { y, height: 1, ..area });
        y += 1;
        for row in &section.rows {
            let r = Rect { y, height: 1, ..area };
            let mut line = setting_line(&SLine::Row(row), None, r.width as usize, t);
            if s.line == at {
                let st = t.select(true);
                line.spans.iter_mut().for_each(|s| s.style = s.style.patch(st));
                line = line.style(st);
            }
            put(f, Paragraph::new(line), r);
            app.hits.push((r, Hit::Row(ListRef::Setup, at)));
            (y, at) = (y + 1, at + 1);
        }
        y += 1;
    }
    for (i, (words, button)) in app.setup_ends().into_iter().enumerate() {
        let end = Rect { y: y + 2 * i as u16, height: 1, ..area };
        let enabled = button != Button::WelcomePair || app.prefs.sync;
        pill(f, end, words, enabled, s.line == at + i, t);
        app.hits.push((end, Hit::Button(button)));
    }
}

/// The chosen kind's page: its form, or with an account and nothing to fill, two ways on.
fn sign_in_form(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    let lines = app.login_lines();
    // Advanced settings' fields, each with its part of the form.
    let advanced: Vec<(nori_core::providers::FormField, nori_core::providers::FieldGroup)> = nori_core::providers::form_sections(&app.login_fields())
        .into_iter()
        .filter(|s| s.advanced)
        .flat_map(|s| s.fields.into_iter().map(move |f| (f, s.group)))
        .collect();
    let mut part = None;
    let info = app.login_info();
    let account = app.login_account();
    let name = info.as_ref().map_or(String::new(), |i| app.provider_words(&i.kind).name);
    let guest = LoginLine::Field(nori_core::providers::FormField::JamPassword);
    let warning = if lines.contains(&guest) {
        wrap(crate::text::jam_guest_warning(), area.width.min(64).saturating_sub(8) as usize)
    } else {
        Vec::new()
    };
    let notice_rows = warning.len() as u16;
    let h = 12 + 2 * lines.len() as u16 + notice_rows;
    let r = centred(area, 64, h);
    let l = &app.login;
    // A saved profile's form is called by the profile, and saves.
    let title = match &l.editing {
        Some(_) if !l.typed.name.trim().is_empty() => l.typed.name.trim().to_string(),
        _ => name.clone(),
    };
    let inner = popup(f, r, Span::styled(format!(" {title} "), bold().fg(t.ink)), t);
    let l = &app.login;
    let bottom = inner.y + inner.height;
    let mut y = inner.y + 1;
    let about = match info.as_ref().map(|i| &i.kind) {
        Some(nori_core::settings::ServerKind::Plugin { id }) => app.settings.own.plugins.iter().find(|c| c.id == *id).and_then(|c| c.about.as_deref()).unwrap_or(crate::text::from_a_plugin()),
        Some(nori_core::settings::ServerKind::Jellyfin) => tr("Music on your Jellyfin server"),
        _ => tr("Navidrome, octo-fiesta or any Subsonic server"),
    };
    text(f, Rect { x: inner.x + 2, y, width: inner.width.saturating_sub(4), height: 1 }, about, t.dim());
    y += 2;
    // Keep both guest fields and the warning in view when the terminal is short.
    let rows = if warning.is_empty() { lines.len() } else { (inner.height.saturating_sub(8 + notice_rows) / 2).max(1) as usize };
    let focus = lines.iter().position(|&at| at == l.focus).unwrap_or_default();
    let first = focus.saturating_sub(rows / 2).min(lines.len().saturating_sub(rows));
    for &at in lines.iter().skip(first).take(rows) {
        if y >= bottom {
            break;
        }
        let focused = l.focus == at;
        let label = if focused { t.current() } else { t.dim() };
        let line = match at {
            LoginLine::Field(what) => {
                // Advanced settings' lines stand in from their head, each part named in the row above its
                // first; every value starts in one column.
                let group = advanced.iter().find(|(f, _)| *f == what).map(|&(_, g)| g);
                if let Some(g) = group.filter(|g| part != Some(*g)) {
                    part = group;
                    let head = Rect { x: inner.x + 4, y: y - 1, width: inner.width.saturating_sub(6), height: 1 };
                    text(f, head, &crate::text::form_group(g).to_uppercase(), t.dim());
                }
                let label = match group {
                    Some(_) => Span::styled(format!("    {:<24}", crate::text::login_label(what)), label),
                    None => Span::styled(format!("  {:<26}", crate::text::login_label(what)), label),
                };
                let mut line = vec![label];
                let ink = Style::default().fg(t.ink);
                match crate::app::login_option(what) {
                    LoginOption::Text { hidden: true } => line.push(Span::styled("•".repeat(l.text(what).map_or(0, |t| t.chars().count())), ink)),
                    LoginOption::Text { .. } | LoginOption::Lines => line.push(Span::styled(l.text(what).map_or(String::new(), |t| t.replace('\n', " ⏎ ")), ink)),
                    LoginOption::Switch => {
                        let on = l.switch(what) == Some(true);
                        line.push(Span::styled(crate::text::on_off(on), if on { Style::default().fg(t.on) } else { t.dim() }));
                    }
                    LoginOption::Entry => {
                        let set = match what {
                            nori_core::providers::FormField::Proxy => nori_core::proxy::proxy_address(l.typed.proxy.clone()),
                            _ if l.typed.client_cert.is_empty() => String::new(),
                            _ => crate::text::cert_set().into(),
                        };
                        line.push(if set.is_empty() { Span::styled(crate::text::proxy_none(), t.dim()) } else { Span::styled(set, ink) });
                        line.push(Span::styled(" ›", t.dim()));
                    }
                }
                if focused && matches!(crate::app::login_option(what), LoginOption::Text { .. } | LoginOption::Lines) {
                    line.push(Span::styled("▏", ink));
                }
                Line::from(line)
            }
            LoginLine::Advanced => Line::from(Span::styled(format!("  {} {}", crate::text::advanced(), if l.advanced { "▾" } else { "▸" }), label)),
        };
        let row = Rect { x: inner.x, y, width: inner.width, height: 1 };
        put(f, Paragraph::new(line), row);
        app.hits.push((row, Hit::LoginLine(at)));
        y += 2;
        if at == guest {
            for note in &warning {
                if y >= bottom { break; }
                text(f, Rect { x: inner.x + 4, y: y - 1, width: inner.width.saturating_sub(6), height: 1 }, note, t.dim());
                y += 1;
            }
        }
    }
    let sign_in = format!(" {} ", crate::text::provider_sign_in(&name));
    let (connecting, connect, save) = (format!(" {} ", tr("Connecting…")), format!(" {} ", tr("Connect")), format!(" {} ", crate::text::save()));
    let button = if l.flow.busy() { connecting.as_str() } else if account { sign_in.as_str() } else if l.editing.is_some() { save.as_str() } else { connect.as_str() };
    let br = Rect { x: inner.x + if account { 2 } else { 18 }, y, width: button.width() as u16, height: 1 };
    put(f, Paragraph::new(Span::styled(button, t.select(true))), br);
    app.hits.push((br, Hit::Button(if account { Button::LoginSignIn } else { Button::Connect })));
    if account {
        let guest = format!(" {} ", crate::text::continue_as_guest());
        let gr = Rect { x: br.x + br.width + 2, y, width: guest.width() as u16, height: 1 };
        put(f, Paragraph::new(Span::styled(guest, t.dim())), gr);
        app.hits.push((gr, Hit::Button(Button::LoginGuest)));
    }
    y += 2;
    let msg: Vec<Line> = match l.flow.failure().map(crate::text::add_failure) {
        Some(e) => vec![Line::from(Span::styled(e.to_string(), Style::default().fg(Color::LightRed)))],
        None => {
            let keys = match l.focus {
                _ if account => crate::text::account_keys(),
                LoginLine::Field(what) => crate::text::login_keys(what, l.editing.is_some()),
                LoginLine::Advanced if l.editing.is_some() => crate::text::advanced_edit_keys(),
                LoginLine::Advanced => crate::text::advanced_keys(),
            };
            // What the line's name doesn't say, before its keys.
            let hint = match l.focus {
                LoginLine::Field(nori_core::providers::FormField::Address | nori_core::providers::FormField::User | nori_core::providers::FormField::Password)
                    if l.typed.kind == nori_core::settings::ServerKind::Jellyfin => tr("Leave user and password blank for Quick Connect."),
                LoginLine::Field(what) if !account => crate::text::login_hint(what),
                _ => "",
            };
            [hint, keys].into_iter().filter(|l| !l.is_empty()).map(|l| Line::from(Span::styled(l, t.dim()))).collect()
        }
    };
    let room = Rect { x: inner.x + 2, y, width: inner.width.saturating_sub(4), height: 3.min(bottom.saturating_sub(y)) };
    put(f, Paragraph::new(msg).wrap(ratatui::widgets::Wrap { trim: true }), room);
}

/// The Pair a device sheet: the two sides as tabs where this computer has profiles to give, then this
/// computer's code (the QR code, its three words, how long it works, its link), the devices waiting
/// nearby and the pasted link, or the question on the device with the profiles; the keys at its foot.
fn pair_sheet(f: &mut Frame, area: Rect, hits: &mut Vec<(Rect, Hit)>, sync: &crate::pairing::SyncShown, sheet: &Overlay, t: &Theme) {
    use crate::pairing::{stage, Stage};
        use nori_core::sync::PairSide as Role;
    let Overlay::Pair { role, text: typed, at, keep, shown } = sheet else { return };
    let (role, at, keep) = (*role, *at, *keep);
    let now = stage(role, &sync.pairing, shown.as_ref());
    let ink = Style::default().fg(t.ink);
    let red = Style::default().fg(Color::LightRed);
    let qr = match &now {
        Stage::Code { link, .. } => nori_core::remote::qr_code(link.clone()).as_ref().map(qr_lines).unwrap_or_default(),
        _ => Vec::new(),
    };
    let qr_w = qr.first().map_or(0, |l| l.width() as u16);
    let w = (qr_w + 6).max(72).min(area.width);
    let iw = w.saturating_sub(4).max(1) as usize;
    let fits = qr_w + 4 <= area.width && qr.len() as u16 + 17 <= area.height;
    let mut lines: Vec<Line> = Vec::new();
    let said = |lines: &mut Vec<Line>, words: &str, style: Style| lines.extend(wrap(words, iw).into_iter().map(|l| Line::from(Span::styled(l, style))));
    let tabs = !matches!(now, Stage::Confirm { .. } | Stage::Join { .. } | Stage::Merge { .. } | Stage::Asked(_) | Stage::Merging);
    if tabs {
        lines.push(Line::from(""));
    }
    let keys = match &now {
        Stage::Confirm { question, words, leaves, asks_keep } => {
            lines.push(Line::from(Span::styled(question.clone(), bold().fg(t.ink))));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(words.clone(), bold().fg(t.accent))).alignment(Alignment::Center));
            said(&mut lines, crate::text::check_words(), t.dim());
            lines.push(Line::from(""));
            if let Some(l) = leaves {
                said(&mut lines, l, ink);
                lines.push(Line::from(""));
            }
            if *asks_keep {
                let mark = if keep { "[✓] " } else { "[ ] " };
                lines.push(Line::from(vec![Span::styled(mark, if keep { t.current() } else { t.dim() }), Span::styled(crate::text::keep_copy(), ink)]));
                said(&mut lines, &format!("    {}", crate::text::keep_copy_detail()), t.dim());
                lines.push(Line::from(""));
            }
            crate::text::pair_confirm_keys()
        }
        Stage::Join { question, words } | Stage::Merge { question, words } => {
            lines.push(Line::from(Span::styled(question.clone(), bold().fg(t.ink))));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(words.clone(), bold().fg(t.accent))).alignment(Alignment::Center));
            said(&mut lines, crate::text::check_words(), t.dim());
            lines.push(Line::from(""));
            if matches!(now, Stage::Merge { .. }) {
                said(&mut lines, crate::text::merge_groups_detail(), ink);
                crate::text::pair_merge_keys()
            } else {
                crate::text::pair_join_keys()
            }
        }
        Stage::Merging => {
            said(&mut lines, crate::text::merging_groups(), t.dim());
            lines.push(Line::from(""));
            crate::text::pair_merging_keys()
        }
        Stage::Asked(waiting) => {
            said(&mut lines, waiting, t.dim());
            lines.push(Line::from(""));
            crate::text::pair_waiting_keys()
        }
        Stage::Code { link, short, note } => {
            if fits {
                lines.extend(qr.into_iter().map(|l| l.alignment(Alignment::Center)));
            } else if short.is_none() {
                lines.push(Line::from(Span::styled(crate::text::pair_room(), t.dim())).alignment(Alignment::Center));
            }
            lines.push(Line::from(""));
            // The code to type, spaced out to read across a room: on a terminal it is the easy way in.
            if let Some(short) = short {
                let spaced: String = short.chars().map(|c| if c == '-' { "  ".to_string() } else { format!("{c} ") }).collect();
                lines.push(Line::from(Span::styled(spaced.trim_end().to_string(), bold().fg(t.accent))).alignment(Alignment::Center));
                lines.push(Line::from(""));
            }
            if let Some(n) = note {
                lines.push(Line::from(Span::styled(n.clone(), red)).alignment(Alignment::Center));
            }
            let valid = if short.is_some() { crate::text::code_type() } else { crate::text::code_valid() };
            said(&mut lines, valid, t.dim());
            lines.push(Line::from(""));
            said(&mut lines, link, t.dim());
            lines.push(Line::from(""));
            crate::text::pair_code_keys()
        }
        Stage::Stopped(why) => {
            said(&mut lines, why, red);
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(format!(" {} ", crate::text::new_code()), t.select(true))));
            lines.push(Line::from(""));
            crate::text::pair_stopped_keys()
        }
        Stage::Waiting if role == Role::Show => {
            lines.push(Line::from(Span::styled(crate::text::pair_reaching_server(), t.dim())));
            lines.push(Line::from(""));
            crate::text::pair_waiting_keys()
        }
        Stage::Taking(_) | Stage::Waiting => {
            if !sync.nearby.is_empty() {
                lines.push(Line::from(Span::styled(crate::text::waiting_nearby().to_uppercase(), t.dim())));
                for (i, d) in sync.nearby.iter().enumerate() {
                    let picked = i == at.min(sync.nearby.len() - 1) && typed.trim().is_empty();
                    lines.push(Line::from(vec![Span::styled(if picked { " › " } else { "   " }, t.current()), Span::styled(d.name.clone(), ink)]));
                }
                lines.push(Line::from(""));
            }
            lines.push(Line::from(Span::styled(crate::text::pairing_link().to_uppercase(), t.dim())));
            let end: String = typed.chars().rev().take(iw.saturating_sub(1)).collect::<Vec<_>>().into_iter().rev().collect();
            lines.push(Line::from(Span::styled(format!("{end}▏"), ink)));
            lines.push(Line::from(""));
            match &now {
                Stage::Taking(Some(why)) => said(&mut lines, why, red),
                Stage::Waiting => said(&mut lines, crate::text::pair_reaching_server(), t.dim()),
                _ => {}
            }
            lines.push(Line::from(""));
            crate::text::pair_take_keys()
        }
        Stage::Done => "",
    };
    if role == Role::Show && !sync.paired && matches!(now, Stage::Code { .. } | Stage::Stopped(_) | Stage::Waiting) {
        said(&mut lines, crate::text::pair_own_server_key(), t.dim());
    }
    said(&mut lines, keys, t.dim());
    let r = centred(area, w, lines.len() as u16 + 3);
    let inner = popup(f, r, Span::styled(crate::text::pair_title(), bold().fg(t.ink)), t);
    let body = Rect { x: inner.x + 1, y: inner.y + 1, width: inner.width.saturating_sub(2), height: inner.height.saturating_sub(1) };
    put(f, Paragraph::new(lines), body);
    if tabs {
        let mut x = body.x;
        for (side, words) in [(Role::Take, crate::text::paste_link()), (Role::Show, crate::text::show_code())] {
            let label = format!(" {words} ");
            let tab = Rect { x, y: body.y, width: (label.width() as u16).min(body.width), height: 1 };
            put(f, Paragraph::new(Span::styled(label.clone(), if side == role { t.select(true) } else { t.dim() })), tab);
            hits.push((tab, Hit::Button(Button::PairRole(side))));
            x += label.width() as u16 + 2;
        }
    }
}

/// Light modules around the code, so a camera finds its edges on a dark terminal.
const QR_QUIET: usize = 2;

/// A QR code in half blocks: each cell two modules, one above the other, black on white whatever the
/// terminal's colours, in a light quiet zone.
fn qr_lines(code: &nori_core::remote::QrCode) -> Vec<Line<'static>> {
    let size = code.size as usize;
    let n = size + 2 * QR_QUIET;
    let dark = |x: usize, y: usize| {
        let (x, y) = (x.wrapping_sub(QR_QUIET), y.wrapping_sub(QR_QUIET));
        x < size && y < size && code.dark[y * size + x]
    };
    let colour = |d: bool| if d { Color::Rgb(0, 0, 0) } else { Color::Rgb(255, 255, 255) };
    (0..n.div_ceil(2)).map(|r| Line::from((0..n).map(|x| Span::styled("▀", Style::default().fg(colour(dark(x, 2 * r))).bg(colour(dark(x, 2 * r + 1))))).collect::<Vec<_>>())).collect()
}

fn overlay(f: &mut Frame, area: Rect, app: &mut App, t: &Theme) {
    if let Some(work) = app.download_location_work {
        let title = tr("Download location");
        let said = match work {
            crate::app::DownloadLocationWork::Applying { move_existing: true } => tr("Moving downloads…"),
            _ => tr("Loading…"),
        };
        let r = centred(area, title.width().max(said.width()) as u16 + 4, 3);
        let inner = popup(f, r, Span::styled(format!(" {title} "), bold().fg(t.ink)), t);
        text(f, inner, &format!(" {said}"), t.dim());
        return;
    }
    let missing = app.page_missing();
    let App { overlay, hits, devices, settings, login, view, note, .. } = app;
    let kinds = &*settings.own.kinds;
    let Some(o) = overlay else { return };
    match o {
        Overlay::Help { scroll } => {
            let r = centred(area, 88, area.height.saturating_sub(4));
            let inner = popup(f, r, Span::styled(format!(" {} ", tr("Keys · any key closes")), bold().fg(t.ink)), t);
            let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
            let mut lines = Vec::new();
            for scope in Scope::ALL {
                lines.push(Line::from(Span::styled(tr(scope.title()), bold().fg(t.ink))));
                for b in BINDINGS.iter().filter(|b| b.scope == scope && !b.label.is_empty()) {
                    lines.push(Line::from(vec![Span::styled(format!("  {:<22}", b.label), Style::default().fg(t.ink)), Span::styled(tr(b.help), t.dim())]));
                }
                lines.push(Line::from(""));
            }
            lines.push(Line::from(Span::styled(tr("The mouse: click the tabs, rows and words; click or drag the seek bar and the volume; the wheel scrolls."), t.dim())));
            *scroll = (*scroll).min(lines.len().saturating_sub(inner.height as usize));
            put(f, Paragraph::new(lines).scroll((*scroll as u16, 0)), inner);
            hits.push((r, Hit::List(ListRef::Help)));
        }
        Overlay::Picker { title, options, sel, target } => {
            let visible = crate::app::picker_visible_options(options, target);
            let note = match target {
                Target::Device => Some(output_note()),
                Target::ConfirmDownloadLocation { parent: Some(_), .. } => Some(tr("Other apps can see these files. nori manages them and deletes them when you remove the downloads.")),
                // The keys a saved profile answers to, where there are any.
                Target::SoundProfile if options.iter().any(|(_, v)| v.starts_with(crate::app::SOUND_PROFILE)) => Some(tr("enter load  d delete")),
                _ => None,
            };
            let search_bar = match &*target {
                Target::Playlist { query, searching, .. } => Some((query.as_str(), *searching)),
                crate::app::Target::FilterValue { query, searching, .. } | crate::app::Target::Plugin { query, searching, .. } if nori_core::browse::filter_search_offered(options.len() as u32) => {
                    Some((query.as_str(), *searching))
                }
                _ => None,
            };
            let opts: Vec<String> = visible.iter().map(|(label, value)| match &*target {
                Target::Device if value == &settings.own.device => format!("✓ {label}"),
                Target::Device => format!("  {label}"),
                Target::Playlist { query, .. } if value.is_empty() && !query.trim().is_empty() => format!("{label} “{}”", query.trim()),
                _ => label.clone(),
            }).collect();
            let widest = options.iter().map(|o| o.0.width()).max().unwrap_or(10).max(title.width()).max(crate::text::filter_values().width() + 4);
            let w = widest.max(opts.last().map_or(0, |o| o.width())).min(area.width as usize) as u16 + 8;
            // A long note gets a wide sheet; a short one fits on a line of its own.
            let w = match (&*target, note) {
                (Target::ConfirmDownloadLocation { .. } | Target::Device, _) => w.max(64),
                (_, Some(note)) => w.max(note.width() as u16 + 4),
                _ => w,
            }
            .min(area.width);
            let rows = visible.len().max(1) as u16;
            // Let the warning use the outer margins on short terminals.
            let max_h = if matches!(target, Target::ConfirmDownloadLocation { parent: Some(_), .. }) {
                area.height
            } else {
                area.height.saturating_sub(4)
            };
            let note_width = w.saturating_sub(4) as usize;
            let mut note_rows = note.map(|note| wrap(note, note_width)).unwrap_or_default();
            if matches!(target, Target::ConfirmDownloadLocation { has_downloads: true, .. }) {
                note_rows.extend(wrap(tr("This includes all profiles. Downloads in progress will move once they finish."), note_width));
            }
            let shown_rows = (note_rows.len() as u16).min(max_h.saturating_sub(rows + 3));
            let extra = if search_bar.is_some() { 2 } else { shown_rows + u16::from(shown_rows > 0) };
            let h = (rows + 2 + extra).min(max_h);
            let r = centred(area, w, h);
            let inner = popup(f, r, Span::styled(format!(" {title} "), bold().fg(t.ink)), t);
            let list_area = if let Some((query, searching)) = search_bar {
                let line = if searching {
                    Line::from(vec![Span::styled(" / ", Style::default().fg(t.accent)), Span::styled(format!("{query}_"), Style::default().fg(t.ink))])
                } else if !query.is_empty() {
                    Line::from(vec![Span::styled(" / ", t.dim()), Span::styled(query, Style::default().fg(t.ink))])
                } else {
                    Line::from(Span::styled(format!(" / {}", crate::text::filter_values()), t.dim()))
                };
                put(f, Paragraph::new(line), row_of(inner, 0));
                below(inner, 2)
            } else if shown_rows > 0 {
                for (i, line) in note_rows.iter().take(shown_rows as usize).enumerate() {
                    text(f, row_of(inner, i as u16), &format!(" {line}"), t.dim());
                }
                below(inner, extra)
            } else {
                inner
            };
            hits.push((list_area, Hit::List(ListRef::Picker)));
            if visible.is_empty() {
                put(f, Paragraph::new(Line::from(Span::styled(format!(" {}", tr("Nothing matches")), t.dim()))), row_of(list_area, 0));
            } else {
                list(f, list_area, sel, opts.len(), ListRef::Picker, hits, t, true, &|i, w| {
                    let line = Line::from(fit(&format!(" {}", opts[i]), w).into_owned());
                    if matches!(target, Target::Sources(_)) && visible[i].1.is_empty() { line.style(t.dim()) } else { line }
                });
            }
        }
        // Drawn in the devices' place.
        Overlay::DevicePage { .. } => {}
        Overlay::JamSettings => {
            let r = centred(area, 64, 10);
            let inner = popup(f, r, Span::raw(crate::text::jam_settings()), t);
            let mut lines: Vec<Line> = devices.jam.as_ref().map_or_else(Vec::new, |j| crate::text::room_settings(j.along, devices.remote_songs_offered.then_some(j.remote_songs), j.ask_first, j.nearby, j.auto_accept).into_iter().map(Line::from).collect());
            lines.push(Line::from(""));
            lines.push(Line::from(crate::text::jam_settings_back()));
            put(f, Paragraph::new(lines), inner);
        }
        // The seal in its season's accent, as a stamp, and the thanks under it.
        Overlay::Thanks { season } => {
            let accent = nori_look::theme::palette(Some(*season), 1, 1, false, app.dark, false).accent;
            let ink = Style::default().bg(crate::art::argb(accent)).fg(t.page).add_modifier(Modifier::BOLD);
            let kanji = KANJI[*season as usize];
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled("        ", ink)),
                Line::from(Span::styled(format!("   {kanji}   "), ink)),
                Line::from(Span::styled("        ", ink)),
                Line::from(""),
                Line::from(Span::styled(crate::text::support_thanks(), bold().fg(t.ink))),
            ];
            let r = centred(area, 24, lines.len() as u16 + 3);
            let inner = popup(f, r, Span::raw(""), t);
            put(f, Paragraph::new(lines).alignment(Alignment::Center), inner);
        }
        Overlay::Share(d) => {
            let w = 64.min(area.width);
            let lasts = crate::text::share_lasts_choice(d.lasts());
            let mut lines = vec![
                Line::from(Span::styled(d.title.clone(), bold().fg(t.ink))),
                Line::from(Span::styled(d.line.clone(), t.dim())),
                Line::from(""),
                Line::from(vec![Span::styled(format!("{}  ", crate::text::share_lasts()), t.dim()), Span::styled(format!("‹ {lasts} ›"), Style::default().fg(t.ink))]),
                Line::from(vec![Span::styled(if d.downloads { "[x] " } else { "[ ] " }, Style::default().fg(t.ink)), Span::styled(crate::text::share_downloads(), Style::default().fg(t.ink))]),
                Line::from(vec![
                    Span::styled(if d.in_nori { "[x] " } else { "[ ] " }, Style::default().fg(t.ink)),
                    Span::styled(crate::text::share_in_nori(), Style::default().fg(t.ink)),
                ]),
                Line::from(""),
            ];
            lines.push(Line::from(Span::styled(if d.busy { tr("Making the link…") } else { crate::text::share_keys() }, t.dim())));
            let r = centred(area, w, lines.len() as u16 + 3);
            let inner = popup(f, r, Span::styled(format!(" {} ", crate::text::share_title()), bold().fg(t.ink)), t);
            put(f, Paragraph::new(lines), Rect { x: inner.x + 1, y: inner.y + 1, width: inner.width.saturating_sub(2), height: inner.height.saturating_sub(1) });
        }
        Overlay::ShareLink { link } => {
            let code = nori_core::remote::qr_code(link.clone());
            let qr = code.as_ref().map(qr_lines).unwrap_or_default();
            let qr_w = qr.first().map_or(0, |l| l.width() as u16);
            let fits = qr_w + 4 <= area.width && qr.len() as u16 + 7 <= area.height;
            let w = (qr_w.max(link.width() as u16) + 6).min(area.width);
            let mut lines: Vec<Line> = Vec::new();
            if fits {
                lines.extend(qr);
                lines.push(Line::from(""));
            }
            lines.extend(wrap(link, w.saturating_sub(4) as usize).into_iter().map(|l| Line::from(Span::styled(l, Style::default().fg(t.ink)))));
            lines.push(Line::from(Span::styled(crate::text::share_link_keys(), t.dim())));
            let r = centred(area, w, lines.len() as u16 + 4);
            let inner = popup(f, r, Span::styled(format!(" {} ", crate::text::share_title()), bold().fg(t.ink)), t);
            put(f, Paragraph::new(lines).alignment(Alignment::Center), Rect { y: inner.y + 1, height: inner.height.saturating_sub(1), ..inner });
        }
        Overlay::Invite { link } => {
            let code = nori_core::remote::qr_code(link.clone());
            let qr = code.as_ref().map(qr_lines).unwrap_or_default();
            let qr_w = qr.first().map_or(0, |l| l.width() as u16);
            let fits = qr_w + 4 <= area.width && qr.len() as u16 + 8 <= area.height;
            let w = (qr_w.max(link.width() as u16) + 6).min(area.width);
            let link_lines = wrap(link, w.saturating_sub(4) as usize);
            let mut lines: Vec<Line> = Vec::new();
            if fits {
                lines.extend(qr);
                lines.push(Line::from(""));
            } else {
                lines.push(Line::from(Span::styled(crate::text::invite_room(), t.dim())));
            }
            lines.push(Line::from(Span::styled(crate::text::invite_how(), t.dim())));
            lines.push(Line::from(crate::text::jam_settings_key()));
            lines.extend(link_lines.into_iter().map(|l| Line::from(Span::styled(l, Style::default().fg(t.ink)))));
            let r = centred(area, w, lines.len() as u16 + 4);
            let inner = popup(f, r, Span::styled(crate::text::invite_title(), bold().fg(t.ink)), t);
            put(f, Paragraph::new(lines).alignment(Alignment::Center), Rect { y: inner.y + 1, height: inner.height.saturating_sub(1), ..inner });
        }
        Overlay::Pair { .. } => pair_sheet(f, area, hits, &settings.own.sync, o, t),
        Overlay::PlaylistEditor { name, picture, choosing, .. } => {
            let r = centred(area, 72.min(area.width), if picture.is_some() { 7 } else { 5 });
            let inner = popup(f, r, Span::styled(format!(" {} ", crate::text::edit_playlist()), bold().fg(t.ink)), t);
            let mut lines = Vec::new();
            for (i, (label, value)) in [(tr("Playlist name"), Some(name)), (tr("Picture file"), picture.as_mut())].into_iter().enumerate() {
                let Some(value) = value else { continue };
                let active = *choosing == (i == 1);
                let cursor = if active { "▏" } else { "" };
                lines.push(Line::from(vec![Span::styled(format!(" {label:<16}"), if active { t.current() } else { t.dim() }), Span::raw(format!("{value}{cursor}"))]));
                lines.push(Line::default());
            }
            let hint = if picture.is_some() { tr("tab next field · enter save · esc cancel") } else { tr("enter keeps, esc drops") };
            lines.push(Line::from(Span::styled(format!(" {hint}"), t.dim())));
            put(f, Paragraph::new(lines), inner);
        }
        Overlay::Proxy(d) => {
            let w = 64.min(area.width);
            let mut lines: Vec<Line> = Vec::new();
            for (i, label) in PROXY_FIELDS.iter().enumerate() {
                let focused = d.focus == i;
                let value = if i == 2 { "•".repeat(d.fields[i].chars().count()) } else { d.fields[i].clone() };
                let cursor = if focused { "▏" } else { "" };
                let hint = if i == 0 && d.fields[0].is_empty() { crate::text::PROXY_HINT } else { "" };
                lines.push(Line::from(vec![
                    Span::styled(format!(" {:<16}", tr(label)), if focused { t.current() } else { t.dim() }),
                    Span::styled(format!("{value}{cursor}"), Style::default().fg(t.ink)),
                    Span::styled(hint, t.dim()),
                ]));
                lines.push(Line::from(""));
            }
            lines.push(match d.error {
                Some(e) => Line::from(Span::styled(format!(" {}", crate::text::proxy_error(e)), Style::default().fg(Color::LightRed))),
                None => Line::from(Span::styled(format!(" {}", if login.typed.proxy.is_some() { crate::text::proxy_keys_set() } else { crate::text::proxy_keys() }), t.dim())),
            });
            let r = centred(area, w, lines.len() as u16 + 3);
            let inner = popup(f, r, Span::styled(format!(" {} ", crate::text::proxy()), bold().fg(t.ink)), t);
            put(f, Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), Rect { x: inner.x + 1, y: inner.y + 1, width: inner.width.saturating_sub(2), height: inner.height.saturating_sub(1) });
        }
        Overlay::Cert(d) => {
            let w = 64.min(area.width);
            let mut lines: Vec<Line> = Vec::new();
            // The end of a long path, where typing goes.
            let room = (w as usize).saturating_sub(21);
            for (i, label) in CERT_FIELDS.iter().enumerate() {
                let focused = d.focus == i;
                let value = match i {
                    0 => d.fields[0].chars().rev().take(room).collect::<Vec<_>>().into_iter().rev().collect(),
                    _ => "•".repeat(d.fields[i].chars().count()),
                };
                let cursor = if focused { "▏" } else { "" };
                lines.push(Line::from(vec![Span::styled(format!(" {:<16}", tr(label)), if focused { t.current() } else { t.dim() }), Span::styled(format!("{value}{cursor}"), Style::default().fg(t.ink))]));
                lines.push(Line::from(""));
            }
            lines.push(match d.error {
                Some(e) => Line::from(Span::styled(format!(" {}", crate::text::cert_wrong(e)), Style::default().fg(Color::LightRed))),
                None if d.busy => Line::from(Span::styled(format!(" {}", tr("Reading…")), t.dim())),
                None => Line::from(Span::styled(format!(" {}", if login.typed.client_cert.is_empty() { crate::text::proxy_keys() } else { crate::text::proxy_keys_set() }), t.dim())),
            });
            let r = centred(area, w, lines.len() as u16 + 3);
            let inner = popup(f, r, Span::styled(format!(" {} ", crate::text::login_label(nori_core::providers::FormField::ClientCert)), bold().fg(t.ink)), t);
            put(f, Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), Rect { x: inner.x + 1, y: inner.y + 1, width: inner.width.saturating_sub(2), height: inner.height.saturating_sub(1) });
        }
        Overlay::AddRepo { text: typed, problem, busy } => {
            let w = 72.min(area.width);
            let iw = w.saturating_sub(4).max(1) as usize;
            let mut lines: Vec<Line> = wrap(crate::text::trust_repo(), iw).into_iter().map(|l| Line::from(Span::styled(l, t.dim()))).collect();
            lines.push(Line::from(""));
            // The end of a long address, where typing goes; the hint while nothing is typed.
            let shown: String = typed.chars().rev().take(iw.saturating_sub(1)).collect::<Vec<_>>().into_iter().rev().collect();
            lines.push(match typed.is_empty() {
                true => Line::from(vec![Span::styled("▏", Style::default().fg(t.ink)), Span::styled(crate::text::REPO_HINT, t.dim())]),
                false => Line::from(Span::styled(format!("{shown}▏"), Style::default().fg(t.ink))),
            });
            lines.push(Line::from(""));
            lines.push(match (problem, *busy) {
                (_, true) => Line::from(Span::styled(crate::text::looking(), t.dim())),
                (Some(p), false) => Line::from(Span::styled(crate::text::repo_problem(*p), Style::default().fg(Color::LightRed))),
                (None, false) => Line::from(""),
            });
            let r = centred(area, w, lines.len() as u16 + 3);
            let inner = popup(f, r, Span::styled(crate::text::add_repo_title(), bold().fg(t.ink)), t);
            put(f, Paragraph::new(lines), Rect { x: inner.x + 1, y: inner.y + 1, width: inner.width.saturating_sub(2), height: inner.height.saturating_sub(1) });
        }
        Overlay::Join { text: typed, at, error, busy } => {
            let w = 72.min(area.width);
            // The jams shown nearby, at the top for one key; ↑ ↓ pick while nothing is typed.
            let jams = &app.settings.own.sync.jams;
            let mut nearby: Vec<Line> = Vec::new();
            if !jams.is_empty() {
                nearby.push(Line::from(Span::styled(crate::text::jams_nearby().to_uppercase(), t.dim())));
                for (i, j) in jams.iter().enumerate() {
                    let picked = i == (*at).min(jams.len() - 1) && typed.trim().is_empty();
                    let style = if picked { bold().fg(t.ink) } else { Style::default().fg(t.ink) };
                    nearby.push(Line::from(Span::styled(format!("{} {}", if picked { "›" } else { " " }, crate::text::nearby_jam(&j.host)), style)));
                }
                nearby.push(Line::from(""));
            }
            let r = centred(area, w, 7 + nearby.len() as u16);
            let inner = popup(f, r, Span::styled(crate::text::join_title(), bold().fg(t.ink)), t);
            let iw = inner.width.saturating_sub(2) as usize;
            // The end of a long link, where typing goes.
            let shown: String = typed.chars().rev().take(iw.saturating_sub(1)).collect::<Vec<_>>().into_iter().rev().collect();
            let (said, style) = match (error, *busy) {
                (Some(e), _) => (e.clone(), Style::default().fg(Color::LightRed)),
                (None, true) => (crate::text::joining().to_string(), t.dim()),
                (None, false) => (String::new(), t.dim()),
            };
            let mut lines = nearby;
            lines.extend([
                Line::from(Span::styled(crate::text::join_how(), t.dim())),
                Line::from(Span::styled(format!("{shown}▏"), Style::default().fg(t.ink))),
                Line::from(""),
                Line::from(Span::styled(said, style)),
            ]);
            put(f, Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner });
        }
        Overlay::Account { kind, ways, user, pasting, text: typed, flow, no_window } => {
            let why = match flow.shown {
                nori_core::providers::flow::SignInShown::Offered { why } => why,
                _ => SignInWhy::Asked,
            };
            let ended = why == SignInWhy::Ended;
            let busy = flow.busy();
            let w = 76.min(area.width);
            let iw = w.saturating_sub(4).max(1) as usize;
            let name = crate::text::provider_of(kinds, kind).name;
            let title = if user.is_empty() { format!(" {} ", crate::text::provider_sign_in(&name)) } else { format!(" {name} ") };
            let mut said: Vec<(String, Style)> = Vec::new();
            if !user.is_empty() && !*pasting {
                said.push((tr("Signed in as {user}").replace("{user}", user), Style::default().fg(t.ink)));
                said.push((crate::text::signed_in_keys().into(), t.dim()));
            } else if let nori_core::providers::flow::SignInShown::Code { code, expired } = &flow.shown {
                match code {
                    None => said.push((crate::text::code_asking().into(), t.dim())),
                    Some(c) => {
                        let how = if *kind == nori_core::settings::ServerKind::Jellyfin { tr("In Jellyfin, open Quick Connect and enter this code.").into() } else { crate::text::code_how(&name) };
                        said.push((how, Style::default().fg(t.ink)));
                        said.push((c.url.clone(), Style::default().fg(t.ink)));
                        said.push((c.code.clone(), bold().fg(t.ink)));
                        said.push(((if *expired { crate::text::code_expired() } else { crate::text::code_waiting() }).into(), t.dim()));
                    }
                }
                let keys = if !flow.checks_code() { crate::text::code_again_keys() } else if code.is_some() { crate::text::code_keys() } else { tr("esc close") };
                said.push((keys.into(), t.dim()));
            } else if *pasting {
                said.push((crate::text::paste_steps(&name), Style::default().fg(t.ink)));
                said.push((crate::text::paste_guide(&nori_core::providers::paste_guide()), t.dim()));
                said.push((crate::text::paste_keys().into(), t.dim()));
                if let Some(url) = crate::app::sign_in_page(ways, flow) {
                    said.push((url.into(), Style::default().fg(t.ink)));
                    said.push((crate::text::paste_link_keys().into(), t.dim()));
                }
                // Cookies are a secret: their length shows, not them.
                let dots = "•".repeat(typed.chars().count().min(iw.saturating_sub(1)));
                said.push((format!("{dots}▏"), Style::default().fg(t.ink)));
            } else {
                let line = match why {
                    _ if busy => crate::text::signing_in().into(),
                    SignInWhy::Ended => crate::text::signed_out_again(&name),
                    _ if *kind == nori_core::settings::ServerKind::Jellyfin => tr("Sign in to see your own Home, your library and your likes.").into(),
                    SignInWhy::Blocked => crate::text::account_needed(&name),
                    SignInWhy::Asked => crate::text::sign_in_why().into(),
                };
                said.push((line, Style::default().fg(t.ink)));
                let code = ways.first() == Some(&nori_core::providers::SignIn::Code);
                let keys = match (code, ended) {
                    (true, _) if ways.as_slice() == [nori_core::providers::SignIn::Code] => tr("enter new code · esc close"),
                    (true, true) => crate::text::sign_in_code_keys_ended(),
                    (true, false) => crate::text::sign_in_code_keys(),
                    (false, true) => crate::text::sign_in_keys_ended(),
                    (false, false) => crate::text::sign_in_keys(),
                };
                said.push((keys.into(), t.dim()));
            }
            let error = match (no_window, &flow.attempt) {
                (Some(why), _) => Some(crate::text::no_sign_in_window(*why).to_string()),
                (None, nori_core::providers::flow::SignInAttempt::Failed { result }) => Some(crate::text::sign_in(&name, result)),
                _ => None,
            };
            if let Some(e) = error {
                said.push((e, Style::default().fg(Color::LightRed)));
            }
            if let Some((message, error, _)) = note.as_ref().filter(|_| *view == View::Login) {
                said.push((message.clone(), if *error { Style::default().fg(Color::LightRed) } else { t.dim() }));
            }
            // An entry is a paragraph; its own lines stay together.
            let rows: usize = said.iter().flat_map(|(l, _)| l.split('\n')).map(|l| l.chars().count().div_ceil(iw).max(1)).sum::<usize>() + said.len() - 1;
            let r = centred(area, w, rows as u16 + 3);
            let inner = popup(f, r, Span::styled(title, bold().fg(t.ink)), t);
            let mut lines = Vec::new();
            for (i, (l, style)) in said.into_iter().enumerate() {
                if i > 0 {
                    lines.push(Line::from(""));
                }
                lines.extend(l.split('\n').map(|l| Line::from(Span::styled(l.to_string(), style))));
            }
            put(f, Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), Rect { x: inner.x + 1, y: inner.y + 1, width: inner.width.saturating_sub(2), height: inner.height.saturating_sub(1) });
        }
        Overlay::Menu { title, lines, sel, .. } => {
            use crate::menu::MenuLine;
            let words: Vec<(String, Style)> = lines
                .iter()
                .map(|l| match l {
                    MenuLine::Heading(h) => (h.clone(), bold().fg(t.ink)),
                    MenuLine::More => (format!(" {}", crate::text::more()), t.dim()),
                    MenuLine::Act(a) => (format!(" {}", crate::text::menu_act(a, missing)), Style::default().fg(t.ink)),
                })
                .collect();
            let w = words.iter().map(|(s, _)| s.width()).max().unwrap_or(10).max(title.width() + 2) as u16 + 6;
            let r = centred(area, w, (words.len() as u16 + 2).min(area.height.saturating_sub(2)));
            let inner = popup(f, r, Span::styled(format!(" {} ", fit(title, w.saturating_sub(4) as usize)), bold().fg(t.ink)), t);
            hits.push((r, Hit::List(ListRef::Menu)));
            let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
            list(f, inner, sel, words.len(), ListRef::Menu, hits, t, true, &|i, w| Line::from(Span::styled(fit(&words[i].0, w).into_owned(), words[i].1)));
        }
        Overlay::NewPlaylist { text: typed, .. } => {
            let r = centred(area, 60, 3);
            let inner = popup(f, r, Span::styled(format!(" {} · {} ", crate::text::new_playlist(), tr("enter makes it, esc drops")), bold().fg(t.ink)), t);
            put(f, Paragraph::new(format!(" {typed}▏")), inner);
        }
        Overlay::Input { title, text: typed, secret, target } => {
            let w = 60.min(area.width);
            let how: Vec<String> = match target {
                Target::GroupName => wrap(crate::text::new_group_how(), w.saturating_sub(4).max(1) as usize),
                Target::DeviceName { .. } => wrap(crate::text::rename_device_note(), w.saturating_sub(4).max(1) as usize),
                Target::AuthKey { .. } | Target::OwnServerKey(_) => vec![crate::text::auth_key_placeholder().to_string()],
                _ => Vec::new(),
            };
            let r = centred(area, w, 3 + how.len() as u16 + u16::from(!how.is_empty()));
            let inner = popup(f, r, Span::styled(format!(" {title} · {} ", tr("enter keeps, esc drops")), bold().fg(t.ink)), t);
            let shown = if *secret { "•".repeat(typed.chars().count()) } else { typed.clone() };
            let mut lines = vec![Line::from(format!(" {shown}▏"))];
            // The name it goes by while the field is empty.
            if let Target::DeviceName { own, .. } = target {
                if typed.is_empty() {
                    lines[0].push_span(Span::styled(own.clone(), t.dim()));
                }
            }
            if !how.is_empty() {
                lines.push(Line::default());
                lines.extend(how.into_iter().map(|l| Line::from(Span::styled(format!(" {l}"), t.dim()))));
            }
            put(f, Paragraph::new(lines), inner);
        }
        Overlay::Confirm { title, lines: said, yes, link, scroll, other, .. } => {
            let keys = crate::text::confirm_keys(yes, other.as_ref().map(|o| o.0.as_str()));
            let w = (keys.width() + 4).max(64).min(area.width as usize) as u16;
            let iw = w.saturating_sub(4).max(1) as usize;
            let mut lines = Vec::new();
            let mut add = |text: &str, style: Style| lines.extend(text.split('\n').flat_map(|l| wrap(l, iw)).map(|row| Line::from(Span::styled(row, style))));
            for (i, l) in said.iter().enumerate() {
                add(l, if i == 0 { Style::default().fg(t.ink) } else { t.dim() });
                add("", t.dim());
            }
            if let Some(page) = link {
                add(page, t.dim());
                add("", t.dim());
                add(crate::text::scrobbler_link_keys(), t.dim());
            }
            let rows = lines.len();
            let hints: Vec<_> = wrap(&keys, iw).into_iter().map(|row| Line::from(Span::styled(row, t.dim()))).collect();
            let footer = hints.len() as u16;
            let r = centred(area, w, rows as u16 + 2 + footer);
            let inner = popup(f, r, Span::styled(format!(" {title} "), bold().fg(t.ink)), t);
            // Keep both choices and Cancel visible while the message scrolls.
            let room = inner.height.saturating_sub(footer) as usize;
            // As far as a paragraph scrolls.
            *scroll = (*scroll).min(rows.saturating_sub(room)).min(u16::MAX as usize);
            let text = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), height: room as u16, ..inner };
            put(f, Paragraph::new(lines).scroll((*scroll as u16, 0)), text);
            put(f, Paragraph::new(hints), Rect { y: text.y + text.height, height: footer.min(inner.height), ..text });
        }
    }
}
