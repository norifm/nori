import UIKit

/// One row of a page answer: a song, album, artist, playlist or genre.
struct Item {
    let kind: String
    let id: String
    /// A song's source and id as one text (`key`): what tells it apart in the queue and the player.
    let key: String
    /// What names the item to the library: its id, with where it is kept when that is not the profile's
    /// own source (`ref`).
    let ref: String
    /// The name of the source a playlist is kept in, in a profile of several sources (`on`).
    let on: String
    /// Its source's circle, where the library marks it beside a look-alike of another source (`mark`).
    let mark: Mark?

    struct Mark {
        let icon: ProfileIcon
        let letter: String
    }
    let title: String
    let subtitle: String
    let cover: String
    let seconds: Int
    let index: Int
    let count: Int
    let year: Int
    let external: Bool
    /// A radio station: it runs on without an end, and has no pages or seal.
    let station: Bool
    let disabled: Bool
    let starred: Bool
    let track: Int
    let disc: Int
    let album: String
    let albumId: String
    let artistId: String
    /// A mix tile's covers, up to four.
    let covers: [String]
    /// A running download: whole percent (-1 unknown), bytes a second (0 unknown), seconds left (-1).
    let progress: (percent: Int, speed: Int, left: Int)?
    /// In a jam's queue: who asked for the song, where someone did.
    let by: String
    /// A song's download mark (`dl`): 0 none, 1 on its way, 2 downloaded.
    let download: Int
    let downloadFailure: (kind: Int32, detail: String?)?

    init(_ d: [String: Any]) {
        by = d["by"] as? String ?? ""
        download = d["dl"] as? Int ?? 0
        downloadFailure = (d["downloadFailure"] as? Int32).map { ($0, d["downloadDetail"] as? String) }
        progress = (d["pct"] as? Int).map { ($0, d["bps"] as? Int ?? 0, d["eta"] as? Int ?? -1) }
        covers = d["covers"] as? [String] ?? []
        kind = d["k"] as? String ?? ""
        id = d["id"] as? String ?? ""
        key = d["key"] as? String ?? id
        ref = d["ref"] as? String ?? id
        on = d["on"] as? String ?? ""
        mark = (d["mark"] as? [String: Any]).flatMap { m in
            (m["icon"] as? String).flatMap(ProfileIcon.init(rawValue:)).map { Mark(icon: $0, letter: m["letter"] as? String ?? "") }
        }
        title = d["t"] as? String ?? ""
        cover = d["c"] as? String ?? ""
        seconds = d["d"] as? Int ?? 0
        index = d["i"] as? Int ?? 0
        count = d["n"] as? Int ?? 0
        year = d["y"] as? Int ?? 0
        external = d["x"] as? Bool ?? false
        station = d["station"] as? Bool ?? false
        disabled = d["disabled"] as? Bool ?? false
        starred = d["st"] as? Bool ?? false
        track = d["n"] as? Int ?? 0
        disc = d["disc"] as? Int ?? 0
        album = d["a"] as? String ?? ""
        albumId = d["albumId"] as? String ?? ""
        artistId = d["artistId"] as? String ?? ""
        if let s = d["s"] as? String {
            subtitle = s
        } else {
            subtitle = ""
        }
    }
}

struct Section {
    let key: String
    let grid: Bool
    let items: [Item]
    /// A source's own title for it (its feed's shelves, an artist's shelf); empty: the key's words.
    var title = ""
    /// The section as answered, for what only some carry (an artist shelf's `artistId`, a release's `kind`).
    var raw: [String: Any] = [:]
}

/// A page answer: sections, an optional header, or an error code.
struct PageAnswer {
    let sections: [Section]
    let head: [String: Any]
    let error: Int32?
    let detail: String
    /// The handle of its songs as kept (`list`), 0 for an answer that keeps none.
    let list: UInt64
    let raw: [String: Any]

    /// Sections in hand, without a read.
    init(sections given: [Section]) {
        list = 0
        raw = [:]
        head = [:]
        error = nil
        detail = ""
        sections = given
    }

