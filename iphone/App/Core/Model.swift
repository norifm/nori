import Foundation

// What the library answers with.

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
    let playlistComment: String?
    let cover: String
    let seconds: Int
    let index: Int
    let count: Int
    /// Whether `count` is known: a provider's playlist may not say how many songs it has until it is opened.
    let counted: Bool
    let year: Int
    let external: Bool
    let explicit: Bool
    /// A radio station: it runs on without an end, and has no pages or seal.
    let station: Bool
    /// It takes no seal: a station, or a song played from a public link.
    let unsealed: Bool
    let disabled: Bool
    let starred: Bool
    let track: Int
    let disc: Int
    let album: String
    let albumId: String
    let artistId: String
    /// A mix tile's covers, up to four.
    let covers: [String]
    /// An album's artist; in a jam's queue, who asked for the song, where someone did.
    let by: String
    /// Added to the queue by hand.
    let hand: Bool
    /// The line under its name where that is not who it is by: "Album · 1979" on its artist's page.
    let line: String?
    /// A song's download mark (`dl`): 0 none, 1 on its way, 2 downloaded.
    var download: Int
    let downloadFailure: (kind: Int32, detail: String?)?

    init(_ d: [String: Any]) {
        by = d["by"] as? String ?? ""
        download = d["dl"] as? Int ?? 0
        line = d["line"] as? String
        hand = d["hand"] as? Bool ?? false
        downloadFailure = (d["downloadFailure"] as? Int32).map { ($0, d["downloadDetail"] as? String) }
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
        counted = d["n"] is Int
        year = d["y"] as? Int ?? 0
        external = d["x"] as? Bool ?? false
        explicit = d["explicit"] as? Bool ?? false
        station = d["station"] as? Bool ?? false
        unsealed = d["unsealed"] as? Bool ?? false
        disabled = d["disabled"] as? Bool ?? false
        starred = d["st"] as? Bool ?? false
        track = d["n"] as? Int ?? 0
        disc = d["disc"] as? Int ?? 0
        album = d["a"] as? String ?? ""
        albumId = d["albumId"] as? String ?? ""
        artistId = d["artistId"] as? String ?? ""
        playlistComment = kind == "playlist" || kind == "downloadedPlaylist" ? d["s"] as? String : nil
        if let s = (d["playlistOwner"] ?? d["s"]) as? String {
            subtitle = s
        } else {
            subtitle = ""
        }
    }
}

extension Item {
    /// What stands for it where it has no picture.
    var glyph: [GlyphPart] { Item.glyph(kind) }

    static func glyph(_ kind: String) -> [GlyphPart] {
        switch kind {
        case "artist", "downloadedArtist": Iconoir.user
        case "playlist", "downloadedPlaylist": Iconoir.playlist
        default: Iconoir.musicNote
        }
    }

    /// How many songs a playlist has, none too; nothing while that is not known.
    var songs: String { counted ? Say.songs(count) : "" }
}

struct Section {
    let key: String
    let grid: Bool
    var items: [Item]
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
    /// The local AutoMix plan, identified by both queue entries even when a song repeats.
    struct Mix: Equatable {
        let from: UInt64, to: UInt64, index: Int, live: Bool, start: Int, length: Int
    }
    var mix: Mix?
    /// The mixes on the seek bar, 0 to 1 along it: into the song until `into` (0: none), out of it from `out` (1: none).
    var mixMarks = (into: 0.0, out: 1.0)
    /// Waiting for bytes after a seek or open: the place stands still until sound is heard again.
    var buffering = false
    /// Another device plays, and this is its music: its name and kind (`DeviceKind`).
    var device: String?
    var deviceKind = 0
    /// Its AutoMix and autofill.
    var modes = ""
    /// The queue played before this one on the same device, while it can be restored; 0 for none.
    var previousQueue: Int64 = 0
    /// Remote control is on: the music can move to the account's other devices.
    var remote = false
    /// The other device's volume in percent, when music plays there and it can be set.
    var volume: Int?
    /// The jam's music, this iPhone a guest in it: the host's, which nothing here controls.
    var jam = false
    /// The lock screen shows it: not while another device plays (`Playback::shown_to_system`).
    var system = false

