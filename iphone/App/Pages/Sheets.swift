import PhotosUI
import SwiftUI

/// A song as its menu names it: `index` of the kept list `list`.
struct SongPick {
    let song: Item
    let list: UInt64
    let index: Int
    var player = false
}

/// What a share sheet makes a link of; `make` takes how long it lasts, whether it lets people download, and
/// whether it opens in nori, and blocks.
struct Sharing {
    let title: String
    let line: String
    let cover: String
    let make: (Int32, Int32, Int32) -> Result<String, BridgeFailure>
}

/// A sheet over a page.
enum PageSheet: Identifiable {
    case song(SongPick)
    case collection(Item)
    case playlists(list: UInt64, index: Int)
    case share(Sharing)
    /// What is known of a song or an album, a label and its value a row; with the song's place, what plugins add.
    case details([(String, String)], SongPick?)
    case sleep
    /// The timing of a song's lyrics, by its key.
    case lyrics(String)
    case editPlaylist([String: Any])

    var id: String {
        switch self {
        case .song(let p): return "song \(p.list) \(p.index)"
        case .collection(let i): return "collection \(i.kind) \(i.ref)"
        case .playlists(let l, let i): return "playlists \(l) \(i)"
        case .share(let s): return "share \(s.title)"
        case .details: return "details"
        case .sleep: return "sleep"
        case .lyrics: return "lyrics"
        case .editPlaylist: return "edit"
        }
    }
}

struct SheetView: View {
    let sheet: PageSheet
    var page: PageModel?
    let push: (Route) -> Void

    var body: some View {
        switch sheet {
        case .song(let pick): SongMenu(pick: pick, page: page, push: push)
        case .collection(let item): CollectionMenu(item: item, page: page)
        case .playlists(let list, let index): PlaylistPicker(list: list, index: index)
        case .share(let what): ShareSheet(what: what)
        case .details(let rows, let pick): DetailsSheet(rows: rows, pick: pick)
        case .sleep: SleepSheet()
        case .lyrics(let song): LyricsSheet(song: song)
        case .editPlaylist(let head): PlaylistEditor(playlist: Item(head), picture: head["picture"] as? Bool ?? false)
        }
    }
}

/// The action codes from nori_ios_song_menu. A missing or unfamiliar code never sends a command.
enum SongAction: Int32 {
    case favorite, playNext, enqueue, playlist, removeDownload, stopDownload, download, album, artist, addToLibrary
    case sleep, radio, exclude = 13, share, details, lyrics = 19, original
}

private struct SongMenuItem: Identifiable {
    enum Place: Int { case title, names, glyphs, line }
    let id: Int
    let action: SongAction
    let place: Place
    let more, enabled, named: Bool
    let ref, name: String
    var on: Bool

    init?(_ index: Int, _ row: [String: Any]) {
        guard let code = row["a"] as? Int32, let action = SongAction(rawValue: code),
              let slot = row["place"] as? Int, let place = Place(rawValue: slot) else { return nil }
        (id, self.action, self.place) = (index, action, place)
        more = row["more"] as? Bool == true
        enabled = row["enabled"] as? Bool != false
        named = row["named"] as? Bool == true
        ref = row["id"] as? String ?? ""
        name = row["name"] as? String ?? ""
        on = row["on"] as? Bool ?? true
    }

    var label: (title: String, glyph: [GlyphPart]) {
        switch action {
        case .favorite: on ? (L("Add to favorites"), Iconoir.sealOutline) : (L("Remove from favorites"), Iconoir.seal)
        case .playNext: (L("Play next"), Iconoir.playlistPlay)
        case .enqueue: (L("Add to queue"), Iconoir.playlist)
        case .playlist: (Say.addToPlaylist, Iconoir.plusCircle)
        case .removeDownload: (L("Remove download"), Iconoir.trash)
        case .stopDownload: (L("Stop download"), Iconoir.xmark)
        case .download: (Say.download, Iconoir.download)
        case .album: (L("Go to album"), Iconoir.compactDisc)
        case .artist: (named ? LF("Go to %@", name.isolatedName) : L("Go to artist"), Iconoir.user)
        case .addToLibrary: (L("Add to library"), Iconoir.folderPlus)
        case .sleep: (L("Sleep timer"), Iconoir.halfMoon)
        case .radio: (Say.instantMix, Iconoir.sparks)
        case .exclude: (on ? L("Exclude from mixes") : L("Include in mixes"), Iconoir.prohibition)
        case .share: (L("Share link"), Iconoir.shareIos)
        case .details: (Say.detailsTitle, Iconoir.infoCircle)
        case .lyrics: (L("Lyrics timing"), Iconoir.quoteMessage)
        case .original: (L("Play original"), Iconoir.play)
        }
    }
}