    init(_ d: [String: Any]) {
        raw = d
        list = (d["list"] as? NSNumber)?.uint64Value ?? 0
        head = d["head"] as? [String: Any] ?? [:]
        error = (d["error"] as? Int).map { Int32($0) }
        detail = d["detail"] as? String ?? ""
        sections = (d["sections"] as? [[String: Any]] ?? []).map {
            Section(
                key: $0["key"] as? String ?? "",
                grid: $0["grid"] as? Bool ?? false,
                items: ($0["items"] as? [[String: Any]] ?? []).map(Item.init),
                title: $0["title"] as? String ?? "",
                raw: $0
            )
        }
    }
}

/// The player's state, as the library codes it (`STATE_` in crates/ios/src/session.rs).
enum PlayState: Int {
    case idle = 0, playing, paused, ended
}

/// What plays now.
struct Now {
    var state = PlayState.idle
    var index: Int = -1
    var ms: Int = 0
    var pace: Double = 1
    var repeatMode: Int = 0
    var shuffle = false
    var length = 0
    var song: Item?
    var suffix = ""
    var kbps = 0
    var hz = 0
    var bits = 0
    var stamp = Date()
    var mixing = false
    /// The mix planned out of the song on the seek bar: its start and end, 0 to 1.
    var mixOut: (Double, Double)?
    /// Waiting for bytes after a seek or open: the place stands still until sound is heard again.
    var buffering = false
    /// Another device plays, and this is its music: its name and kind (`DeviceKind`).
    var device: String?
    var deviceKind = 0
    /// Remote control is on: the music can move to the account's other devices.
    var remote = false
    /// The other device's volume in percent, when music plays there and it can be set.
    var volume: Int?
    /// The jam's music, this iPod a guest in it: the host's, which nothing here controls.
    var jam = false
    /// The devices sheet offers offline mode's switch: something is downloaded, or the mode is on.
    var offline = false
    /// The lock screen shows it: not while another device plays (`Playback::shown_to_system`).
    var system = false

    /// Paused while the fade is still heard: the place runs on this long after `stamp`.
    var fadingMs = 0

    var playing: Bool { state == .playing }

    /// The place runs on: playing and not buffering, or paused while the fade is still heard.
    var moving: Bool { (playing && !buffering) || Date().timeIntervalSince(stamp) * 1000 < Double(fadingMs) }

    /// The position extrapolated from the last read while it runs on.
    var position: Int {
        let since = Date().timeIntervalSince(stamp) * 1000
        return ms + Int((playing && !buffering ? since : min(since, Double(fadingMs))) * pace)
    }
}

/// What the open profile offers (`nori_ios_rules`): a jam guest's asks the host for what it plays, and has
/// nothing of the account's (hearts, playlists, downloads, its settings).
struct Rules {
    var asks = false
    var account = true
    var playlists = true
    var downloads = true
    /// Songs carry hearts (an account's, or a provider account's likes).
    var stars = true
    /// Home is the source's own feed.
    var feed = false
    /// The library's sections, as the core's LibrarySection numbers.
    var sections: Set<Int> = Set(0...12)
    /// The parts of the settings it opens, as the core's SettingsPart numbers (1: the server's own options).
    var settings: Set<Int> = Set(0...10)

    init() {}

    init(_ d: [String: Any]) {
        asks = d["asks"] as? Bool ?? false
        account = d["account"] as? Bool ?? true
        playlists = d["playlists"] as? Bool ?? account
        downloads = d["downloads"] as? Bool ?? account
        stars = d["stars"] as? Bool ?? account
        feed = d["feed"] as? Bool ?? false
        sections = Set(d["sections"] as? [Int] ?? [])
        settings = Set(d["settings"] as? [Int] ?? [])
    }
}

/// The jam this iPod is a guest in (`nori_ios_jam`).
struct Jam {
    let host: String
    let listeners: [String]
    /// Who joined is known: a guest hears it once it is in.
    let listsPeople: Bool
    /// The songs it asked for that wait for the host, by id.
    let asked: Set<String>
    let asks: [Item]
    /// 0 only shown, 1 playing here, 2 asked but the host lets no one, 3 asked but the server lets no guest.
    let listening: Int
    /// What its play, skip and seek controls reach by its role: 0 offered not, 1 this iPod's own
    /// listening, 2 the host's playback.
    let play: Int
    let skip: Int
    let seek: Int
    /// What the play button shows.
    let playing: Bool
    /// Paused here while the jam plays on: play joins it again.
    let pausedHere: Bool
    /// The network does not bring the jam's song here: tried again until it does.
    let musicWaits: Bool
    /// The line under the jam: 0 none, 1 waiting to be let in, 2 the host is gone, 3 paused by the host,
    /// 4 away from the host's network its songs need `plugin`.
    let note: Int
    /// The host's plugin, by name, this iPod would need away from the host's network.
    let plugin: String
    /// The host's songs this iPod can't get, by id: skipped here.
    let unplayable: Set<String>
    /// Who knocks under Ask me first, for this iPod to let in while it is an admin.
    let knocking: [(id: String, name: String)]

