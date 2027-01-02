import Observation
import SwiftUI

/// A library page: its kind (`NORI_PAGE_`), what it reads and the name it opens under.
struct PageRef: Hashable {
    var kind: Int32
    var arg = ""
    var title = ""
    /// The tile's cover, and an album's artist or playlist's note, shown while the page loads.
    var cover = "", line = ""
    /// The covers on a mix's, a genre's or a decade's tile.
    var covers: [String] = []
}

/// Every place the app can push.
enum Route: Hashable {
    case page(PageRef)
    /// Sections already in hand, their prints in a grid: a shelf in full. Kept by the page that made it.
    case shelf(String, title: String)
    case downloads, downloadQueue, history, stats
    case settings(String)
    /// A settings page at one of its rows, by the row's title.
    case setting(String, String)
    case equalizer
    case profiles, providers, addProfile(String?), editProfile(String, String)
    case yourDevices, pair(String)
    case plugins, plugin(String), pluginPage(String, String), getPlugins, pluginRepos
    case support, licences, licence(String, String)
    case smartEditor(String)
    /// Of a link, or of what is under review already.
    case importReview(String)

    /// A list's page: a field on it finds in it, and stands at its top.
    var lists: Bool { if case .page = self { return true } else { return false } }
}

/// A source's temporary choice on Home.
struct HomeFilter: Equatable {
    let source: String?
    let id: String
    let label: String

    init?(_ row: [String: Any]) {
        guard let id = row["id"] as? String else { return nil }
        self.id = id
        source = row["source"] as? String
        label = row["label"] as? String ?? ""
    }

    var input: Input {
        .object(["source": source.map(Input.text) ?? .null, "id": .text(id), "label": .text(label)])
    }
}

/// One page as read: the answers that come for it, its next pages, and the colors it wears.
@MainActor @Observable
final class PageModel {
    let ref: PageRef
    /// What `kind` reads; the album grid and Downloads change it to filter.
    var arg: String
    private(set) var homeFilter: HomeFilter?
    /// What follows `arg` in the asking: a folder's order.
    var order = ""
    private(set) var sections: [Section] = [] { didSet { edition += 1 } }
    /// Counts the changes of `sections`, for what is made of them once.
    @ObservationIgnored private(set) var edition = 0
    private(set) var head: [String: Any] = [:]
    private(set) var raw: [String: Any] = [:]
    /// The list the rows were kept as: taps and menus name their songs by it.
    private(set) var list: UInt64 = 0
    private(set) var answered = false
    private(set) var failure: (title: String, detail: String)?
    /// Could not be read. Home says nothing of it: each shelf is read by itself, and only its mixes are left.
    var failed: Bool { failure != nil || kind == NORI_PAGE_HOME && answered && !sections.contains { $0.key != "mixes" } }
    private(set) var more = false
    /// The page's colors once its cover's were measured; nil wears the theme's.
    private(set) var dyed: Look?
    /// What the library waits for: 0 nothing, 1 another device's files, 2 the jam's host.
    private(set) var waits: Int32 = 0
    /// Read, with nothing in it to play. One whose songs are on their way is not.
    var vacant: Bool { answered && sections.isEmpty && head["filling"] as? Bool != true }

    /// How much of the rows shows: they fade in where they stand once read, unless that was too quick to have waited for.
    private(set) var arrival: Double = 1
    /// The same of what stands over the rows, which only arrives once.
    private(set) var landed: Double = 0
    /// The picture the page opens with, of what the tile drew. Sought once, for the page's first frame.
    func early(_ seek: () -> SleevePicture?) -> SleevePicture? {
        if !sought { (sought, first) = (true, seek()) }
        return first
    }
    @ObservationIgnored private var first: SleevePicture?
    @ObservationIgnored private var sought = false
    @ObservationIgnored private var asked = Date.distantPast

    @ObservationIgnored private var token: UInt64 = 0
    @ObservationIgnored private var measured = ""
    @ObservationIgnored private var answers: [CheckedContinuation<Void, Never>] = []