/// The song menu the core lays out (`nori_ios_song_menu`): the song with its seal and details, its names
/// opening their pages, its format with the bare glyphs, then the lines.
struct SongMenu: View {
    let pick: SongPick
    let page: PageModel?
    let push: (Route) -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look
    @State private var items: [SongMenuItem] = []
    @State private var details: [String: Any] = [:]
    @State private var edits: Int32 = 0
    @State private var next: PageSheet?

    private var song: Item { pick.song }
    private var quality: String { details["quality"] as? String ?? "" }
    private func at(_ place: SongMenuItem.Place) -> [SongMenuItem] { items.filter { $0.place == place } }

    var body: some View {
        SheetPage {
            HStack(spacing: 12) {
                Cover(id: song.cover, side: 44)
                VStack(alignment: .leading, spacing: 0) {
                    Text(Say.title(song.title)).type(16, .semibold).tracking(-0.2).lineLimit(1)
                    names
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                HStack(spacing: 0) {
                    ForEach(at(.title)) { item in
                        if item.action == .favorite { Seal(item: song, size: 20, side: 40) } else { bare(item) }
                    }
                }
            }
            .padding(.leading, Space.gutter)
            .padding(.trailing, Space.gutter - 10)
            .padding(.bottom, 8)
            Hairline().padding(.horizontal, 6)
            // A station not playing has neither.
            if !song.station || !quality.isEmpty || items.contains(where: { $0.place == .glyphs }) {
                HStack(spacing: 0) {
                    Text(quality)
                        .type(13).foregroundStyle(look.soft)
                    Spacer(minLength: 8)
                    ForEach(at(.glyphs)) { item in bare(item, quiet: true) }
                }
                .padding(.leading, Space.gutter)
                .padding(.trailing, Space.gutter - 10)
                .frame(minHeight: 40)
            }
            // What is done with the song, then what opens more or switches a state.
            ForEach([false, true], id: \.self) { more in
                let lines = items.filter { $0.place == .line && $0.more == more }
                if !lines.isEmpty {
                    Group {
                        ForEach(lines) { item in
                            let label = item.label
                            SheetRow(title: label.title, glyph: label.glyph) { act(item) }.disabled(!item.enabled)
                        }
                    }
                }
            }
            if edits & NORI_EDIT_REMOVE != 0 || page?.kind == NORI_PAGE_RADIO { Group {
                if edits & NORI_EDIT_REMOVE != 0 { SheetRow(title: L("Remove from playlist"), glyph: Iconoir.xmark, destructive: true, action: removeFromPlaylist) }
                if page?.kind == NORI_PAGE_RADIO { SheetRow(title: Say.deleteNamed(song.title), glyph: Iconoir.trash, destructive: true) { dismiss(); Stations.delete(song, page: page) } }
            } }
            if !song.station { PluginItems(of: PluginItems.song(pick)) { dismiss() } }
        }
        .task {
            let (list, index, starred, player) = (pick.list, Int32(pick.index), Int32(Nori.shared.isFavorite(song) ? 1 : 0), Int32(pick.player ? 1 : 0))
            let d = await offMain { takenValue(nori_ios_song_menu(list, index, starred, player)) as? [String: Any] ?? [:] }
            items = (d["items"] as? [[String: Any]] ?? []).enumerated().compactMap { SongMenuItem($0.offset, $0.element) }
            details = d["details"] as? [String: Any] ?? [:]
            edits = d["edits"] as? Int32 ?? 0
        }
        .sheet(item: $next, onDismiss: { dismiss() }) { SheetView(sheet: $0, page: page, push: push).environment(\.look, look) }
    }

    @ViewBuilder private var names: some View {
        let artists = items.filter { $0.place == .names && $0.action == .artist }
        let album = items.first { $0.place == .names && $0.action == .album }
        if artists.count > 1 {
            HStack(spacing: 4) {
                ForEach(artists) { item in link(item.name + (item.id == artists.last?.id ? "" : ",")) { act(item) } }
            }
        } else { link(song.subtitle, artists.first.map { item in { act(item) } }) }
        if !song.album.isEmpty { link(song.album, album.map { item in { act(item) } }) }
    }

    private func link(_ words: String, _ open: (() -> Void)?) -> some View {
        Button { open?() } label: { Text(words).type(13, open == nil ? .regular : .medium).foregroundStyle(open == nil ? look.soft : look.text).lineLimit(1) }
            .buttonStyle(Pressed()).disabled(open == nil)
    }

    private func bare(_ item: SongMenuItem, quiet: Bool = false) -> some View {
        let label = item.label
        return GlyphButton(glyph: label.glyph, label: label.title, size: 20, side: 40, quiet: quiet) { act(item) }.disabled(!item.enabled)
    }

    private func act(_ item: SongMenuItem) {
        let (list, i) = (pick.list, Int32(pick.index))
        let action = item.action.rawValue
        switch item.action {
        case .favorite: Nori.shared.favorite(song, item.on); dismiss()
        case .playlist: next = .playlists(list: list, index: pick.index)
        case .sleep: next = .sleep
        case .lyrics: next = .lyrics(song.key)
        case .share: next = .share(Sharing(title: song.title, line: song.subtitle, cover: song.cover) { takeAction(nori_ios_song_share(list, i, $0, $1, $2)) })
        case .details: next = .details(Say.detailRows(details), pick)
        case .album:
            dismiss()
            push(.page(PageRef(kind: NORI_PAGE_ALBUM, arg: item.ref, title: song.album, cover: song.cover)))
        case .artist:
            let name = item.name
            dismiss()
            push(.page(PageRef(kind: NORI_PAGE_ARTIST, arg: item.ref, title: name.isEmpty ? song.subtitle : name)))
        case .addToLibrary:
            _ = nori_ios_song_act(list, i, action, 1)
            Nori.shared.say(L("The server is downloading it into your library"))
            dismiss()
        case .radio:
            off({ nori_ios_song_act(list, i, action, 0) }) { n in if n == 0, let words = Say.note(NORI_NOTE_NOTHING_TO_PLAY, 0) { Nori.shared.say(words) } }
            dismiss()
        case .exclude:
            let on = item.on
            off({ nori_ios_song_act(list, i, action, on ? 1 : 0) }) { said in
                guard said == 1 else { return Nori.shared.say(Say.failed) }
                // The menu stays, its line turned to the other way.
                Nori.shared.say(on ? L("Excluded from mixes") : L("Back in mixes"))
                if let at = items.firstIndex(where: { $0.action == .exclude }) { items[at].on = !on }
            }
        case .removeDownload:
            dismiss()
            Downloading.run(2, n: 1) { _ in nori_ios_song_act(list, i, action, 0) < 0 ? .failure(.unavailable) : .success(1) }
        case .playNext, .enqueue, .stopDownload, .download, .original:
            // Play next, add to queue and the other downloads: the library says what it did in a note.
            _ = nori_ios_song_act(list, i, action, 0)
            dismiss()
        }
    }

    private func removeFromPlaylist() {
        let (list, i) = (pick.list, Int32(pick.index))
        dismiss()
        PlaylistEdits.remove(list, i)
    }
}

@MainActor enum PlaylistEdits {
    // Reserve in gesture order, without making later presses wait for a network response.
    private static let preparing = DispatchQueue(label: "nori.playlist.prepare", qos: .userInitiated)