    init(_ d: [String: Any]) {
        host = d["host"] as? String ?? ""
        listeners = d["listeners"] as? [String] ?? []
        listsPeople = d["listsPeople"] as? Bool ?? false
        asked = Set(d["asked"] as? [String] ?? [])
        asks = (d["asks"] as? [[String: Any]] ?? []).map { Item($0.merging(["k": "song"]) { a, _ in a }) }
        listening = d["listening"] as? Int ?? 0
        play = d["play"] as? Int ?? 0
        skip = d["skip"] as? Int ?? 0
        seek = d["seek"] as? Int ?? 0
        playing = d["playing"] as? Bool ?? false
        pausedHere = d["pausedHere"] as? Bool ?? false
        musicWaits = d["musicWaits"] as? Bool ?? false
        note = d["note"] as? Int ?? 0
        plugin = d["plugin"] as? String ?? ""
        unplayable = Set(d["unplayable"] as? [String] ?? [])
        knocking = (d["knocking"] as? [[String: Any]] ?? []).map { (id: $0["id"] as? String ?? "", name: $0["name"] as? String ?? "") }
    }

    var strip: String {
        if pausedHere { return Say.jamPausedHere }
        if musicWaits { return Say.waitingForServer }
        if !listsPeople { return Say.jamOutside(waits: note == 1) }
        return listening == 0 ? "Jam · \(host) · \(Say.jamNotPlayingHere)" : Say.jamStrip(host, listeners.count)
    }
}

private func json(_ text: UnsafePointer<CChar>) -> [String: Any] {
    let data = Data(bytes: text, count: strlen(text))
    return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] ?? [:]
}

/// Reads a string this library hands out and frees it.
func taken(_ p: UnsafeMutablePointer<CChar>?) -> String? {
    guard let p else { return nil }
    let s = String(cString: p)
    nori_ios_free(p)
    return s
}

func takenJSON(_ p: UnsafeMutablePointer<CChar>?) -> Any? {
    guard let text = taken(p), let data = text.data(using: .utf8) else { return nil }
    return try? JSONSerialization.jsonObject(with: data)
}

/// A failed action's code and safe detail. An absent code means the action could not start.
struct BridgeFailure: Error {
    let code: Int32?
    let detail: String?
}

/// Runs `work` off the main thread and hands its answer to `done` on it.
func off<T>(_ work: @escaping () -> T, _ done: @escaping (T) -> Void) {
    DispatchQueue.global(qos: .userInitiated).async {
        let answer = work()
        DispatchQueue.main.async { done(answer) }
    }
}

func takeAction<T>(_ p: UnsafeMutablePointer<CChar>?) -> Result<T, BridgeFailure> {
    let answer = takenJSON(p) as? [String: Any] ?? [:]
    if let code = answer["error"] as? Int32 {
        return .failure(BridgeFailure(code: code, detail: answer["detail"] as? String))
    }
    if let value = answer["value"] as? T { return .success(value) }
    return .failure(BridgeFailure(code: nil, detail: nil))
}

extension Notification.Name {
    /// The playing song, state or place changed: read `Core.shared.now`.
    static let noriNow = Notification.Name("noriNow")
    /// A heart was set or cleared: every heart on screen paints again.
    static let noriFavorites = Notification.Name("noriFavorites")
    /// Imported playlists synced by themselves.
    static let noriPlaylists = Notification.Name("noriPlaylists")
    /// Downloads were removed: pages showing them read again.
    static let noriDownloads = Notification.Name("noriDownloads")
    /// A session opened.
    static let noriOpened = Notification.Name("noriOpened")
    /// The account's other devices changed (remote control): read them again.
    static let noriDevices = Notification.Name("noriDevices")
    /// Lyrics came for the song in `object`.
    static let noriLyrics = Notification.Name("noriLyrics")
    /// The jam this iPod is a guest in changed: read `Core.shared.jam`.
    static let noriJam = Notification.Name("noriJam")
}