    static let headed: Set<Int32> = [NORI_PAGE_ALBUM, NORI_PAGE_DOWNLOADED_ALBUM, NORI_PAGE_ARTIST, NORI_PAGE_PLAYLIST, NORI_PAGE_MIX, NORI_PAGE_SMART, NORI_PAGE_GENRE, NORI_PAGE_DECADE, NORI_PAGE_DOWNLOADED_ARTIST, NORI_PAGE_DOWNLOADED_PLAYLIST]
    private static let library: Set<Int32> = [NORI_PAGE_HOME, NORI_PAGE_LIBRARY, NORI_PAGE_STARRED, NORI_PAGE_ALBUMS, NORI_PAGE_ARTISTS, NORI_PAGE_PLAYLISTS, NORI_PAGE_SONGS, NORI_PAGE_GENRES, NORI_PAGE_DECADES]
    /// Pages a like changes the rows of, not only their seals.
    private static let followsHearts: Set<Int32> = [NORI_PAGE_STARRED, NORI_PAGE_HOME, NORI_PAGE_LIBRARY, NORI_PAGE_ARTISTS, NORI_PAGE_ALBUMS]

    init(_ ref: PageRef) {
        self.ref = ref
        arg = ref.arg
        dyed = Theme.shared.kept(ref.cover)
        if dyed != nil { measured = ref.cover }
        dye()
    }

    deinit {
        let read = Set([token, listed]).subtracting([0])
        if !read.isEmpty { Task { @MainActor in read.forEach(Nori.shared.forget) } }
    }

    var kind: Int32 { ref.kind }
    var headed: Bool { PageModel.headed.contains(kind) }
    /// What it is of, downloaded or not: "album", "artist", "playlist", "mix"...
    var subject: String {
        let k = head["k"] as? String ?? ""
        return k.hasPrefix("downloaded") ? k.dropFirst("downloaded".count).lowercased() : k
    }
    var ofArtist: Bool { kind == NORI_PAGE_ARTIST || kind == NORI_PAGE_DOWNLOADED_ARTIST }
    var ofPlaylist: Bool { kind == NORI_PAGE_PLAYLIST || kind == NORI_PAGE_DOWNLOADED_PLAYLIST }
    var numbered: Bool { kind == NORI_PAGE_ALBUM || kind == NORI_PAGE_DOWNLOADED_ALBUM }

    private static let followsPlaylists: Set<Int32> = [NORI_PAGE_PLAYLISTS, NORI_PAGE_PLAYLIST, NORI_PAGE_LIBRARY, NORI_PAGE_SMARTS, NORI_PAGE_HOME, NORI_PAGE_HOME_ROW]
    @ObservationIgnored private var readPlaylists = 0
    @ObservationIgnored private var readIndex = 0
    @ObservationIgnored private var refilling: [PageAnswer] = []

    private var indexChanged: Bool {
        guard readIndex != Nori.shared.changes.index else { return false }
        return PageModel.library.contains(kind) || kind == NORI_PAGE_GENRE || kind == NORI_PAGE_DECADE || (kind == NORI_PAGE_SEARCH && arg.isEmpty)
    }

    /// A page behind the current one can miss both a pending edit and its confirmation or rollback.
    func appeared() {
        if !answered || indexChanged || (PageModel.followsPlaylists.contains(kind) && readPlaylists != Nori.shared.changes.playlists) { reload() }
    }

    func reload() {
        guard Nori.shared.stage == .open else { return }
        let keepRows = indexChanged && extended && (kind == NORI_PAGE_ALBUMS || kind == NORI_PAGE_SONGS)
        refilling = []
        readPlaylists = Nori.shared.changes.playlists
        readIndex = Nori.shared.changes.index
        letGo()
        // What its sources narrow Home by is theirs to answer.
        if kind == NORI_PAGE_HOME, Setting.offline { homeFilter = nil }
        waits = PageModel.library.contains(kind) && !(kind == NORI_PAGE_HOME && Setting.offline) ? nori_ios_library_waits() : 0
        guard waits == 0 else {
            sections = []
            finish()
            return
        }
        token = Nori.shared.token()
        offline = Setting.offline
        if !answered { asked = Date() }
        if keepRows {
            let count = sections.reduce(0) { $0 + $1.items.count }
            more = false
            return Nori.shared.read(kind, arg, token: token) { [weak self] in self?.refill($0, through: count) }
        }
        Nori.shared.read(kind, order.isEmpty ? arg : "\(arg)\n\(order)", token: token, homeFilter: homeFilter) { [weak self] in self?.took($0) }
    }