    static func send<T>(_ prepare: @escaping () -> OpaquePointer?, ready: @escaping (Bool) -> Void = { _ in },
                        done: @escaping (Result<T, BridgeFailure>, Bool) -> Void) {
        let profile = Nori.shared.changes.profile
        preparing.async {
            let press = prepare()
            let preview = nori_ios_playlist_preview(press)
            let finish = { (commit: Bool) -> Result<T, BridgeFailure> in
                takeAction(nori_ios_playlist_send(press, commit))
            }
            DispatchQueue.main.async {
                let active = Nori.shared.changes.profile == profile
                if active {
                    ready(preview)
                    if preview { Nori.shared.playlistsChanged() }
                }
                off({ finish(active) }) { answer in
                    guard active, Nori.shared.changes.profile == profile else { return }
                    done(answer, preview)
                    // Re-read confirmed rows with newer presses still applied. This also undoes
                    // a failed edit without restoring an older snapshot over a later gesture.
                    Nori.shared.playlistsChanged()
                }
            }
        }
    }

    static func remove(_ list: UInt64, _ index: Int32) {
        send({ nori_ios_playlist_edit(list, index, NORI_EDIT_REMOVE) }) { (r: Result<Bool, BridgeFailure>, _) in
            if case .failure(let e) = r { Nori.shared.say(Say.failure(e, during: Say.couldNotEditPlaylist)) }
        }
    }
}

@MainActor enum Stations {
    static func delete(_ item: Item, page: PageModel?) {
        guard let page else { return }
        let list = page.list
        Nori.shared.question = .deleting(item.title) {
            off({ takeAction(nori_ios_station_delete(list, Int32(item.index))) }) { (r: Result<Bool, BridgeFailure>) in
                if case .failure(let e) = r { Nori.shared.say(Say.failure(e)) }
                page.reload()
            }
        }
    }
}

/// What to do with a whole album, artist or playlist, held on its card, row or header.
struct CollectionMenu: View {
    let item: Item
    let page: PageModel?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look
    @State private var actions: [String: Any] = [:]
    @State private var read = false
    @State private var next: PageSheet?