/// The library's callbacks, delivered on the main thread, and the requests that wait for them.
final class Core {
    static let shared = Core()

    private(set) var now = Now()
    private var nextToken: UInt64 = 1
    private var pages: [UInt64: (PageAnswer) -> Void] = [:]
    private var covers: [UInt64: (UIImage?, Bool) -> Void] = [:]
    private let lock = NSLock()
    private var systemVolume: SystemVolume?

    var isOpen: Bool { nori_ios_is_open() != 0 }

    /// The profile in use when it did not open: its name and why. Pages say so, with Try Again, until it opens.
    private(set) var unopened: (name: String, reason: String)?

    /// Opens the active saved profile: nil once it did, else why not, worded. Blocks: off the main thread.
    static func open() -> String? {
        dataDirectory().path.withCString { unopened(nori_ios_open($0, nil)) }
    }

    /// Why a profile did not open, worded, from an open's `{kind, said}`; nil once it opened.
    private static func unopened(_ answer: UnsafeMutablePointer<CChar>?) -> String? {
        guard let failed = takenJSON(answer) as? [String: Any] else { return nil }
        return Say.unopened(kind: failed["kind"] as? String ?? "", said: failed["said"] as? String ?? "")
    }

    /// The profile in use, `name`, did not open, for `reason`: the pages say so. Main thread.
    func notOpened(_ name: String, _ reason: String) {
        unopened = (name, reason)
        NotificationCenter.default.post(name: .noriOpened, object: nil)
    }

    /// Opens the profile that did not open again (Try Again): as at a start once it does, else why not still.
    func retryOpen() {
        guard let name = unopened?.name else { return }
        DispatchQueue.global(qos: .userInitiated).async {
            guard let failed = Core.open() else { return Core.tookOpen() }
            DispatchQueue.main.async { self.notOpened(name, failed) }
        }
    }

    /// A session opened: nori's language and look are taken from it, then the pages read it. Off the main thread.
    static func tookOpen() {
        let mode = SettingsPage.value("theme") ?? Theme.mode
        let season = SettingsPage.value("season") ?? Theme.season
        DispatchQueue.main.async {
            let langChanged = Say.refreshLanguage()
            if Theme.keep(mode: mode, season: season) || langChanged { (UIApplication.shared.delegate as? AppDelegate)?.restyle() }
            Core.shared.opened()
        }
    }

    /// What the open profile offers, read as it opens.
    private(set) var rules = Rules()
    /// The jam this iPod is a guest in, read as it changes.
    private(set) var jam: Jam?
    /// A link opened before a session was: taken once one is.
    var linkWaiting: String?
    /// Upgrade notice. 0 none, 1 legacy devices, 2 an existing sync group.
    private(set) var moved = 0
    private var movedAsked = false

    /// Asks once a run whether Your devices owes the notice after the update.
    func askMoved() {
        guard !movedAsked else { return }
        movedAsked = true
        nori_ios_moved_notice()
    }

    /// Whether the song is one this guest asked for and the host has yet to take.
    func isAsked(_ item: Item) -> Bool { item.kind == "song" && jam?.asked.contains(item.id) == true }

    private func readJam() {
        jam = (takenJSON(nori_ios_jam()) as? [String: Any]).map(Jam.init)
        NotificationCenter.default.post(name: .noriJam, object: nil)
    }

    /// The library's code for an item's kind: song 1, album 2, artist 3.
    private func starKind(_ item: Item) -> Int32 {
        switch item.kind {
        case "album": return 2
        case "artist": return 3
        case "playlist": return 4
        default: return 1
        }
    }

    /// Whether the item shows starred: the session's word over its record.
    func isFavorite(_ item: Item) -> Bool {
        item.ref.withCString { nori_ios_starred(starKind(item), $0, item.starred ? 1 : 0) } != 0
    }

    /// Hearts (or un-hearts) a song, album, artist or playlist; the hearts are drawn again once it is marked.
    func favorite(_ item: Item, _ on: Bool) {
        item.ref.withCString { nori_ios_star(starKind(item), $0, on ? 1 : 0) }
    }

