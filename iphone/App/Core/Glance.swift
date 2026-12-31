import ActivityKit
import AppIntents
import SwiftUI
import WidgetKit

/// Keeps the widgets and the Live Activity on what plays. Both are written only as something they show
/// changes, as the bar in them runs by itself, and nothing is while there are neither.
@MainActor final class Glance {
    static let shared = Glance()
    private var last = GlanceState()
    private var activity: Activity<NowActivity>?
    private var writing: Task<Void, Never>?

    private var wantsActivity: Bool { Setting.value("liveActivity") == "true" }

    func show(_ now: Now) {
        guard GlanceStore.widgets || wantsActivity || activity != nil else { return }
        var s = GlanceState()
        if let song = now.song {
            (s.title, s.artist, s.album) = (song.title, song.subtitle, song.album)
            (s.playing, s.seconds, s.live) = (now.playing && !now.buffering, song.seconds, song.station)
            s.favorite = Nori.shared.isFavorite(song)
            s.elapsed = Double(now.position) / 1000
            // Steady while the song just runs on: a place read again moves it by less than this.
            let started = Date().addingTimeInterval(-s.elapsed)
            let ranOn = last.playing == s.playing && last.title == s.title && abs(started.timeIntervalSince(last.started)) < 1.5
            if s.playing { (s.started, s.elapsed) = ranOn ? (last.started, last.elapsed) : (started, s.elapsed) }
        }
        let look = Theme.shared.kept(now.song?.cover ?? "") ?? Theme.shared.look
        s.colors = GlanceState.Colors(look)
        s.words = ["idle": Say.nothingPlaying, "next": Say.upNext, "play": Say.play, "pause": Say.pause, "lyrics": L("Lyrics")]
        let art = now.song?.cover ?? "", song = now.song.flatMap { $0.station ? nil : $0.key } ?? ""
        // The song's lyrics are looked up as the player's are, once a widget shows them.
        if GlanceStore.shown.contains("lyrics"), !song.isEmpty, song != sung { sung = song; nori_ios_lyrics(song) }
        writing?.cancel()
        writing = Task { await write(s, art: art, song: song) }
    }

    /// The song whose lyrics were asked for.
    private var sung = ""

    /// Lyrics came, or finer ones.
    func lyricsCame(_ song: String) { if song == sung, GlanceStore.shown.contains("lyrics") { show(Nori.shared.now) } }

    /// Each line and when it is sung, for the widget to change by itself; none for a song without lyrics in time.
    private func lyrics(_ song: String, _ s: inout GlanceState) {
        guard GlanceStore.shown.contains("lyrics"), !song.isEmpty else { return }
        guard let words = LyricWords.shown(song) else { return s.sung = "♪" }
        let said = words.lines.map { (at: Double($0.start - Int64(words.offset)) / 1000, text: $0.text.trimmingCharacters(in: .whitespaces)) }
        if words.failed || said.allSatisfy({ $0.text.isEmpty }) { return s.sung = words.failed ? Say.lyricsFailed : L("No lyrics") }
        if words.synced { s.lines = said.map { GlanceState.Line(at: $0.at, text: $0.text) } } else { s.lines = said.filter { !$0.text.isEmpty }.prefix(2).map { GlanceState.Line(at: -1, text: $0.text) } }
    }