    private var kind: Int32 { CollectionMenu.kind(item) }
    static func kind(_ item: Item) -> Int32 {
        ["downloadedAlbum": NORI_PAGE_DOWNLOADED_ALBUM, "downloadedArtist": NORI_PAGE_DOWNLOADED_ARTIST, "downloadedPlaylist": NORI_PAGE_DOWNLOADED_PLAYLIST,
         "album": NORI_PAGE_ALBUM, "artist": NORI_PAGE_ARTIST, "mix": NORI_PAGE_MIX, "folder": NORI_PAGE_FOLDER][item.kind] ?? NORI_PAGE_PLAYLIST
    }
    /// What is downloaded of an album, artist or playlist has none, as it opens from the phone.
    static func offered(_ item: Item) -> Bool { ["album", "artist", "playlist", "mix", "folder"].contains(item.kind) }

    var body: some View {
        let rules = Nori.shared.rules, (kind, ref) = (kind, item.kind == "mix" ? item.id : item.ref), folder = item.kind == "folder"
        SheetPage {
            HStack(spacing: 12) {
                if folder {
                    Glyph(Iconoir.folder, 22).foregroundStyle(look.soft).frame(width: 44, height: 44).background(look[.surfaceVariant], in: RoundedRectangle(cornerRadius: Radius.cover, style: .continuous))
                } else { Cover(id: item.cover.isEmpty ? item.covers.first ?? "" : item.cover, side: 44, round: item.kind == "artist", mark: item.glyph) }
                VStack(alignment: .leading, spacing: 0) {
                    Text(name).type(16, .semibold).tracking(-0.2).lineLimit(1)
                    let line = item.kind == "artist" ? (item.count > 0 ? Say.albums(item.count) : "") : item.kind == "mix" ? "" : item.subtitle
                    if !line.isEmpty { Text(line).type(13).foregroundStyle(look.soft).lineLimit(1) }
                }
            }
            .padding(.horizontal, Space.gutter)
            .padding(.bottom, 8)
            Group {
                if !rules.asks {
                    line(Say.play, Iconoir.play) { nori_ios_play_collection(kind, ref, 0) }
                    if folder { line(Say.shuffle, Iconoir.shuffle) { nori_ios_play_collection(kind, ref, 1) } }
                }
                line(Say.playNext, Iconoir.playlistPlay) { nori_ios_enqueue_collection(kind, ref, 1) }
                line(Say.addToQueue, Iconoir.playlist) { nori_ios_enqueue_collection(kind, ref, 0) }
                if rules.playlists, folder || kind == NORI_PAGE_ALBUM { SheetRow(title: Say.addToPlaylist, glyph: Iconoir.plusCircle) { pick() } }
                if rules.downloads, folder {
                    line(L("Download all"), Iconoir.download) { Downloading.run(0, n: 0) { takeAction(nori_ios_collection_download_act(kind, ref, $0)) } }
                }
            }
            if actions["editable"] as? Bool == true {
                Group {
                    SheetRow(title: Say.editPlaylist, glyph: Iconoir.editPencil) {
                        next = .editPlaylist(["k": "playlist", "id": item.id, "ref": ref, "t": item.title, "c": item.cover, "picture": actions["picture"] as? Bool ?? false])
                    }
                    line(L("Delete"), Iconoir.trash, destructive: true, delete)
                }
            }
            if let of = PluginItems.collection(item) { PluginItems(of: of) { dismiss() } }
        }
        .task {
            guard kind == NORI_PAGE_PLAYLIST else { return }
            let r: Result<[String: Any], BridgeFailure> = await offMain { takeAction(nori_ios_collection_menu(kind, ref)) }
            if case .success(let d) = r { withAnimation(Theme.shared.fade) { actions = d } }
        }
        .sheet(item: $next, onDismiss: { dismiss() }) { SheetView(sheet: $0, page: page, push: { _ in }).environment(\.look, look) }
    }