    func start(in window: UIWindow) {
        systemVolume = SystemVolume(in: window)
        nori_ios_on_report { report in
            guard let r = report?.pointee else { return }
            let kind = r.kind
            let text = r.text.map { String(cString: $0) } ?? ""
            let id = r.id.map { String(cString: $0) } ?? ""
            let flag = r.flag
            let count = r.index
            let ms = r.ms
            DispatchQueue.main.async { Core.shared.reported(kind: kind, id: id, text: text, flag: flag, count: count, ms: ms) }
        }
        nori_ios_on_page { token, text in
            guard let text else { return }
            let answer = PageAnswer(json(text))
            DispatchQueue.main.async { Core.shared.answered(token, answer) }
        }
        nori_ios_on_cover { token, width, height, rgba, len, owner, standIn in
            let image = Core.image(width: Int(width), height: Int(height), rgba: rgba, len: len, owner: owner)
            // A picture kept in memory comes at once, on the main thread that asked: drawn in the same pass.
            if Thread.isMainThread {
                Core.shared.painted(token, image, standIn: standIn)
            } else {
                DispatchQueue.main.async { Core.shared.painted(token, image, standIn: standIn) }
            }
        }
    }

    func token() -> UInt64 {
        lock.lock()
        defer { lock.unlock() }
        nextToken += 1
        return nextToken
    }

    /// Reads a page; `answer` runs on the main thread for each answer that comes.
    @discardableResult
    func read(_ kind: Int32, _ arg: String = "", token: UInt64? = nil, answer: @escaping (PageAnswer) -> Void) -> UInt64 {
        let t = token ?? self.token()
        pages[t] = answer
        arg.withCString { nori_ios_read(t, kind, $0) }
        return t
    }

    /// The next page of the list read with `token`, if the core says one is to be read.
    func readMore(_ kind: Int32, _ arg: String, token: UInt64, answer: @escaping (PageAnswer) -> Void) {
        pages[token] = answer
        arg.withCString { nori_ios_read_more(token, kind, $0) }
    }

    /// Measures cover `id`'s page colors (`nori_ios_cover_look`) on the season's paper; `done` runs on the
    /// main thread with them, or with nil for a cover that does not load. Measured once per cover and look.
    func coverLook(_ id: String, done: @escaping (PageLook?) -> Void) {
        let key = "\(id) \(Theme.mode) \(Theme.look.worn.page)"
        if let kept = looks[key] { return done(kept) }
        var light = Theme.look.light, dark = Theme.look.dark
        let t = token()
        pages[t] = { [weak self] a in
            self?.pages[t] = nil
            let look = PageLook(a.raw)
            if let look { self?.looks[key] = look }
            done(look)
        }
        id.withCString { nori_ios_cover_look(t, $0, &light, &dark, Theme.look.dark_theme) }
    }

    private var looks: [String: PageLook] = [:]

    /// Stops listening for a page's answers.
    func forget(_ token: UInt64) {
        pages[token] = nil
    }

    /// Cover `id` at `px`: `done` gets the picture the core picks to stand in while it comes (`standIn`),
    /// then the cover's own, or nil; one kept in memory comes before this returns.
    func cover(_ id: String, px: Int, done: @escaping (UIImage?, _ standIn: Bool) -> Void) -> UInt64? {
        guard !id.isEmpty else { return nil }
        let t = token()
        covers[t] = done
        id.withCString { nori_ios_cover(t, $0, UInt32(px)) }
        return t
    }

    /// Cover `index` of the first run's AutoMix question (`nori_ios_setup_covers`) at `px`.
    func setupCover(_ index: Int, px: Int, done: @escaping (UIImage?) -> Void) {
        let t = token()
        covers[t] = { image, _ in done(image) }
        nori_ios_setup_cover(t, UInt32(index), UInt32(px))
    }

    func cancelCover(_ token: UInt64) {
        covers[token] = nil
        nori_ios_cover_cancel(token)
    }