    /// The state with the cover's file and the songs after this one, then those that show it. Covers that take
    /// longer than a moment (a slow server) are drawn once they come: a command waits for this.
    private func write(_ shown: GlanceState, art: String, song: String) async {
        // Reports come in bursts as a song changes; the last of one is written.
        try? await Task.sleep(for: .milliseconds(150))
        if Task.isCancelled { return }
        var s = shown
        lyrics(song, &s)
        let next = GlanceStore.shown.contains("next") ? await upNext() : []
        if Task.isCancelled { return }
        let covers = Task { await self.covers(art, next) }
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            var waits = true
            let go = { if waits { waits = false; done.resume() } }
            Task { await covers.value; go() }
            Task { try? await Task.sleep(for: .seconds(2)); go() }
        }
        guard !Task.isCancelled else { return }
        await put(s, art: art, next: next)
        rest?.cancel()
        rest = Task {
            await covers.value
            if !Task.isCancelled { await put(s, art: art, next: next) }
        }
    }

    /// Draws the covers that came after what they belong to was written.
    private var rest: Task<Void, Never>?

    /// Has the covers' files made, and the cover's colors.
    private func covers(_ art: String, _ next: [Item]) async {
        guard let folder = GlanceStore.folder else { return }
        await withTaskGroup(of: Void.self) { group in
            for (id, px) in [(art, 480), (art, 72)] + next.map({ ($0.cover, 120) }) { group.addTask { _ = await self.file(id, in: folder, px: px) } }
            if !art.isEmpty { group.addTask { _ = await Theme.shared.dyed(art) } }
        }
    }

    /// Writes `shown` with the covers there are now, where it says anything new.
    private func put(_ shown: GlanceState, art: String, next: [Item]) async {
        var s = shown
        if let folder = GlanceStore.folder {
            (s.cover, s.thumb) = (kept(art, in: folder, px: 480), kept(art, in: folder, px: 72))
            s.next = next.map { GlanceState.Song(title: $0.title, artist: $0.subtitle, cover: kept($0.cover, in: folder, px: 120)) }
        }
        if let dyed = Theme.shared.kept(art) {
            s.colors = GlanceState.Colors(dyed)
            if GlanceStore.shown.contains("lyrics"), let folder = GlanceStore.folder, let wash = dyed.wash {
                let name = "cover-wash-\(Glance.mark(art)).png", url = folder.appendingPathComponent(name)
                if FileManager.default.fileExists(atPath: url.path) || (try? UIImage(cgImage: wash.picture).pngData()?.write(to: url)) != nil { s.wash = name }
            }
        }
        if s != last {
            last = s
            GlanceStore.write(s)
            if let folder = GlanceStore.folder { tidy(folder) }
            WidgetCenter.shared.reloadAllTimelines()
        }
        await live()
    }

    /// Waits for what is being written.
    func written() async {
        show(Nori.shared.now)
        await writing?.value
    }

    /// The app came to the front or left it: whether a widget still stands.
    func countWidgets() {
        WidgetCenter.shared.getCurrentConfigurations { found in
            guard case .success(let all) = found else { return }
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    let had = GlanceStore.shown, now = Set(all.map(\.kind))
                    GlanceStore.shown = now
                    if !now.subtracting(had).isEmpty { Glance.shared.show(Nori.shared.now); Glance.shared.shelves() }
                }
            }
        }
    }

    private func upNext() async -> [Item] {
        ((try? await Ask.upNext(4).answer()) as? [[String: Any]] ?? []).map(Item.init)
    }

    /// Cover `id`'s file at `px` where it was made; empty until then.
    private func kept(_ id: String, in folder: URL, px: Int) -> String {
        let name = "cover-\(px)-\(Glance.mark(id)).jpg"
        return !id.isEmpty && FileManager.default.fileExists(atPath: folder.appendingPathComponent(name).path) ? name : ""
    }

    private func file(_ id: String, in folder: URL, px: Int) async -> String {
        guard !id.isEmpty else { return "" }
        let name = "cover-\(px)-\(Glance.mark(id)).jpg", url = folder.appendingPathComponent(name)
        if FileManager.default.fileExists(atPath: url.path) { return name }
        guard let image = await Covers.load(id, px: px), let data = image.jpegData(compressionQuality: 0.85), (try? data.write(to: url)) != nil else { return "" }
        return name
    }

    /// What the shelves on the home screen show, read again as the app is left and as one is placed: the mixes are drawn
    /// anew each day while the app is used. The albums stay until `others` are asked for.
    func shelves(others: Bool = false) {
        guard GlanceStore.shown.contains("mixes") || GlanceStore.shown.contains("albums") else { return }
        stocking?.cancel()
        stocking = Task { await stock(others) }
    }

    private var stocking: Task<Void, Never>?

    /// Waits for what the shelves are being filled with.
    func stocked() async { await stocking?.value }

    private func stock(_ others: Bool) async {
        guard Nori.shared.stage == .open, let folder = GlanceStore.folder else { return }
        let had = GlanceStore.shelves(), profile = Profile.all().first(where: \.active)?.id ?? ""
        var s = had
        s.colors = GlanceState.Colors(Theme.shared.look)
        s.words = ["mixes": L("For you"), "albums": L("Random albums"), "others": L("Other albums"), "idle": Say.nothingPlaying]
        if GlanceStore.shown.contains("mixes"), let found = (try? await Ask(name: .glanceMixes).answer()) as? [[String: Any]] {
            s.mixes = []
            for d in found.prefix(6) {
                let item = Item(d), playlist = item.kind == "playlist"
                var tile = GlanceShelves.Tile(kind: playlist ? NORI_PAGE_PLAYLIST : NORI_PAGE_MIX, id: playlist ? item.ref : item.id, name: playlist ? item.title : Say.mix(d["n"] as? Int ?? 0))
                tile.colors = (d["tile"] as? [NSNumber] ?? []).map(\.uint32Value)
                tile.favorites = d["favorites"] as? Bool ?? false
                let covers = playlist ? [item.cover] : item.covers
                for c in covers.prefix(covers.count >= 4 ? 4 : 1) { tile.covers.append(await file(c, in: folder, px: 240)) }
                s.mixes.append(tile)
                if Task.isCancelled { return }
            }
        }
        if GlanceStore.shown.contains("albums"), others || had.profile != profile || had.albums.isEmpty, let found = (try? await Ask(name: .glanceAlbums, fields: ["limit": .int(9)]).answer()) as? [[String: Any]] {
            s.albums = []
            for item in found.map(Item.init) {
                s.albums.append(GlanceShelves.Tile(kind: NORI_PAGE_ALBUM, id: item.ref, name: item.title, covers: [await file(item.cover, in: folder, px: 240)]))
                if Task.isCancelled { return }
            }
        }
        s.profile = profile
        guard s != had else { return }
        GlanceStore.write(s)
        tidy(folder)
        for kind in ["mixes", "albums"] { WidgetCenter.shared.reloadTimelines(ofKind: kind) }
    }

    /// The same for a cover at every start (FNV-1a), as `hashValue` is not.
    private static func mark(_ id: String) -> String {
        String(id.utf8.reduce(0xcbf2_9ce4_8422_2325 as UInt64) { ($0 ^ UInt64($1)) &* 0x100_0000_01b3 }, radix: 36)
    }

    /// Lets go of covers nothing shows.
    private func tidy(_ folder: URL) {
        let shelves = GlanceStore.shelves()
        let used = Set([last.cover, last.thumb, last.wash] + last.next.map(\.cover) + shelves.mixes.flatMap(\.covers) + shelves.albums.flatMap(\.covers))
        for name in (try? FileManager.default.contentsOfDirectory(atPath: folder.path)) ?? [] where name.hasPrefix("cover-") && !used.contains(name) { try? FileManager.default.removeItem(at: folder.appendingPathComponent(name)) }
    }

    /// The Live Activity while music plays here, a while after it pauses, and gone with the song. The lock
    /// screen's own player already shows what plays, so it starts only where the listener asked for it.
    private func live() async {
        let wanted = wantsActivity && !last.empty
        guard wanted else {
            await activity?.end(nil, dismissalPolicy: .immediate)
            activity = nil
            return
        }
        // ActivityKit takes 4 KB at most: only what the activity draws goes with it.
        var s = last
        (s.next, s.lines, s.sung, s.wash) = ([], [], "", "")
        s.words = s.words.filter { ["play", "pause"].contains($0.key) }
        let content = ActivityContent(state: s, staleDate: last.playing ? Date().addingTimeInterval(Double(max(60, last.seconds))) : Date().addingTimeInterval(900))
        if let activity, activity.activityState == .active { await activity.update(content) } else if last.playing, ActivityAuthorizationInfo().areActivitiesEnabled {
            activity = try? Activity.request(attributes: NowActivity(), content: content)
        }
    }

    func settingChanged() { if wantsActivity || activity != nil { show(Nori.shared.now) } }
}