    /// Keep the old list and its playback handle until the replacement reaches the same scroll range.
    private func refill(_ answer: PageAnswer, through count: Int) {
        guard answer.error == nil, let from = answer.raw["from"] as? Int else {
            refilling = []
            if token != listed { Nori.shared.forget(token); token = listed }
            return took(answer)
        }
        if from > 0, refilling.isEmpty { return appended(answer) }
        // A stored album page can be answered again by the server.
        if let last = refilling.last, last.raw["from"] as? Int == from { refilling.removeLast() }
        refilling.append(answer)
        let end = from + answer.sections.reduce(0) { $0 + $1.items.count }
        if end > from, end < count, answer.raw["more"] as? Bool == true {
            return Nori.shared.readMore(kind, arg, token: token) { [weak self] in self?.refill($0, through: count) }
        }
        took(refilling[0])
        for page in refilling.dropFirst() { appended(page) }
        refilling = []
    }

    /// The read whose rows show: it stays until another's take their place, as a tap plays from it.
    @ObservationIgnored private var listed: UInt64 = 0

    /// Another read is about to start.
    private func letGo() {
        guard token != 0 else { return }
        if token == listed { Nori.shared.mute(token) } else { Nori.shared.forget(token) }
    }

    /// The rows are of the read `token` from now on.
    private func lists() {
        if listed != 0, listed != token { Nori.shared.forget(listed) }
        listed = token
    }

    /// The search field changed: what the index has for `arg` comes first, if anything.
    func typed() {
        guard Nori.shared.stage == .open else { return }
        letGo()
        token = Nori.shared.token()
        Nori.shared.typed(arg, token: token) { [weak self] in self?.took($0) }
    }

    /// Pulled down: reads again and returns once an answer came.
    func refresh() async {
        if kind == NORI_PAGE_HOME, homeFilter == nil { _ = try? await Ask(name: .homeRefresh).answer() }
        await withCheckedContinuation { done in
            answers.append(done)
            reload()
        }
    }

    /// Another part of the page is asked for: its rows take the place of these, one fading into the other, none moving.
    func turn() {
        parted = true
        reload()
    }

    /// Something else is asked for in the page's place: its rows fade out, and a sketch waits for those to come.
    func choose(_ filter: HomeFilter?) {
        guard filter != homeFilter else { return }
        leave()
        homeFilter = filter
        (sections, failure, answered) = ([], nil, false)
        reload()
    }

    /// Reads the list in another order, or for what is looked for in it: it starts at its top.
    func again() {
        topped = true
        reload()
    }
    @ObservationIgnored private var topped = false
    /// Counts the times the list went back to its top.
    private(set) var tops = 0

    /// Other rows of what was read stand in the list's place from now on, as after a `turn`.
    func part(_ change: () -> Void) {
        leave()
        arrival = 0
        change()
        arrive()
    }

    /// Fades out the rows as they are, over those that come (`LeavingRows`).
    @ObservationIgnored var leave: () -> Void = {}
    @ObservationIgnored private var parted = false