    /// The network is gone and downloads play in the queue's place.
    var bridging = false
    /// When the sleep timer stops the music; `sleepEnds` where that is a song's end instead.
    var sleepAt: Date?
    var sleepEnds = false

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
struct Rules: Equatable {
    var asks = false
    var account = true
    var playlists = true
    var downloads = true
    /// Songs carry hearts (an account's, or a provider account's likes).
    var stars = true
    /// Home is the source's own feed.
    var feed = false
    /// The device keeps an index of the library.
    var indexed = true
    /// The library's sections, as the core's LibrarySection numbers.
    var sections: Set<Int> = Set(0...12)
    /// The parts of the settings it opens, as the core's SettingsPart numbers (1: the server's own options).
    var settings: Set<Int> = Set(0...10)
    /// The profiles whose servers refuse their login, by id.
    var signedOut: [String] = []
    /// The profiles whose providers refuse to play without an account, by id.
    var needsAccount: [String] = []

    init() {}

    init(_ d: [String: Any]) {
        asks = d["asks"] as? Bool ?? false
        account = d["account"] as? Bool ?? true
        playlists = d["playlists"] as? Bool ?? account
        downloads = d["downloads"] as? Bool ?? account
        stars = d["stars"] as? Bool ?? account
        feed = d["feed"] as? Bool ?? false
        indexed = d["indexed"] as? Bool ?? true
        sections = Set(d["sections"] as? [Int] ?? [])
        settings = Set(d["settings"] as? [Int] ?? [])
        signedOut = d["signedOut"] as? [String] ?? []
        needsAccount = d["needsAccount"] as? [String] ?? []
    }
}

/// The jam this iPhone is a guest in (`nori_ios_jam`).
struct Jam {
    let host: String
    let listeners: [String]
    /// Who joined is known: a guest hears it once it is in.
    let listsPeople: Bool
    /// The songs it asked for that wait for the host, by id.
    let asked: Set<String>
    let asks: [Item]
    let peerPrompt: Bool
    /// 0 only shown, 1 playing here, 2 asked but the host lets no one, 3 asked but the server lets no guest.
    let listening: Int
    /// What its play, skip and seek controls reach by its role: 0 offered not, 1 this iPhone's own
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
    /// The host's plugin, by name, this iPhone would need away from the host's network.
    let plugin: String
    /// The host's songs this iPhone can't get, by id: skipped here.
    let unplayable: Set<String>
    /// Who knocks under Ask me first, for this iPhone to let in while it is an admin.
    let knocking: [(id: String, name: String)]
    /// Those of them not listed on screen yet.
    let calls: [JamCall]
    /// Everyone in it, its host first by role: 0 the host, 1 an admin, 2 a guest.
    let people: [(id: String, name: String, role: Int, you: Bool)]
    /// Why the host turned the last request down (`Say.refused`), 0 for none.
    let refused: Int
    /// Its songs wait for the host's yes; an admin's go straight to the queue.
    let asksOnly: Bool
    /// Its own listening: 0 none offered, 1 muted, 2 listening, 3 paused here, 4 paused by the host.
    let audio: Int
    /// It may move the queue's songs.
    let reorders: Bool

    /// The listening a guest's play button is; an admin's stands beside the jam's button instead.
    var guestAudio: Int { asksOnly ? audio : 0 }
    var adminSpeaker: Int { asksOnly ? 0 : audio }