    private var name: String { item.kind == "mix" ? Say.mix(item.count) : item.kind == "folder" && item.title.isEmpty ? L("Folder") : item.title }

    /// Its songs, read to be added to a playlist.
    private func pick() {
        let (kind, ref) = (kind, item.ref)
        off({ takeAction(nori_ios_collection_menu(kind, ref)) }) { (r: Result<[String: Any], BridgeFailure>) in
            switch r {
            case .success(let d): if let list = (d["album"] as? NSNumber)?.uint64Value { next = .playlists(list: list, index: -1) } else { dismiss(); if let words = Say.note(NORI_NOTE_NOTHING_TO_PLAY, 0) { Nori.shared.say(words) } }
            case .failure(let e): dismiss(); Nori.shared.say(Say.failure(e, during: Say.couldNotLoadSongs))
            }
        }
    }

    private func line(_ words: String, _ glyph: [GlyphPart], destructive: Bool = false, _ run: @escaping () -> Void) -> some View {
        SheetRow(title: words, glyph: glyph, destructive: destructive) { dismiss(); run() }
    }

    private func delete() {
        let ref = item.ref
        Nori.shared.question = .deleting(item.title) {
            PlaylistEdits.send({ nori_ios_playlist_delete(ref) }) { (r: Result<Bool, BridgeFailure>, _) in
                if case .failure(let e) = r { Nori.shared.say(Say.failure(e, during: L("Could not delete the playlist"))) }
            }
        }
    }
}

private final class PlaylistSelection {
    private let handle: OpaquePointer?
    let rows: Result<[[String: Any]], BridgeFailure>

    init(_ list: UInt64, _ index: Int32) {
        var selection: OpaquePointer?
        rows = takeAction(nori_ios_playlist_choices(list, index, &selection))
        handle = selection
    }

    deinit { nori_ios_playlist_selection_free(handle) }

    func add(_ row: Int) -> OpaquePointer? {
        withExtendedLifetime(self) { nori_ios_playlist_add(handle, row) }
    }
}

/// The playlists a song (or every song, for a negative index) can go into.
struct PlaylistPicker: View {
    let list: UInt64
    let index: Int
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look
    @State private var rows: [[String: Any]] = []
    @State private var selection: PlaylistSelection?
    @State private var query = ""
    @State private var failure = ""
    @State private var naming = false
    @State private var name = ""

    var body: some View {
        let names = rows.map { $0["t"] as? String ?? "" }
        let shown = query.isEmpty ? Array(rows.indices) : matches(names)
        SheetPage(title: Say.addToPlaylist) {
            Group {
                HStack(spacing: 0) {
                    Glyph(Iconoir.search, 19).foregroundStyle(look.soft).padding(.leading, Space.groupInset)
                    TextField("", text: $query, prompt: Text(Say.search).foregroundStyle(look.soft)).type(16, most: 24).autocorrectionDisabled().padding(.horizontal, Space.groupInset).accessibilityLabel(Say.search)
                    Button(Say.newPlaylist) { name = query.trimmingCharacters(in: .whitespaces); naming = true }.type(14, .semibold, most: 20).buttonStyle(Pressed()).padding(.trailing, Space.groupInset)
                }
                .frame(minHeight: 52)
            }
            if !failure.isEmpty { Text(failure).type(15).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.top, 12) }
            if selection == nil, failure.isEmpty { LoadingDots().frame(maxWidth: .infinity).padding(.vertical, 16) }
            if !shown.isEmpty { Group {
                ForEach(shown, id: \.self) { i in
                    let p = Item(rows[i])
                    PlaylistChoice(playlist: p, holds: rows[i]["holds"] as? Int ?? 0, asked: rows[i]["asked"] as? Int ?? 0, refused: rows[i]["refused"] as? Bool ?? false) { add(i, p) }
                }
            } }
            if shown.isEmpty, !rows.isEmpty { Text(Say.nothingMatches).type(15).foregroundStyle(look.soft).padding(.horizontal, Space.gutter) }
        }
        .task {
            let (list, i) = (list, Int32(index))
            let picker = await offMain { PlaylistSelection(list, i) }
            switch picker.rows {
            case .success(let found): (rows, selection) = (found, picker)
            case .failure(let e): failure = Say.failure(e)
            }
        }
        .alert(Say.newPlaylist, isPresented: $naming) {
            TextField(Say.name, text: $name)
            Button(Say.cancel, role: .cancel) {}
            Button(Say.create, action: create)
        }
    }