    /// Reads what plays now and tells the screens.
    func refresh() {
        var n = Now()
        guard let d = takenJSON(nori_ios_now()) as? [String: Any] else {
            now = n
            NotificationCenter.default.post(name: .noriNow, object: nil)
            return
        }
        n.state = PlayState(rawValue: d["state"] as? Int ?? 0) ?? .idle
        n.index = d["index"] as? Int ?? -1
        n.ms = d["ms"] as? Int ?? 0
        n.fadingMs = d["fadingMs"] as? Int ?? 0
        n.pace = d["pace"] as? Double ?? 1
        n.mixing = d["mixing"] as? Bool ?? false
        if let m = d["mixOut"] as? [Double], m.count == 2 { n.mixOut = (m[0], m[1]) }
        n.repeatMode = d["repeat"] as? Int ?? 0
        n.shuffle = d["shuffle"] as? Bool ?? false
        n.length = d["len"] as? Int ?? 0
        n.song = (d["song"] as? [String: Any]).map(Item.init)
        n.suffix = d["suffix"] as? String ?? ""
        n.kbps = d["kbps"] as? Int ?? 0
        n.hz = d["hz"] as? Int ?? 0
        n.bits = d["bits"] as? Int ?? 0
        n.device = d["device"] as? String
        n.deviceKind = d["kind"] as? Int ?? 0
        n.remote = d["remote"] as? Bool ?? false
        n.volume = d["volume"] as? Int
        n.jam = d["jam"] as? Bool ?? false
        n.offline = d["offline"] as? Bool ?? false
        n.system = d["system"] as? Bool ?? false
        n.buffering = d["buffering"] as? Bool ?? false
        n.stamp = Date()
        now = n
        NotificationCenter.default.post(name: .noriNow, object: nil)
    }

    /// Closes the open session and opens the active saved profile in its place, as at a start once it does
    /// (`tookOpen`). One that did not open shows its name and why over the pages, with Try Again; none saved,
    /// the pages say so. nil once it opened or none is saved, else why not, worded. Blocks: off the main thread.
    @discardableResult
    static func reopen() -> String? {
        let dir = dataDirectory().path
        guard let failed = dir.withCString({ unopened(nori_ios_reopen($0)) }) else {
            tookOpen()
            return nil
        }
        let active = dir.withCString { takenJSON(nori_ios_active($0)) } as? [String: Any]
        guard active?.isEmpty != true else {
            DispatchQueue.main.async { Core.shared.opened() }
            return nil
        }
        DispatchQueue.main.async { Core.shared.notOpened(active?["label"] as? String ?? "", failed) }
        return failed
    }

    func opened() {
        unopened = nil
        CoverCache.profileOpened()
        rules = (takenJSON(nori_ios_rules()) as? [String: Any]).map(Rules.init) ?? Rules()
        refresh()
        readJam()
        NotificationCenter.default.post(name: .noriOpened, object: nil)
        if let link = linkWaiting {
            linkWaiting = nil
            (UIApplication.shared.delegate as? AppDelegate)?.linkOpened(link)
        }
    }

    /// Opens the active profile in place of the open one, a jam joined or left, and says `note` once open.
    private func switchProfile(_ note: String?) {
        DispatchQueue.global(qos: .userInitiated).async {
            guard Core.reopen() == nil, let note else { return }
            DispatchQueue.main.async { Toast.show(note) }
        }
    }