/// The widgets' and shortcuts' commands, in the app: a session is opened first where the system started the
/// app for them.
enum Commands {
    static func run(_ c: Command) async {
        let grace = await Grace()
        for _ in 0..<60 {
            if await Nori.shared.stage == .open { break }
            try? await Task.sleep(for: .milliseconds(100))
        }
        await MainActor.run {
            switch c {
            case .toggle: nori_ios_media_key(2)
            case .next: nori_ios_media_key(3)
            case .previous: nori_ios_media_key(4)
            case .others: Glance.shared.shelves(others: true)
            case .favorite: if let song = Nori.shared.now.song { Nori.shared.favorite(song, !Nori.shared.isFavorite(song)) }
            }
        }
        // The widget reads its state again right after this, and once music pauses iOS suspends the app: what
        // the command changed is written first.
        try? await Task.sleep(for: .milliseconds(200))
        await Glance.shared.written()
        if c == .others { await Glance.shared.stocked() }
        await grace.end()
    }

    /// Plays a shelf's tile from its first song.
    static func play(kind: Int, id: String) async {
        let grace = await Grace()
        for _ in 0..<60 {
            if await Nori.shared.stage == .open { break }
            try? await Task.sleep(for: .milliseconds(100))
        }
        await MainActor.run { nori_ios_play_collection(Int32(kind), id, 0) }
        for _ in 0..<40 {
            if await Nori.shared.now.playing { break }
            try? await Task.sleep(for: .milliseconds(150))
        }
        await Glance.shared.written()
        await grace.end()
    }
}