    private func matches(_ names: [String]) -> [Int] {
        takenValue(nori_ios_playlist_matches(Input.array(names.map(Input.text)).owned(), query)) as? [Int] ?? []
    }

    private func add(_ row: Int, _ p: Item) {
        guard let selection else { return }
        dismiss()
        PlaylistEdits.send({ selection.add(row) }) { (r: Result<Bool, BridgeFailure>, _) in
            switch r {
            case .success(let took): Nori.shared.say(took ? Say.addedToPlaylist(p.title) : Say.takesOnlyItsSongs(p.title, on: p.on))
            case .failure(let e): Nori.shared.say(Say.failure(e, during: L("Could not add to the playlist")))
            }
        }
    }

    private func create() {
        let typed = name.trimmingCharacters(in: .whitespaces), (list, i) = (list, Int32(index))
        guard !typed.isEmpty else { return }
        dismiss()
        off({ takeAction(nori_ios_playlist_create(list, i, typed)) }) { (r: Result<Bool, BridgeFailure>) in
            switch r {
            case .success: Nori.shared.say(Say.playlistCreated(typed))
            case .failure(let e): Nori.shared.say(Say.failure(e, during: Say.couldNotCreatePlaylist))
            }
            Nori.shared.playlistsChanged()
        }
    }
}

/// A playlist a song can go into: its cover, its name, and what it has of the songs already.
private struct PlaylistChoice: View {
    let playlist: Item, holds: Int, asked: Int, refused: Bool
    let add: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        // One that takes only its own source's songs says so; a tap says why it took none.
        let full = playlist.disabled && !refused
        Button(action: add) {
            HStack(spacing: Space.groupInset) {
                Cover(id: playlist.cover, side: 40, mark: playlist.glyph).overlay(alignment: .bottomTrailing) { if let mark = playlist.mark { SourceMark(mark: mark) } }
                VStack(alignment: .leading, spacing: 0) {
                    Text(playlist.title).type(16).lineLimit(1)
                    if !line.isEmpty { Text(line).type(13).foregroundStyle(look.soft).lineLimit(1) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if full { Glyph(Iconoir.check, 20) }
            }
            .foregroundStyle(look.text)
            .padding(.horizontal, Space.groupInset).padding(.vertical, 8).frame(minHeight: 52).contentShape(Rectangle())
        }
        .buttonStyle(Pressed())
        .disabled(full)
        ._trait(RowInset.self, Space.groupInset * 2 + 40)
    }

    private var line: String {
        if refused { return LF("Only songs from %@", playlist.on) }
        if holds == 0 { return playlist.songs }
        return holds == asked ? LP("playlist_has_all", asked, "Has it", "Has all %d") : LF("Has %1$lld of %2$lld", holds, asked)
    }
}

/// How long a link lasts, whether it lets people download and opens in nori; then the link.
struct ShareSheet: View {
    let what: Sharing
    @Environment(\.look) private var look
    @Environment(\.dismiss) private var dismiss
    @State private var lasts = 3
    @State private var downloads = false
    @State private var inNori = nori_ios_share_in_nori() != 0
    @State private var link: URL?
    @State private var making = false

    var body: some View {
        SheetPage {
            HStack(spacing: 12) {
                Cover(id: what.cover, side: 44)
                VStack(alignment: .leading, spacing: 0) {
                    Text(what.title).type(16, .semibold).tracking(-0.2).lineLimit(1)
                    if !what.line.isEmpty { Text(what.line).type(13).foregroundStyle(look.soft).lineLimit(1) }
                }
            }
            .padding(.horizontal, Space.gutter).padding(.bottom, 8)
            Hairline().padding(.horizontal, 6)
            GroupLabel(text: L("Link works for"))
            Choices(all: Array(0..<4), words: { Say.shareLastsChoices[$0] }, on: { lasts == $0 }) { lasts = $0 }.padding(.horizontal, Space.gutter)
            Group {
                SwitchRow(title: L("Allow downloads"), on: downloads) { downloads = $0 }
                SwitchRow(title: L("Open in nori"), on: inNori) { inNori = $0 }
            }
            Pill(title: making ? Say.connecting : L("Share link"), glyph: Iconoir.shareIos, wide: true, action: share).disabled(making).padding(.horizontal, Space.gutter).padding(.top, 14)
        }
        // The link made, the sheet has done its work: it goes with the system's own.
        .sheet(item: $link, onDismiss: { dismiss() }) { ActivityView(items: [$0]).presentationDetents([.medium, .large]) }
    }