    /// A frame on, so that the rows have been laid out unseen.
    private func arrive() {
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.017) { withAnimation(Theme.shared.fade) { (self.arrival, self.landed) = (1, 1) } }
    }

    func clear() {
        if token != 0 { Nori.shared.forget(token) }
        if listed != 0, listed != token { Nori.shared.forget(listed) }
        (token, listed, list, more, answered) = (0, 0, 0, false, false)
        (extended, refilling) = (false, [])
        (sections, raw, head, failure) = ([], [:], [:], nil)
        (moving, stale, unsent) = (false, false, [])
    }

    /// Reads again what the change touched.
    func changed(_ was: Changes, _ now: Changes) {
        if was.profile != now.profile { clear() }
        if kind == NORI_PAGE_HOME, was.opened != now.opened { homeFilter = nil }
        if was.opened != now.opened || indexChanged { return reload() }
        if kind == NORI_PAGE_HOME, was.shelves != now.shelves { return reload() }
        if kind == NORI_PAGE_DOWNLOADS, was.settings != now.settings { return reload() }
        if was.downloads != now.downloads {
            // A list read on past its first page keeps its place: only its marks change.
            guard extended, offline == Setting.offline else { return reload() }
            remark()
        }
        if was.playlists != now.playlists, PageModel.followsPlaylists.contains(kind) { return reload() }
        if was.favorites != now.favorites, !extended, PageModel.followsHearts.contains(kind) || kind == NORI_PAGE_MIX && head["n"] as? Int == 0 { return reload() }
        if was.devices != now.devices, PageModel.library.contains(kind), waits != nori_ios_library_waits() { reload() }
    }

    func loadMore() {
        guard more else { return }
        more = false
        Nori.shared.readMore(kind, arg, token: token) { [weak self] in self?.appended($0) }
    }

    /// Read on past its first page, and whether offline mode was on as it was read.
    @ObservationIgnored private var extended = false
    @ObservationIgnored private var offline = false

    /// The songs' download marks as they are now, the rows staying where they are.
    private func remark() {
        let (held, page) = (list, headed ? Int32(1) : 0)
        let count = sections.reduce(0) { n, s in s.items.reduce(n) { $1.kind == "song" ? max($0, $1.index + 1) : $0 } }
        guard held != 0, count > 0 else { return }
        off({
            var marks = [UInt8](repeating: 0, count: count)
            let n = nori_ios_list_marks(held, page, 0, Int32(count), &marks)
            return Array(marks.prefix(Int(n)))
        }) { (marks: [UInt8]) in
            guard held == self.list else { return }
            for s in self.sections.indices {
                for i in self.sections[s].items.indices {
                    let item = self.sections[s].items[i]
                    if item.kind == "song", let mark = marks[safe: item.index], item.download != Int(mark) { self.sections[s].items[i].download = Int(mark) }
                }
            }
        }
    }

    private func finish() {
        answered = true
        answers.forEach { $0.resume() }
        answers = []
    }

    /// Keep the original song indices. Adjacent pages of the same local day join in appended(_:).
    private func rows(_ answer: PageAnswer) -> [Section] {
        let incoming = answer.sections.filter { !$0.items.isEmpty }
        guard kind == NORI_PAGE_HISTORY, let songs = incoming.first?.items,
              let times = answer.raw["started"] as? [Int64], times.count == songs.count else { return incoming }
        let calendar = Calendar.current
        let date = Date.FormatStyle().weekday(.wide).day().month(.abbreviated).year().locale(Locale(identifier: Say.lang))
        var days: [Section] = []
        var previous: Date?
        for (song, ms) in zip(songs, times) {
            let day = ms > 0 ? calendar.startOfDay(for: Date(timeIntervalSince1970: Double(ms) / 1000)) : nil
            if days.isEmpty || day != previous {
                days.append(Section(key: "songs", grid: false, items: [], title: day?.formatted(date) ?? ""))
                previous = day
            }
            days[days.count - 1].items.append(song)
        }
        return days
    }

    private func took(_ a: PageAnswer) {
        defer { finish() }
        guard a.raw["closed"] == nil else { return }
        if let code = a.error {
            // What shows of a list may not be all of it: its end asks again.
            if sections.isEmpty { failure = Say.pageFailure(code, a.detail) } else { more = true }
            return
        }
        // Read before the move on its way: that one's end reads again.
        guard !moving else { return }
        failure = nil
        extended = false
        lists()
        let fresh = rows(a), songs = fresh.first { $0.key == "songs" }
        stale = false
        let incoming = unsent.isEmpty ? fresh : fresh.map { s in s.key == "songs" ? unsent.reduce(s) { PageModel.shifted($0, $1.from, $1.to) } : s }
        let put = {
            self.sections = incoming
            self.head = a.head
            // What narrows Home stays on offer while one of them does.
            let offered = self.raw["filters"]
            self.raw = a.raw
            if self.homeFilter != nil { self.raw["filters"] = offered }
        }
        // A newer answer moves what stayed. The first fades in where it stands, as one block; so does one of another part.
        if parted, !sections.isEmpty {
            parted = false
            part(put)
        } else if answered, !sections.isEmpty {
            // Home animates replacements within their slots. Moving entire shelves still follows the page motion.
            if kind == NORI_PAGE_HOME, sections.map(\.anchor) == incoming.map(\.anchor) {
                put()
            } else {
                withAnimation(Theme.shared.motion, put)
            }
        } else {
            let waited = headed || Date().timeIntervalSince(asked) * 1000 > Stage.shared.quickMs
            parted = false
            if waited { arrival = 0 }
            put()
            if waited { arrive() } else { landed = 1 }
        }
        more = a.raw["more"] as? Bool ?? false
        if a.list != 0 { list = a.list }
        if let next = unsent.first {
            unsent.removeFirst()
            if let songs, songs.items.indices.contains(next.from), songs.items.indices.contains(next.to) { send(songs, next.from, next.to) } else { unsent = [] }
        }
        if topped { (topped, tops) = (false, tops + 1) }
        dye()
    }

    /// The next page: its first section goes on with the last one shown when it is the same.
    private func appended(_ a: PageAnswer) {
        guard a.error == nil else { more = true; return }
        // The first page asked for again takes the place of all of it.
        if a.raw["from"] as? Int == 0 { return took(a) }
        extended = true
        more = a.raw["more"] as? Bool ?? false
        if a.list != 0 { list = a.list }
        var extra = rows(a)
        if let last = sections.last, let first = extra.first, first.key == last.key, first.title == last.title {
            // A page can answer twice (stored, then the server's): it replaces what it sent before.
            let from = sections.count == 1 ? min(a.raw["from"] as? Int ?? last.items.count, last.items.count) : last.items.count
            sections[sections.count - 1] = Section(key: last.key, grid: last.grid, items: Array(last.items.prefix(from)) + first.items, title: last.title, raw: last.raw)
            extra.removeFirst()
        }
        sections += extra
    }

    /// A song of the part `key` stands at another place from now on, ahead of the answer that has it there.
    func shift(_ key: String, from source: Int, to: Int) {
        guard let at = sections.firstIndex(where: { $0.key == key }) else { return }
        sections[at] = PageModel.shifted(sections[at], source, to)
    }

    /// The same, from one part into another.
    func shift(_ key: String, from source: Int, into other: String, at to: Int) {
        guard let a = sections.firstIndex(where: { $0.key == key }), let b = sections.firstIndex(where: { $0.key == other }),
              sections[a].items.indices.contains(source), to >= 0, to <= sections[b].items.count else { return }
        var parts = sections
        parts[b].items.insert(parts[a].items.remove(at: source), at: to)
        sections = parts
    }

    private static func shifted(_ s: Section, _ source: Int, _ to: Int) -> Section {
        guard s.items.indices.contains(source), s.items.indices.contains(to) else { return s }
        var items = s.items
        items.insert(items.remove(at: source), at: to)
        return Section(key: s.key, grid: s.grid, items: items, title: s.title, raw: s.raw)
    }

    /// A move is on its way and nothing read has it yet: an answer from before it would put the row back.
    @ObservationIgnored private var moving = false
    /// A move was sent by the numbers of the rows as last read. Others wait (`unsent`) for the rows' new numbers.
    @ObservationIgnored private var stale = false
    @ObservationIgnored private var unsent: [(from: Int, to: Int)] = []

    /// A playlist's song moved: shown so at once. Re-read service edits as complete pages: the displayed rows,
    /// their sort order, the held list for playback and the menu indices must always change together.
    func move(in held: UInt64, from source: Int, to: Int) {
        guard held == list, let at = sections.firstIndex(where: { $0.key == "songs" }), source != to else { return }
        let had = sections[at]
        guard had.items.indices.contains(source), had.items.indices.contains(to) else { return }
        shift("songs", from: source, to: to)
        if stale { unsent.append((source, to)) } else { send(had, source, to) }
    }

    /// Sends the move of row `source` of `had`, the rows as read, to `to`.
    private func send(_ had: Section, _ source: Int, _ to: Int) {
        let held = list, index = Int32(had.items[source].index), target = Int32(had.items[to].index)
        (moving, stale) = (true, true)
        PlaylistEdits.send({ nori_ios_playlist_move(held, index, target) }, ready: { preview in
            // Other libraries have no projected page: theirs is read again once the move is done.
            if preview { self.moving = false }
        }) { (r: Result<Bool, BridgeFailure>, preview) in
            if !preview { self.moving = false }
            if case .failure(let e) = r {
                self.unsent = []
                if !preview, held == self.list, let at = self.sections.firstIndex(where: { $0.key == "songs" }) {
                    withAnimation(Theme.shared.motion) { self.sections[at] = had }
                }
                Nori.shared.say(Say.failure(e, during: Say.couldNotEditPlaylist))
            }
        }
    }

    /// The page's cover: its head's, a mix's first.
    var cover: String {
        let own = head["c"] as? String ?? ""
        return !own.isEmpty ? own : (head["covers"] as? [String])?.first ?? ref.cover
    }

    /// Wears the cover's colors, the first it had for an album, artist or playlist (`nori_ios_page_tint`).
    func dye() {
        let lead = cover
        guard headed, !lead.isEmpty, dyed == nil || nori_ios_page_tint(kind, arg, measured, lead) != 0 else { return }
        measured = lead
        Task {
            let found = await Theme.shared.dyed(lead)
            guard measured == lead, found != dyed else { return }
            withAnimation(Theme.shared.fade) { dyed = found }
        }
    }

    /// The theme moved: the cover's colors are measured again on the new paper.
    func redye() {
        dyed = nil
        measured = ""
        dye()
    }

    // MARK: words

    var name: String {
        switch head["k"] as? String {
        case "mix": return Say.mix(head["n"] as? Int ?? -1)
        case "smart":
            let named = head["t"] as? String ?? ""
            return named.isEmpty ? Say.smart(head["n"] as? Int ?? -1) : named
        case "decade": return Say.decade(head["y"] as? Int ?? 0)
        default: return head["t"] as? String ?? ref.title
        }
    }

    /// "2019 · 8 songs · 36:28"; an artist's "14 releases · 162 songs".
    var line: String {
        let n = head["n"] as? Int ?? 0, seconds = head["sec"] as? Int ?? 0
        switch subject {
        case "artist":
            let songs = head["albumSongs"] as? Int ?? 0, own = head["ns"] as? Int ?? 0
            let bits = [n > 0 ? Say.releases(n) : nil, songs > 0 ? Say.songs(songs) : nil].compactMap { $0 }
            return bits.isEmpty ? (own > 0 ? Say.songs(own) : "") : bits.joined(separator: " · ")
        case "mix", "smart":
            let count = head["count"] as? Int ?? 0
            return count > 0 ? Say.listCaption(count, seconds) : ""
        default:
            let year = head["y"] as? Int ?? 0
            let format = head["format"] as? String ?? ""
            let counted = n > 0 || ofPlaylist && head["n"] is Int && head["filling"] as? Bool != true
            return [year > 0 && head["k"] as? String != "decade" ? "\(year)" : nil, counted ? Say.songs(n) : nil, seconds > 0 ? Fmt.clock(ms: seconds * 1000) : nil, format.isEmpty ? nil : format].compactMap { $0 }.joined(separator: " · ")
        }
    }

    /// An album's line, the full one first, then what is left where it does not fit (Android's `albumCaptions`).
    var captions: [String] {
        guard numbered, head["sec"] != nil else { return [] }
        let text = { (key: String) in (self.head[key] as? String).flatMap { $0.isEmpty ? nil : $0 } }
        let year = (head["y"] as? Int).flatMap { $0 > 0 ? "\($0)" : nil }, count = Say.songs(head["n"] as? Int ?? 0), time = Fmt.clock(ms: (head["sec"] as? Int ?? 0) * 1000)
        let format = text("format"), codec = text("codec"), explicit = head["explicit"] as? Bool == true ? L("explicit") : nil
        let line = { (fields: [String?], dot: String) in fields.compactMap { $0 }.joined(separator: dot) }, thin = "\u{2009}·\u{2009}"
        return [line([year, count, time, format, explicit], " · "), line([year, count, time, codec, explicit], thin), line([count, time, format, explicit], thin),
                line([count, time, codec, explicit], thin), line([count, codec, explicit], thin), explicit ?? format ?? count, explicit ?? codec ?? time]
    }

    /// What is known of the album, for its details.
    var details: [(String, String)] {
        let rows: [(String, String)] = [
            (L("Album"), head["t"] as? String ?? ""), (L("Artist"), head["s"] as? String ?? ""), (L("Year"), (head["y"] as? Int).flatMap { $0 > 0 ? "\($0)" : nil } ?? ""), (L("Genre"), head["g"] as? String ?? ""),
            (L("Songs"), "\(head["n"] as? Int ?? 0)"), (L("Duration"), Fmt.clock(ms: (head["sec"] as? Int ?? 0) * 1000)), (L("Quality"), (head["formats"] as? [String] ?? []).joined(separator: "\n")),
        ]
        return rows.filter { !$0.1.isEmpty }
    }

    // MARK: playing

    /// Play's and Shuffle's state against the queue now (`nori_ios_hero`).
    var heroBits: Int32 {
        // Emptied while its songs play on from the queue, it has nothing to pause or start.
        if vacant { return 0 }
        let now = Nori.shared.now
        return nori_ios_hero(kind, arg, now.playing ? 1 : 0, now.buffering ? 1 : 0)
    }

    func press(shuffle: Bool) {
        guard !vacant else { return }
        // What plays from it is paused while it is still being read, too.
        if (heroBits >> (shuffle ? 4 : 6)) & 3 == 1 { return nori_ios_toggle() }
        guard !sections.isEmpty else { return }
        if ofArtist { nori_ios_play_collection(kind, arg, shuffle ? 1 : 0) } else { nori_ios_play_list(list, 0, shuffle ? 1 : 0) }
        Haptics.tap()
    }
}

/// Shelves opened in full, kept while their pages may show them.
@MainActor enum Shelves {
    private static var kept: [String: [Section]] = [:]
    static func keep(_ s: Section) -> String {
        let id = UUID().uuidString
        kept[id] = [Section(key: s.key, grid: true, items: s.items, title: "", raw: s.raw)]
        return id
    }
    static func at(_ id: String) -> [Section] { kept[id] ?? [] }
}

/// A setting's stored value and a change to it, by the name the core keeps it under.
@MainActor enum Setting {
    private static var read: (Int, [String: String]) = (-1, [:])

    /// A setting as it is stored. A view that reads one is drawn again as settings change.
    static func value(_ name: String) -> String? {
        let now = Nori.shared.changes.settings
        if read.0 != now {
            guard let values = takenValue(nori_ios_settings()) as? [String: String], !values.isEmpty else { return nil }
            read = (now, values)
        }
        return read.1[name]
    }

    static func set(_ name: String, _ value: String) {
        _ = nori_ios_set(name, value)
        Nori.shared.settingsChanged()
    }

    static var offline: Bool {
        get { value("offlineMode") == "true" }
        set {
            set("offlineMode", newValue ? "true" : "false")
            Nori.shared.downloadsChanged()
        }
    }
}