    private func reported(kind: Int32, id: String, text: String, flag: Int32, count: Int32, ms: Int64) {
        switch kind {
        case NORI_REPORT_STATE, NORI_REPORT_SONG, NORI_REPORT_LOOPED, NORI_REPORT_POSITION, NORI_REPORT_BUFFERING,
             NORI_REPORT_MIXING, NORI_REPORT_MIX_OUT, NORI_REPORT_PLACED, NORI_REPORT_STOPPED, NORI_REPORT_TITLE:
            refresh()
        case NORI_REPORT_REMOTE:
            refresh()
            readJam()
            NotificationCenter.default.post(name: .noriDevices, object: nil)
        case NORI_REPORT_JAM_JOINED where flag == NORI_JAM_ENDED:
            Toast.show(Say.jamInviteEnded)
        case NORI_REPORT_JAM_JOINED where flag == NORI_JAM_JOINED:
            switchProfile(nil)
        case NORI_REPORT_JAM_JOINED:
            Toast.show(Say.jamJoinFailed(flag, code: count, detail: text))
        case NORI_REPORT_JAM_KNOCK:
            Toast.show(Say.jamKnocking(text))
        case NORI_REPORT_JAM_LEFT:
            switchProfile(count == 0 ? Say.jamLeft : Say.jamEnded(text))
        case NORI_REPORT_SYNC where flag == NORI_SYNC_PROFILES && count != 0:
            switchProfile(nil)
            NotificationCenter.default.post(name: .noriSync, object: nil)
        case NORI_REPORT_SYNC where flag == NORI_SYNC_MOVED:
            moved = Int(count)
            NotificationCenter.default.post(name: .noriSync, object: nil)
        case NORI_REPORT_SYNC where flag == NORI_SYNC_EVENT:
            let e = (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any] ?? [:]
            let field = { (key: String) in e[key] as? String ?? "" }
            switch field("kind") {
            case "Conflict":
                askUseOther(id: field("id"), title: Say.syncConflict(field("profile"), kept: field("kept"), other: field("other")), action: Say.syncUseOther)
            case "RemovedWhileChanged":
                askUseOther(id: field("id"), title: Say.syncRemovedWhileChanged(field("profile"), removed: field("removed"), changed: field("changed")), action: Say.syncRestore)
            case "CertificateDropped":
                Toast.show(Say.syncCertificateDropped(field("profile")))
            case "Unpaired":
                // It stands until OK closes it, as at the next launch until then.
                (UIApplication.shared.delegate as? AppDelegate)?.sayUnpaired()
            default:
                if let words = Say.syncEvent(field("kind"), name: field("name"), refused: field("refused")) { Toast.show(words) }
            }
        case NORI_REPORT_SYNC:
            NotificationCenter.default.post(name: .noriSync, object: nil)
        case NORI_REPORT_SUPPORT:
            NotificationCenter.default.post(name: .noriSupport, object: SupportAnswer(flag: flag, text: text, index: Int(count)))
        case NORI_REPORT_VOLUME:
            systemVolume?.set(Float(ms) / 1000)
        case NORI_REPORT_ERROR:
            Toast.show(Say.playbackError(flag))
        case NORI_REPORT_WAITING where flag != 0:
            Toast.show(Say.waitingForServer)
        case NORI_REPORT_NOTE:
            if let words = Say.note(flag, Int(count), text) {
                Toast.show(words)
            }
        case NORI_REPORT_LYRICS:
            NotificationCenter.default.post(name: .noriLyrics, object: id)
        case NORI_REPORT_STARRED:
            refresh()
            NotificationCenter.default.post(name: .noriFavorites, object: nil)
        case NORI_REPORT_IMPORTED:
            NotificationCenter.default.post(name: .noriPlaylists, object: nil)
        case NORI_REPORT_CURVE:
            askCurve(text, offered: flag != 0)
        case NORI_REPORT_ANALYSIS_OFFER:
            askAnalysis(songs: Int(count), minutes: Int(ms), changed: flag != 0)
        case NORI_REPORT_DOWNLOAD_ASK:
            askDownload(songs: Int(count), bytes: Int(ms), free: Int(text), fits: flag != 0)
        default:
            break
        }
    }

    /// An AutoEQ curve for the output just attached: offered (Apply answers it) or already applied (Undo
    /// answers it). Either way `nori_ios_curve_answer` is the answer.
    private func askCurve(_ curve: String, offered: Bool) {
        var top = UIApplication.shared.keyWindow?.rootViewController
        while let next = top?.presentedViewController { top = next }
        guard let shown = top else { return }
        let ask = UIAlertController(title: offered ? Say.curveOffered : Say.curveApplied, message: curve, preferredStyle: .alert)
        ask.addAction(UIAlertAction(title: offered ? Say.curveApply : Say.curveUndo, style: .default) { _ in nori_ios_curve_answer() })
        ask.addAction(UIAlertAction(title: offered ? Say.curveNotNow : Say.curveKeep, style: .cancel))
        shown.present(ask, animated: true)
    }

    /// Sync kept one side of synced profile `id`: `action` takes the other.
    private func askUseOther(id: String, title: String, action: String) {
        var top = UIApplication.shared.keyWindow?.rootViewController
        while let next = top?.presentedViewController { top = next }
        guard let shown = top else { return }
        let ask = UIAlertController(title: title, message: nil, preferredStyle: .alert)
        ask.addAction(UIAlertAction(title: Say.syncKeep, style: .cancel))
        ask.addAction(UIAlertAction(title: action, style: .default) { _ in nori_ios_sync_use_other(id) })
        shown.present(ask, animated: true)
    }