    private func share() {
        making = true
        let make = what.make, (l, d, n) = (Int32(lasts), Int32(downloads ? 1 : 0), Int32(inNori ? 1 : 0))
        off({ make(l, d, n) }) { result in
            making = false
            switch result {
            case .success(let url):
                link = URL(string: url)
                if link == nil { Nori.shared.say(Say.failed) }
            case .failure(let error): Nori.shared.say(Say.failure(error))
            }
        }
    }
}

extension URL: @retroactive Identifiable { public var id: String { absoluteString } }

struct ActivityView: UIViewControllerRepresentable {
    let items: [Any]
    func makeUIViewController(context: Context) -> UIActivityViewController { UIActivityViewController(activityItems: items, applicationActivities: nil) }
    func updateUIViewController(_: UIActivityViewController, context: Context) {}
}

/// What is known of a song or an album: each line its name, quiet, and its value at the end, wrapping when long.
struct DetailsSheet: View {
    let rows: [(String, String)]
    var pick: SongPick?
    @Environment(\.look) private var look

    var body: some View {
        SheetPage(title: Say.detailsTitle) {
            Group {
                ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                    HStack(spacing: 16) {
                        Text(row.0).type(15).foregroundStyle(look.soft).fixedSize()
                        Text(row.1).type(15).foregroundStyle(look.text).multilineTextAlignment(.trailing).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .trailing)
                    }
                    .padding(.horizontal, Space.groupInset).padding(.vertical, 8).frame(minHeight: 40)
                    .accessibilityElement(children: .combine)
                }
            }
            if let pick { PluginInfo(pick: pick) }
        }
    }
}

struct SleepSheet: View {
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        let choices = takenValue(nori_ios_sleep_choices()) as? [[String: Any]] ?? []
        SheetPage(title: L("Sleep timer")) {
            Group {
                ForEach(Array(choices.enumerated()), id: \.offset) { _, c in
                    let minutes = c["minutes"] as? Int ?? 0, end = c["end"] as? Bool ?? false, songs = c["songs"] as? Int ?? 0
                    SheetRow(title: Say.sleepChoice(minutes: minutes, end: end, songs: songs)) {
                        nori_ios_sleep_set(UInt32(minutes), end ? 1 : 0, UInt32(songs))
                        Nori.shared.refresh()
                        dismiss()
                    }
                }
            }
        }
    }
}

/// A playlist's name and picture, saved together.
struct PlaylistEditor: View {
    let playlist: Item
    let picture: Bool
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look
    @State private var name = ""
    @State private var picked: PhotosPickerItem?
    @State private var image: Data?
    @State private var saving = false
    /// Why the picture picked can't be used.
    @State private var problem = ""

    var body: some View {
        let typed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        SheetPage(title: Say.editPlaylist) {
            VStack(spacing: 16) {
                if picture {
                    PhotosPicker(selection: $picked, matching: .images) {
                        HStack(spacing: 14) {
                            if let image, let shown = UIImage(data: image) {
                                Image(uiImage: shown).resizable().scaledToFill().frame(width: 72, height: 72).clipShape(RoundedRectangle(cornerRadius: Radius.cover))
                            } else { Cover(id: playlist.cover, side: 72, mark: playlist.glyph) }
                            Text(Say.choosePicture).type(16, .medium)
                            Spacer()
                        }
                    }
                    .buttonStyle(Pressed())
                }
                Field(hint: Say.name, text: $name, onSubmit: save)
                if !problem.isEmpty { Text(problem).type(13).foregroundStyle(Color.wrong).frame(maxWidth: .infinity, alignment: .leading) }
                Pill(title: Say.save, wide: true, action: save).disabled(saving || typed.isEmpty || (typed == playlist.title && image == nil))
            }
            .padding(.horizontal, Space.gutter)
        }
        .onAppear { name = playlist.title }
        .onChange(of: picked) { _, item in
            Task {
                guard let item else { return }
                problem = ""
                guard let data = try? await item.loadTransferable(type: Data.self), let whole = UIImage(data: data) else { return problem = Say.pictureError(2) }
                // The core crops and sizes it; a photo's own format may be one it can't read.
                image = whole.jpegData(compressionQuality: 0.92)
            }
        }
    }