    init(_ d: [String: Any]) {
        host = d["host"] as? String ?? ""
        listeners = d["listeners"] as? [String] ?? []
        listsPeople = d["listsPeople"] as? Bool ?? false
        asked = Set(d["asked"] as? [String] ?? [])
        asks = (d["asks"] as? [[String: Any]] ?? []).map { Item($0.merging(["k": "song"]) { a, _ in a }) }
        peerPrompt = d["peerPrompt"] as? Bool ?? false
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
        calls = (d["calls"] as? [[String: Any]] ?? []).map(JamCall.init)
        people = (d["people"] as? [[String: Any]] ?? []).map { (id: $0["id"] as? String ?? "", name: $0["name"] as? String ?? "", role: $0["role"] as? Int ?? 2, you: $0["you"] as? Bool ?? false) }
        refused = d["refused"] as? Int ?? 0
        asksOnly = d["asksOnly"] as? Bool ?? true
        audio = d["audio"] as? Int ?? 0
        reorders = d["reorder"] as? Bool ?? false
    }

    var strip: String {
        if pausedHere { return Say.jamPausedHere }
        if musicWaits { return Say.waitingForServer }
        if !listsPeople { return Say.jamOutside(waits: note == 1) }
        return listening == 0 ? "Jam · \(host.isolatedName) · \(L("Not playing here"))" : Say.jamStrip(host, listeners.count)
    }
}

/// Who waits for an answer in a jam (`phone::called`): one who knocks (`member`), or a song asked for.
struct JamCall: Equatable {
    let name: String
    let member: String?
    let title: String
    let request: UInt64
    let cover: String
    /// Accepting it downloads it to the server.
    let provider: Bool

    init(_ d: [String: Any]) {
        name = d["name"] as? String ?? ""
        member = d["member"] as? String
        title = d["title"] as? String ?? ""
        request = (d["request"] as? NSNumber)?.uint64Value ?? 0
        cover = d["cover"] as? String ?? ""
        provider = d["provider"] as? Bool ?? false
    }

    @MainActor func answer(_ yes: Bool) { HostedJam.shared.does(.jamAnswer(self, yes)) }

    /// Those not listed on screen yet, of the jam hosted here or the one this iPhone is an admin of.
    @MainActor static var waiting: [JamCall] { Nori.shared.now.jam ? Nori.shared.jam?.calls ?? [] : HostedJam.shared.calls }
}

/// Reads a string this library hands out and frees it.
func taken(_ p: UnsafeMutablePointer<CChar>?) -> String? {
    guard let p else { return nil }
    let s = String(cString: p)
    nori_ios_free(p)
    return s
}

enum BridgeFailure: Error {
    case unavailable
    case network(Int32, String?)
    case refused(String, String?)

    var refusal: String? {
        if case .refused(let name, _) = self { return name }
        return nil
    }
}

/// Runs `work` off the main thread and hands its answer to `done` on it.
func off<T>(_ work: @escaping () -> T, _ done: @escaping (T) -> Void) {
    DispatchQueue.global(qos: .userInitiated).async {
        let answer = work()
        DispatchQueue.main.async { done(answer) }
    }
}

func takeAction<T>(_ p: OpaquePointer?) -> Result<T, BridgeFailure> {
    guard let answer = takenValue(p) as? [String: Any] else { return .failure(.unavailable) }
    if let raw = answer["value"], let value = raw as? T { return .success(value) }
    let detail = answer["detail"] as? String
    if let code = answer["error"] as? Int32 { return .failure(.network(code, detail)) }
    if let name = answer["refused"] as? String { return .failure(.refused(name, detail)) }
    return .failure(.unavailable)
}

/// One AutoEQ curve as the library names it.
struct Curve {
    let name: String
    let source: String
    let form: String
    let target: String
    let path: String

    init(_ d: [String: Any]) {
        name = d["name"] as? String ?? ""
        source = d["source"] as? String ?? ""
        form = d["form"] as? String ?? ""
        target = d["target"] as? String ?? ""
        path = d["path"] as? String ?? ""
    }
}

/// What a profile's circle shows (`ProfileIcon` in the settings), by the id the core gives it.
enum ProfileIcon: String {
    case letter, provider, sing, surprise, talking
    case lookUp = "look-up"
    case satisfied, think
    /// A picture the user picked, never among `all`: offered by a profile that keeps one.
    case picture

    /// Every icon, in the picker's order.
    static let all = (takenValue(nori_ios_profile_icons()) as? [String] ?? []).compactMap(ProfileIcon.init(rawValue:))
}