    /// Downloaded songs offered an analysis: why, how long and what it costs; Analyze reads them back.
    private func askAnalysis(songs: Int, minutes: Int, changed: Bool) {
        var top = UIApplication.shared.keyWindow?.rootViewController
        while let next = top?.presentedViewController { top = next }
        guard let shown = top else { return }
        let ask = UIAlertController(title: Say.analysisOfferTitle(songs), message: Say.analysisOfferText(minutes: minutes, changed: changed), preferredStyle: .alert)
        ask.addAction(UIAlertAction(title: Say.analysisOfferNo, style: .cancel))
        ask.addAction(UIAlertAction(title: Say.analysisOfferYes, style: .default) { _ in nori_ios_analyse_downloads() })
        shown.present(ask, animated: true)
    }

    /// A download of many or big songs: how many, what they take and the room for them; Download starts it.
    private func askDownload(songs: Int, bytes: Int, free: Int?, fits: Bool) {
        var top = UIApplication.shared.keyWindow?.rootViewController
        while let next = top?.presentedViewController { top = next }
        guard let shown = top else { return }
        let ask = UIAlertController(title: Say.downloadAskTitle(songs), message: Say.downloadAskText(bytes: bytes, free: free, fits: fits), preferredStyle: .alert)
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel) { _ in nori_ios_download_answer(0) })
        ask.addAction(UIAlertAction(title: Say.download, style: .default) { _ in
            nori_ios_download_answer(1)
            NotificationCenter.default.post(name: .noriDownloads, object: nil)
        })
        shown.present(ask, animated: true)
    }

    private func answered(_ token: UInt64, _ answer: PageAnswer) {
        pages[token]?(answer)
    }

    private func painted(_ token: UInt64, _ image: UIImage?, standIn: Bool) {
        if standIn {
            covers[token]?(image, true)
            return
        }
        guard let done = covers.removeValue(forKey: token) else { return }
        done(image, false)
    }

    /// A picture drawn straight from the library's pixels; `owner` is let go when the picture is.
    private static func image(width: Int, height: Int, rgba: UnsafePointer<UInt8>?, len: Int, owner: UnsafeMutableRawPointer?) -> UIImage? {
        guard let rgba, width > 0, height > 0, len >= width * height * 4,
              let provider = CGDataProvider(dataInfo: owner, data: rgba, size: width * height * 4,
                                            releaseData: { info, _, _ in nori_ios_cover_release(info) }) else {
            nori_ios_cover_release(owner)
            return nil
        }
        // From here the provider owns `owner`, failed picture or not.
        guard let cg = CGImage(
                width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
                provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent
              ) else { return nil }
        return UIImage(cgImage: cg, scale: UIScreen.main.scale, orientation: .up)
    }
}

/// A one-line message over the tab bar for two seconds.
enum Toast {
    private static weak var shown: UILabel?

    static func show(_ text: String) {
        guard let window = UIApplication.shared.keyWindow else { return }
        shown?.removeFromSuperview()
        let label = PaddedLabel()
        label.text = text
        label.textColor = Theme.label
        label.backgroundColor = Theme.row
        label.font = Fonts.font(14, .regular, .footnote)
        label.adjustsFontForContentSizeCategory = true
        label.numberOfLines = 2
        label.textAlignment = .center
        label.layer.borderWidth = hairlineWidth
        label.layer.borderColor = Theme.hairline.cgColor
        label.layer.cornerRadius = 20
        label.clipsToBounds = true
        label.translatesAutoresizingMaskIntoConstraints = false
        window.addSubview(label)
        NSLayoutConstraint.activate([
            label.centerXAnchor.constraint(equalTo: window.centerXAnchor),
            label.widthAnchor.constraint(lessThanOrEqualTo: window.widthAnchor, constant: -40),
            label.bottomAnchor.constraint(equalTo: window.bottomAnchor, constant: -(BottomChrome.reach + 12)),
        ])
        shown = label
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak label] in
            label?.removeFromSuperview()
        }
    }
}

final class PaddedLabel: UILabel {
    override func drawText(in rect: CGRect) {
        super.drawText(in: rect.insetBy(dx: 12, dy: 8))
    }

    override var intrinsicContentSize: CGSize {
        let s = super.intrinsicContentSize
        return CGSize(width: s.width + 24, height: s.height + 16)
    }
}