    private func save() {
        let typed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !typed.isEmpty, !saving else { return }
        saving = true
        let (ref, old, bytes) = (playlist.ref, playlist.title, image)
        PlaylistEdits.send({
            guard let bytes else { return nori_ios_playlist_save(ref, old, typed, nil, 0) }
            return bytes.withUnsafeBytes { nori_ios_playlist_save(ref, old, typed, $0.bindMemory(to: UInt8.self).baseAddress, $0.count) }
        }, ready: { preview in
            if preview { dismiss() }
        }) { (r: Result<Any, BridgeFailure>, preview) in
            saving = false
            switch r {
            // The picture was not taken: the name stays typed.
            case .success(let said as [String: Any]): problem = Say.pictureError(Int32(said["picture"] as? Int ?? 2))
            case .success:
                Nori.shared.say(L("Playlist saved"))
                if !preview { dismiss() }
            case .failure(let e): Nori.shared.say(Say.failure(e, during: Say.couldNotEditPlaylist))
            }
        }
    }
}

/// A tap and a long press on the same thing, dimmed while a finger is on it.
struct Held: ViewModifier {
    let tap: () -> Void
    let hold: (() -> Void)?
    @State private var down = false

    func body(content: Content) -> some View {
        content.opacity(down && Lifted.shared.row == nil ? 0.55 : 1).contentShape(Rectangle())
            .onTapGesture { if !Lifted.shared.takes { tap() } }
            .onLongPressGesture(minimumDuration: 0.4, perform: {
                guard let hold, !Lifted.shared.takes else { return }
                Haptics.tap()
                hold()
            }, onPressingChanged: { down = $0 })
            .accessibilityAddTraits(.isButton)
            .accessibilityAction(.default, tap)
            .accessibilityAction(named: Say.more) { hold?() }
    }
}

extension View {
    func held(tap: @escaping () -> Void, hold: (() -> Void)? = nil) -> some View { modifier(Held(tap: tap, hold: hold)) }
}

/// Where the playing song's lyrics came from, how finely they are timed and by whom, and a step earlier or later,
/// kept for these words.
struct LyricsSheet: View {
    let song: String

    var body: some View {
        let _ = Nori.shared.lyrics.count
        SheetPage(title: Say.lyrics) {
            if let words = LyricWords.shown(song) {
                Group {
                    GroupRow(title: LF("From %1$@ · %2$@", origin(words).isolatedName, !words.synced ? L("not timed") : words.byWord ? L("timed word by word") : L("timed line by line")), detail: words.synced ? timing(words) : nil, end: { EmptyView() })
                    if words.synced {
                        GroupRow(title: L("Offset"), end: {
                            // The value has a width of its own, so that − and + stay where they are as it changes.
                            HStack(spacing: 0) {
                                GlyphButton(glyph: Iconoir.minus, label: L("Later"), size: 20) { nori_ios_lyrics_nudge(-1) }
                                Text(String(format: "%+.2f s", locale: Locale(identifier: Say.lang), Double(words.offset) / 1000)).type(16, .semibold, .digits, most: 22).frame(minWidth: 76)
                                GlyphButton(glyph: Iconoir.plus, label: L("Earlier"), size: 20) { nori_ios_lyrics_nudge(1) }
                            }
                            .padding(.trailing, -8)
                        })
                    }
                }
                if words.timing == "yours" { Group { SheetRow(title: L("Reset"), glyph: Iconoir.refresh) { nori_ios_lyrics_nudge(0) } } }
            }
        }
    }

    private func timing(_ w: LyricWords) -> String {
        switch w.timing {
        case "automatic": return w.offset == 0 ? L("Checked against the singing: on time") : LF("Adjusted automatically by %1$+d ms", w.offset)
        case "unfit": return L("Checked against the singing: does not fit")
        case "unsure": return L("Checked against the singing: can't tell")
        case "yours": return LF("Adjusted by you: %1$+d ms", w.offset)
        default: return L("Not checked against the singing yet")
        }
    }

    private func origin(_ w: LyricWords) -> String {
        // A plugin's by its name.
        if let id = w.plugin { return Sources.words(id).name }
        switch w.origin {
        case "Server": return L("your server")
        case "Binilyrics": return "BiniLyrics"
        case "Paxsenix", "PaxsenixMusixmatch", "PaxsenixSpotify": return "PaxSenix"
        case "Netease": return "NetEase"
        case "Kugou": return "KuGou"
        case "Lrclib": return "LRCLIB"
        case "YoutubeMusic": return "YouTube Music"
        default: return w.origin
        }
    }
}