struct SearchIntent: AppIntent {
    static let title: LocalizedStringResource = "Play from search"
    static let description = IntentDescription("Searches your library in nori and plays the best match.")
    @Parameter(title: "Search") var query: String

    func perform() async throws -> some IntentResult & ProvidesDialog {
        for _ in 0..<60 { if await Nori.shared.stage == .open { break }; try? await Task.sleep(for: .milliseconds(100)) }
        let found: (UInt64, Item)? = await withCheckedContinuation { done in
            Task { @MainActor in
                let token = Nori.shared.token()
                var answered = false
                Nori.shared.read(NORI_PAGE_SEARCH, query, token: token) { a in
                    guard !answered, let song = a.sections.flatMap(\.items).first(where: { $0.kind == "song" }) else { return }
                    answered = true
                    Nori.shared.forget(token)
                    done.resume(returning: (a.list, song))
                }
                try? await Task.sleep(for: .seconds(6))
                if !answered { answered = true; Nori.shared.forget(token); done.resume(returning: nil) }
            }
        }
        guard let (list, song) = found else { return .result(dialog: "Nothing matches") }
        nori_ios_play_list(list, Int32(song.index), 0)
        return .result(dialog: "\(song.title)")
    }
}

/// A command one of the plugins offers.
struct PluginCommandEntity: AppEntity {
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Plugin command"
    static let defaultQuery = PluginCommands()
    /// The plugin's id and the command, a line each.
    let id: String
    let plugin: String
    var displayRepresentation: DisplayRepresentation { DisplayRepresentation(title: "\(id.components(separatedBy: "\n").last ?? "")", subtitle: "\(plugin)") }
}

struct PluginCommands: EntityQuery {
    func entities(for ids: [String]) async throws -> [PluginCommandEntity] { try await suggestedEntities().filter { ids.contains($0.id) } }

    func suggestedEntities() async throws -> [PluginCommandEntity] {
        await Plugin.read().all.filter(\.on).flatMap { p in (p.d["commands"] as? [String] ?? []).map { PluginCommandEntity(id: p.id + "\n" + $0, plugin: p.name) } }
    }
}

struct PluginCommandIntent: AppIntent {
    static let title: LocalizedStringResource = "Run a plugin's command"
    static let description = IntentDescription("Runs a command one of your nori plugins offers.")
    @Parameter(title: "Command") var command: PluginCommandEntity

    func perform() async throws -> some IntentResult {
        let parts = command.id.components(separatedBy: "\n")
        guard parts.count == 2 else { return .result() }
        for _ in 0..<60 { if await Nori.shared.stage == .open { break }; try? await Task.sleep(for: .milliseconds(100)) }
        _ = try await Ask(name: .pluginCommand, fields: ["plugin": .text(parts[0]), "command": .text(parts[1])]).answer()
        return .result()
    }
}

extension GlanceState.Colors {
    init(_ look: Look) {
        let argb = { (r: Look.Role) in look.table[r.rawValue] }
        self.init(page: look.page, ink: look.ink, quiet: look.quiet, accent: look.accent, next: argb(.on45), edge: argb(.heroEdge), mid: argb(.heroMid), pill: argb(.pill), pillInk: argb(.pillInk), plate: argb(.veil13), plateEnd: argb(.veil6), note: argb(.on22))
    }
}

struct NoriShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(intent: ToggleIntent(), phrases: ["Play or pause \(.applicationName)", "Toggle \(.applicationName)"], shortTitle: "Play or pause", systemImageName: "playpause")
        AppShortcut(intent: NextIntent(), phrases: ["Next song in \(.applicationName)"], shortTitle: "Next song", systemImageName: "forward")
        AppShortcut(intent: FavoriteIntent(), phrases: ["Favorite this song in \(.applicationName)"], shortTitle: "Favorite", systemImageName: "heart")
        AppShortcut(intent: SearchIntent(), phrases: ["Play music in \(.applicationName)"], shortTitle: "Play from search", systemImageName: "magnifyingglass")
    }
}
