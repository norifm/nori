import Observation
import SwiftUI

let appVersion = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.0.0"

/// The app's data directory: `Library/Application Support/nori`, out of iCloud's backups (the stream cache
/// and downloads live under it).
let dataDirectory: URL = {
    let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
    var dir = support.appendingPathComponent("nori", isDirectory: true)
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    var values = URLResourceValues()
    values.isExcludedFromBackup = true
    try? dir.setResourceValues(values)
    return dir
}()

/// A question the library asks, answered in an alert.
struct Question: Identifiable {
    let id = UUID()
    let title: String
    var text: String?
    let yes: String
    let no: String
    var destructive = false
    var declined: () -> Void = {}
    let accepted: () -> Void

    /// Whether to delete what is called `name`.
    static func deleting(_ name: String, _ accepted: @escaping () -> Void) -> Question {
        Question(title: LF("Delete “%1$@”?", name), text: L("This can’t be undone."), yes: L("Delete"), no: Say.cancel, destructive: true, accepted: accepted)
    }
}

/// What the app says for a moment over whatever is on the screen, with what to do about it where there is something.
struct Message: Identifiable {
    let id = UUID()
    let words: String
    var action: String?
    var run: () -> Void = {}
}

/// What changed, for the pages that read it again: each count goes up as its part changes.
struct Changes: Equatable {
    /// Another profile (or a jam) is open: nothing read before is this one's.
    var profile = 0
    var opened = 0
    var favorites = 0
    var playlists = 0
    var index = 0
    var downloads = 0
    var devices = 0
    var sync = 0
    var plugins = 0
    /// What plugins put on Home.
    var shelves = 0
    var settings = 0
    var casts = 0
    var jam = 0
}

/// The library as the app sees it: what plays, what the open profile offers and what changed. The library
/// calls back on threads of its own; everything here lives on the main one.
@MainActor @Observable
final class Nori {
    static let shared = Nori()

    /// Where the app stands: not read yet, no profile saved, a profile open, or one that did not open.
    enum Stage: Equatable {
        case starting, welcome, open
        case unopened(name: String, reason: String)
    }

    var showingLaunch = true
    private(set) var stage = Stage.starting
    private(set) var now = Now()
    private(set) var rules = Rules()
    /// The jam this phone is a guest in.
    private(set) var jam: Jam?
    private(set) var changes = Changes()
    /// The song (its `key`) whose lyrics came last, counted.
    private(set) var lyrics: (song: String, count: Int) = ("", 0)
    private(set) var toast: Message?
    var question: Question?
    /// Downloads or work on saved songs run.
    private(set) var working = false
    /// The first run's questions are to be asked over the app.
    var asksSetup = false
    /// The welcome still has sources to sign in, over the first profile opening.
    var signingIn = false
    /// The page a link or a widget asked for.
    var wanted: Route?
    /// The Library section (a `NORI_PAGE_`) another page asked for.
    var wantedSection: Int32?
    /// The player stands open, or is on its way there.
    var playerOpen: Bool {
        get { PlayerSheet.shared.isOpen }
        set { if newValue != PlayerSheet.shared.isOpen { newValue ? PlayerSheet.shared.open() : PlayerSheet.shared.close() } }
    }
    /// The songs a skip either way goes to, and whether Previous starts this one again.
    private(set) var beside: (before: Item?, after: Item?, restarts: Bool) = (nil, nil, false)
    /// A provider's sign-in page to show.
    var signIn: SignInAsk?
    /// The code a sign-in shows, or how it went, by profile.
    private(set) var signInCode: (profile: String, d: [String: Any], count: Int) = ("", [:], 0)
    /// What a plugin last said, which its page keeps.
    private(set) var pluginNotice: (plugin: String, words: String, problem: Bool)?
    /// Signing in offered for the open profile, and its code step.
    var signInOffer: SignInOffer?
    /// A profile's page shows a sheet of its account.
    @ObservationIgnored var accountSheet = false
    var codeSignIn: SignInAsk?
    /// A playback-only profile being asked which library it plays for.
    var pairing: Profile?
    /// A playback provider waiting for the first library or the end of setup.
    @ObservationIgnored var pairLater: String?
    /// A profile just signed in to another account than it syncs with, which signed it out again: that one's name.
    var otherAccount: [String: String] = [:]
    /// How the profile opening now was just added, for what follows about its account.
    @ObservationIgnored var addedAs: String?
    /// What the support service last said.
    private(set) var support: (flag: Int32, text: String, index: Int, count: Int) = (0, "", 0, 0)
    /// Why the music stopped (`Say.playbackError`), until another song or another start.
    private(set) var problem: Int32?
    /// Why the offline index stopped filling, until it is filled again.
    private(set) var indexStopped: String?
    /// The player waits for the server to answer again.
    private(set) var serverWaits = false
    /// Counts the network's changes.
    private(set) var networks = 0
    /// Counts the times a network came up: what could not be had is worth asking for again.
    private(set) var returns = 0
    /// Counts taps on Search while it shows: its field takes the keyboard.
    var searchTaps = 0
    /// Search is asked for from outside the app, its field ready to type in.
    var wantsSearch = false
    /// Asked once, after the update that made devices pair.
    var asksToPair = false

    private var linkWaiting: String?
    private var toastEnds: Task<Void, Never>?
    private var curveToast: UUID?
    private var pages: [UInt64: (PageAnswer) -> Void] = [:]
    private var nextToken: UInt64 = 1
    private var volume: SystemVolume?

    // MARK: starting

    /// Wires the library's callbacks and opens the profile in use. Once, as the app starts.
    func start() {
        nori_ios_set_version(appVersion)
        let dir = dataDirectory.path
        nori_ios_on_report { report in
            guard let r = report?.pointee else { return }
            let text = r.text.map { String(cString: $0) } ?? ""
            let id = r.id.map { String(cString: $0) } ?? ""
            let fields = r.fields.flatMap { borrowedValue($0) as? [String: Any] } ?? [:]
            let (kind, flag, count, ms, jumps) = (r.kind, r.flag, r.index, r.ms, r.jumps)
            DispatchQueue.main.async { Nori.shared.reported(kind, id: id, text: text, fields: fields, flag: flag, count: count, ms: ms, jumps: jumps) }
        }
        nori_ios_on_page { token, page in
            guard let page else { return }
            let answer = PageAnswer(borrowedValue(page) as? [String: Any] ?? [:])
            DispatchQueue.main.async { Nori.shared.pages[token]?(answer) }
        }
        Covers.start()
        Bonjour.start()
        Services.start()
        Network.start()
        NotificationCenter.default.addObserver(forName: NSLocale.currentLocaleDidChangeNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { Nori.shared.settingsChanged() }
        }
        let killed = UserDefaults.standard.bool(forKey: Nori.leftOutOfSight)
        UserDefaults.standard.set(false, forKey: Nori.leftOutOfSight)
        // Record a widget or shortcut launch before the scene can come to the front.
        if UIApplication.shared.applicationState == .background { nori_ios_background() }
        off({
            nori_ios_keep_log(dir, Int32(TimeZone.current.secondsFromGMT() / 60))
            Ask.started(killed: killed).send()
            let repaired = takenValue(nori_ios_repair(dir)) as? [String: Any]
            _ = taken(nori_ios_sync_open(dir))
            let active = takenValue(nori_ios_active(dir)) as? [String: Any]
            return (active, repaired)
        }) { active, repaired in
            // Even a foreground launch starts in .background before iOS connects its scene.
            // A widget can finish startup without a window. Don't play the reveal on a later open.
            if UIApplication.shared.connectedScenes.isEmpty { self.showingLaunch = false }
            self.readLanguage()
            if let repaired { self.say(repaired: repaired) }
            guard let active, !active.isEmpty else {
                self.stage = .welcome
                self.pluginsUp()
                self.openWaiting()
                return
            }
            self.open(named: active["label"] as? String ?? "")
        }
    }

    private static let leftOutOfSight = "nori.leftOutOfSight"

    private func say(repaired d: [String: Any]) {
        let words = Say.repaired(saved: d["saved"] as? Bool ?? true, lost: d["lost"] as? [String] ?? [])
        question = Question(title: words, yes: Say.ok, no: "") { nori_ios_repair_said(dataDirectory.path) }
    }

    /// Opens the active saved profile; `name` is what it is called if it does not.
    private func open(named name: String) {
        // One at a time: the plugin a profile waited for says it runs as the tap that turned it on asks again.
        guard !opening else { return }
        opening = true
        let dir = dataDirectory.path
        off({ Nori.unopened(nori_ios_open(dir, nil)) }) { failed in
            self.opening = false
            self.took(failed, name)
        }
    }

    private var opening = false

    func retryOpen() {
        guard case .unopened(let name, _) = stage else { return }
        open(named: name)
    }

    /// Closes the open session and opens the active saved profile in its place, then says `note`.
    func reopen(saying note: String? = nil, then: @escaping () -> Void = {}) {
        let dir = dataDirectory.path
        off({ () -> (String?, [String: Any]?) in
            let failed = Nori.unopened(nori_ios_reopen(dir))
            return (failed, takenValue(nori_ios_active(dir)) as? [String: Any])
        }) { failed, active in
            guard active?.isEmpty == false else {
                self.stage = .welcome
                self.now = Now()
                return
            }
            self.took(failed, active?["label"] as? String ?? "")
            if failed == nil, let note { self.say(note) }
            if failed == nil { then() }
        }
    }

    private func took(_ failed: String?, _ name: String) {
        if let failed {
            stage = .unopened(name: name, reason: failed)
            changes.opened += 1
            return
        }
        Covers.profileOpened()
        readLanguage()
        rules.signedOut = []
        rules.needsAccount = []
        readRules()
        Theme.shared.read()
        stage = .open
        refresh()
        readJam()
        changes.profile += 1
        changes.opened += 1
        // Never over the first run.
        if addedAs == nil, !asksSetup { off({ nori_ios_moved_notice() != 0 }) { if $0, !self.asksSetup { self.asksToPair = true } } }
        signInDue(addedAs)
        addedAs = nil
        pluginsUp()
        Updates.shared.check()
        Task { await Updates.shared.changelog() }
        openWaiting()
    }

    /// The link that came before there was anything to open it in.
    private func openWaiting() {
        guard let link = linkWaiting else { return }
        linkWaiting = nil
        opened(link: link)
    }

    private var startedPlugins = false

    /// The app is up: plugins that stopped it before are named once, and updates looked for.
    private func pluginsUp() {
        guard !startedPlugins else { return }
        startedPlugins = true
        Task {
            if let stopped = try? await Ask(name: .pluginSafeStart).answer() as? [String: Any] {
                say(Say.pluginsStopped(stopped["crashed"] as? [String]))
            }
            await updatePlugins()
        }
    }

    /// Plugins updated from their repos as the app came to the front, or updates waiting for the user, said quietly.
    private func updatePlugins() async {
        guard let d = (try? await Ask(name: .pluginUpdate).answer()) as? [String: Any] else { return }
        for u in d["updated"] as? [[String: Any]] ?? [] { say(LF("Updated %1$@ to %2$@", u["name"] as? String ?? "", u["to"] as? String ?? "")) }
        if let names = d["waiting"] as? [String], !names.isEmpty { say(LF("Updates waiting in Settings › Plugins: %1$@", names.joined(separator: ", "))) }
    }

    /// Why a profile did not open, worded, from an open's `{kind, said}`; nil once it opened.
    nonisolated private static func unopened(_ answer: OpaquePointer?) -> String? {
        guard let failed = takenValue(answer) as? [String: Any] else { return nil }
        return Say.unopened(kind: failed["kind"] as? String ?? "", said: failed["said"] as? String ?? "")
    }

    // MARK: what plays

    func refresh() {
        var n = Now()
        if let d = takenValue(nori_ios_now()) as? [String: Any] { n = Now(d) }
        if n.playing, problem != nil { problem = nil }
        let place = "\(n.song?.key ?? "") \(n.song?.cover ?? "") \(n.index) \(n.length) \(n.shuffle) \(n.repeatMode) \(n.device ?? "") \(n.jam)"
        now = n
        NowPlaying.shared.show(n)
        Glance.shared.show(n)
        if place != placed {
            placed = place
            readBeside()
        }
    }

    @ObservationIgnored private var placed = ""

    /// Reads the songs either side again: the song, the queue or its order changed.
    func readBeside() {
        off({ takenValue(nori_ios_beside()) as? [String: Any] ?? [:] }) { d in
            let song = { (key: String) in (d[key] as? [String: Any]).map(Item.init) }
            self.beside = (song("before"), song("after"), d["restarts"] as? Bool ?? false)
            SleeveDeck.shared.follow(self.now, self.beside)
            MiniDeck.shared.follow(self.now, self.beside)
        }
    }

    private func readRules() {
        let before = rules
        rules = (takenValue(nori_ios_rules()) as? [String: Any]).map(Rules.init) ?? Rules()
        askSignIn(before.signedOut)
        // A provider that came to refuse to play without an account offers its sign-in, once.
        if let id = rules.needsAccount.first(where: { !before.needsAccount.contains($0) }), signIn == nil, codeSignIn == nil, !accountSheet, let p = Profile.all().first(where: { $0.id == id }) {
            signInOffer = SignInOffer(profile: id, kind: p.kind, why: "Blocked")
        }
    }

    /// A server that came to refuse its login, not among those `before`, asks to sign in again; one that takes it again
    /// closes the question.
    private func askSignIn(_ before: [String]) {
        if let asked = signInAgain, !rules.signedOut.contains(asked.profile) {
            if question?.id == asked.question { question = nil }
            signInAgain = nil
        }
        guard let id = rules.signedOut.first(where: { !before.contains($0) }), let p = Profile.all().first(where: { $0.id == id }) else { return }
        let q = Question(title: LF("Sign in to %1$@?", p.server), text: LF("%1$@ signed you out. Sign in again to see your library and likes.", p.server), yes: L("Sign in"), no: L("Not Now")) { [weak self] in
            self?.wanted = .editProfile(p.id, p.kind)
        }
        signInAgain = (q.id, id)
        question = q
    }

    /// The question open about a server that refuses its login, and the profile it is about.
    @ObservationIgnored private var signInAgain: (question: UUID, profile: String)?

    private func readJam() {
        jam = (takenValue(nori_ios_jam()) as? [String: Any]).map(Jam.init)
        changes.jam += 1
    }

    /// The hidden volume slider another device's volume is set through.
    func attach(volumeTo window: UIWindow) {
        if volume == nil { volume = SystemVolume(in: window) }
    }

    /// The library's code for an item's kind: song 1, album 2, artist 3, playlist 4.
    private func starKind(_ item: Item) -> Int32 {
        switch item.kind {
        case "album", "downloadedAlbum": return 2
        case "artist", "downloadedArtist": return 3
        case "playlist", "downloadedPlaylist": return 4
        default: return 1
        }
    }

    /// Whether the item shows starred: the session's word over its record. Reads `changes.favorites`, so a
    /// view drawing a seal draws again as it moves.
    func isFavorite(_ item: Item) -> Bool {
        _ = changes.favorites
        return nori_ios_starred(starKind(item), item.ref, item.starred ? 1 : 0) != 0
    }

    func favorite(_ item: Item, _ on: Bool) {
        nori_ios_star(starKind(item), item.ref, on ? 1 : 0)
        Haptics.tap()
    }

    /// Whether the song is one this guest asked for and the host has yet to take.
    func isAsked(_ item: Item) -> Bool { item.kind == "song" && jam?.asked.contains(item.id) == true }

    // MARK: pages

    func token() -> UInt64 {
        nextToken += 1
        return nextToken
    }

    /// Reads a page; `answer` hears each answer that comes, until its token is let go.
    func read(_ kind: Int32, _ arg: String, token: UInt64, homeFilter: HomeFilter? = nil, answer: @escaping (PageAnswer) -> Void) {
        pages[token] = answer
        if let homeFilter { nori_ios_filtered_home(token, homeFilter.input.owned()) } else { nori_ios_read(token, kind, arg) }
    }

    func readMore(_ kind: Int32, _ arg: String, token: UInt64, answer: @escaping (PageAnswer) -> Void) {
        pages[token] = answer
        nori_ios_read_more(token, kind, arg)
    }

    /// The search field holds `query`: `answer` gets what the index has for it, if anything.
    func typed(_ query: String, token: UInt64, answer: @escaping (PageAnswer) -> Void) {
        pages[token] = answer
        nori_ios_search_typed(token, query)
    }

    /// A single answer to come on the page callback (a cover's colors).
    func once(_ ask: (UInt64) -> Void, answer: @escaping (PageAnswer) -> Void) {
        let t = token()
        pages[t] = { [weak self] a in
            self?.pages[t] = nil
            answer(a)
        }
        ask(t)
    }

    func forget(_ token: UInt64) {
        mute(token)
        nori_ios_forget(token)
    }

    /// Stops listening for a page's answers; the rows it has still play.
    func mute(_ token: UInt64) { pages[token] = nil }

    // MARK: saying

    /// Something said over the page for a moment, longer where there is something to do about it.
    func say(_ text: String, action: String? = nil, long: Bool? = nil, run: @escaping () -> Void = {}) {
        withAnimation(Theme.shared.motion) { toast = Message(words: text, action: action, run: run) }
        UIAccessibility.post(notification: .announcement, argument: text)
        toastEnds?.cancel()
        toastEnds = Task {
            try? await Task.sleep(for: .seconds(long ?? (action != nil) ? 10 : 4))
            guard !Task.isCancelled else { return }
            withAnimation(Theme.shared.motion) { toast = nil }
        }
    }

    /// The notification is put away once nobody waits.
    private func withdraw() {
        if HostedJam.shared.knocking.isEmpty, HostedJam.shared.asks.isEmpty, jam?.knocking.isEmpty != false { JamNotice.cancel() }
    }

    /// The player on the jam's queue.
    private func openQueue() {
        PanelAsked.shared.panel = .queue
        playerOpen = true
    }

    /// The line said is put away.
    func hush() {
        toastEnds?.cancel()
        withAnimation(Theme.shared.motion) { toast = nil }
    }

    func downloadsChanged() { changes.downloads += 1 }
    func playlistsChanged() { changes.playlists += 1 }
    func networkChanged(up: Bool) {
        networks += 1
        if up { returns += 1 }
    }
    func settingsChanged() {
        changes.settings += 1
        readLanguage()
        Theme.shared.read()
        Glance.shared.settingChanged()
    }

    /// The language the app speaks, by its tag: words are read as views draw, so a new one draws all again.
    private(set) var language = Say.lang

    @ObservationIgnored private var named = ""

    private func readLanguage() {
        Say.refreshLanguage()
        if language != Say.lang { language = Say.lang }
        if named != Say.lang {
            named = Say.lang
            QuickActions.offer()
            Ask(name: .kindWords, fields: ["phone": L("phone"), "desktop": L("computer"), "terminal": L("terminal"), "guest": L("guest"), "tv": L("TV"), "browser": L("browser")].mapValues(Input.text)).go()
        }
    }

    // MARK: links

    /// A `nori://` link: a jam's invite, a pairing code, or a share.
    func opened(link: String) {
        let place = URL(string: link)?.host() ?? ""
        if place == "pair" {
            wanted = .pair(link)
            return
        }
        // An invite brings its own way in, and a share a page of its own: neither needs a profile first.
        guard stage == .open || stage == .welcome && ["jam", "share"].contains(place) else {
            linkWaiting = link
            return
        }
        switch place {
        case "jam": join(link)
        case "share":
            off({ takenValue(nori_ios_shared_at(link)) as? [String: Any] }) { found in
                guard let found else { return }
                let name = found["name"] as? String ?? ""
                if found["at"] as? String == "visit" {
                    self.linkWaiting = link
                    return self.reopen()
                }
                if found["left"] as? Bool == true { self.reopen() }
                if found["at"] as? String == "here" {
                    self.wanted = .page(PageRef(kind: Int32(found["page"] as? Int ?? 0), arg: found["arg"] as? String ?? "", title: found["title"] as? String ?? ""))
                } else if let page = (found["public"] as? String).flatMap(URL.init(string:)) {
                    self.say(Say.sharedInBrowser(name))
                    UIApplication.shared.open(page)
                } else {
                    self.say(Say.sharedElsewhere(name))
                }
            }
        case "player":
            if now.song != nil, URL(string: link)?.path() == "/lyrics" { PanelAsked.shared.panel = .lyrics }
            playerOpen = now.song != nil
        default: break
        }
    }

    /// False for what is no invite, which is said here only with `says`.
    @discardableResult
    func join(_ link: String, says: Bool = true) -> Bool {
        joinsInSheet = !says
        switch nori_ios_jam_join(link, Say.jamGuest) {
        case NORI_JOIN_STARTED: if says { say(Say.joining) }
        case NORI_JOIN_NOT_AN_INVITE:
            if says { say(Say.notAnInvite) }
            return false
        case NORI_JOIN_OWN: notJoined(Say.ownJam)
        case NORI_JOIN_ENDED: notJoined(Say.jamInviteEnded)
        case NORI_JOIN_CLOSED: linkWaiting = link
        default: notJoined(Say.failed)
        }
        return true
    }

    /// Why joining a jam failed, for the sheet it was asked in; said over the page when it was not asked in one.
    var joinFailed: String?
    @ObservationIgnored private var joinsInSheet = false

    private func notJoined(_ why: String) { if joinsInSheet { joinFailed = why } else { say(why) } }

    // MARK: the app's life

    func sceneActive(_ active: Bool) {
        Glance.shared.countWidgets()
        if active {
            UserDefaults.standard.set(false, forKey: Nori.leftOutOfSight)
            nori_ios_foreground()
            Theme.shared.read()
            refresh()
            SignatureNotice.shared.check()
            if startedPlugins { Task { await updatePlugins() } }
            JamNotice.cancel()
            if stage == .open { Updates.shared.check() }
        } else {
            UserDefaults.standard.set(true, forKey: Nori.leftOutOfSight)
            Glance.shared.shelves()
            let grace = Grace()
            off({ nori_ios_background() }) { grace.end() }
            KeepsWorking.shared.left(working: working)
        }
    }

    func memoryWarning() {
        Covers.clear()
        nori_ios_memory_warning()
    }

    // MARK: reports

    private func reported(_ kind: Int32, id: String, text: String, fields: [String: Any], flag: Int32, count: Int32, ms: Int64, jumps: UInt64) {
        switch kind {
        case NORI_REPORT_SONG:
            problem = nil
            refresh()
        case NORI_REPORT_BRIDGE: refresh()
        case NORI_REPORT_STATE, NORI_REPORT_LOOPED, NORI_REPORT_POSITION, NORI_REPORT_BUFFERING,
             NORI_REPORT_MIXING, NORI_REPORT_MIX_OUT, NORI_REPORT_STOPPED, NORI_REPORT_TITLE:
            refresh()
        case NORI_REPORT_OUTPUT:
            if let curveToast, toast?.id == curveToast { hush() }
            refresh()
        case NORI_REPORT_PLACED:
            refresh()
            readBeside()
        case NORI_REPORT_REMOTE:
            refresh()
            readJam()
            Task {
                await HostedJam.shared.read()
                withdraw()
            }
            changes.devices += 1
        case NORI_REPORT_JAM_JOINED where flag == NORI_JAM_ENDED: notJoined(Say.jamInviteEnded)
        case NORI_REPORT_JAM_JOINED where flag == NORI_JAM_JOINED: reopen { self.openQueue() }
        case NORI_REPORT_JAM_JOINED: notJoined(Say.jamJoinFailed(flag, code: count, detail: text))
        case NORI_REPORT_JAM_CALLED: JamNotice.show(Say.jamCall(JamCall(fields)))
        case NORI_REPORT_JAM_LEFT: reopen(saying: count == 0 ? L("You left the Jam") : Say.jamEnded(text))
        case NORI_REPORT_SYNC: synced(flag, count: count, fields: fields)
        case NORI_REPORT_SUPPORT: support = (flag, text, Int(count), support.count + 1)
        case NORI_REPORT_VOLUME: volume?.set(Float(ms) / 1000)
        case NORI_REPORT_ERROR: withAnimation(Theme.shared.fade) { problem = flag }
        case NORI_REPORT_WAITING: withAnimation(Theme.shared.fade) { serverWaits = flag != 0 }
        case NORI_REPORT_NOTE:
            if flag == NORI_NOTE_DONE { changes.settings += 1 }
            if flag == NORI_NOTE_INDEXING || flag == NORI_NOTE_INDEXED { indexStopped = nil }
            if flag == NORI_NOTE_INDEX_STOPPED { indexStopped = Say.note(flag, Int(count), text) }
            if flag == NORI_NOTE_DOWNLOADING { changes.downloads += 1 }
            if let words = Say.note(flag, Int(count), text) { say(words) }
        case NORI_REPORT_LYRICS:
            lyrics = (id, lyrics.count + 1)
            Glance.shared.lyricsCame(id)
        case NORI_REPORT_STARRED:
            refresh()
            changes.favorites += 1
        case NORI_REPORT_IMPORTED: changes.playlists += 1
        case NORI_REPORT_CURVE:
            // An offer waits for an answer; a curve already applied only offers to undo it.
            let offered = flag != 0
            say(offered ? LF("%1$@ connected. Use its AutoEQ curve?", text) : LF("Using AutoEQ for %1$@", text), action: offered ? L("Apply") : L("Undo"), long: offered) { nori_ios_curve_answer(jumps) }
            curveToast = toast?.id
        case NORI_REPORT_ANALYSIS_OFFER:
            question = Question(title: Say.analysisOfferTitle(Int(count)), text: Say.analysisOfferText(minutes: Int(ms), changed: flag & 1 != 0, heavy: flag & 2 != 0),
                                yes: L("Analyze"), no: L("Not Now")) { nori_ios_analyse_downloads() }
        case NORI_REPORT_DOWNLOAD_ASK:
            guard let request = UInt64(id) else { return }
            question = Question(title: count > 0 ? Say.downloadAskTitle(Int(count)) : L("Download on mobile data?"), text: Say.downloadQuestion(big: count > 0, bytes: Int(ms), free: Int(text), fits: flag & 1 != 0, mobile: flag & 2 != 0),
                                yes: Say.download, no: Say.cancel, declined: { nori_ios_download_answer(request, 0) }) {
                nori_ios_download_answer(request, 1)
                self.changes.downloads += 1
            }
        case NORI_REPORT_PLUGINS:
            changes.plugins += 1
            if flag != 0 { changes.shelves += 1 }
            Task { await Casts.shared.read() }
            // The plugin the profile in use waited for runs now.
            if case .unopened = stage, Profile.all().first(where: \.active)?.waits == false { retryOpen() }
        case NORI_REPORT_PLUGIN_NOTICE:
            pluginNotice = (id, text, flag != 0)
            say(text)
        case NORI_REPORT_SIGN_IN: signIn = SignInAsk(profile: id, url: text)
        case NORI_REPORT_SIGN_IN_CODE: signInCode = (id, fields, signInCode.count + 1)
        case NORI_REPORT_CAST:
            refresh()
            Task { await Casts.shared.read() }
            changes.casts += 1
        case NORI_REPORT_SETTINGS: settingsChanged()
        case NORI_REPORT_RULES:
            let before = rules
            readRules()
            // A refused login or an account needed alone changes no page.
            var offered = rules
            (offered.signedOut, offered.needsAccount) = (before.signedOut, before.needsAccount)
            if rules == before || offered != before { changes.opened += 1 }
            // The account's session ended, or took up again.
            signInDue()
        case NORI_REPORT_PICTURED: changes.devices += 1
        case NORI_REPORT_WORKING:
            working = true
            changes.downloads += 1
        case NORI_REPORT_SYNCING:
            changes.settings += 1
            if flag != 0 { changes.index += 1 }
        default: break
        }
    }

    /// The Downloads page saw the work end.
    func workEnded() { working = false }

    private func synced(_ flag: Int32, count: Int32, fields: [String: Any]) {
        switch flag {
        case NORI_SYNC_PROFILES where count != 0:
            reopen()
            changes.sync += 1
        case NORI_SYNC_EVENT:
            let field = { (key: String) in fields[key] as? String ?? "" }
            let useOther = { (title: String, action: String) in
                self.say(title, action: action) { nori_ios_sync_use_other(field("id")) }
            }
            switch field("kind") {
            case "Conflict": useOther(Say.syncConflict(field("profile"), kept: field("kept"), other: field("other")), L("Use the other"))
            case "RemovedWhileChanged": useOther(Say.syncRemovedWhileChanged(field("profile"), removed: field("removed"), changed: field("changed")), L("Restore"))
            case "CertificateDropped": say(Say.syncCertificateDropped(field("profile")))
            case "Unpaired":
                if let name = taken(nori_ios_sync_unpaired_by()) {
                    question = Question(title: Say.syncEvent("Unpaired", name: name, refused: "") ?? "", yes: Say.ok, no: "") { nori_ios_sync_unpaired_seen() }
                }
            default:
                if let words = Say.syncEvent(field("kind"), name: field("name"), refused: field("refused")) { say(words) }
            }
            changes.sync += 1
        default: changes.sync += 1
        }
    }
}

extension Now {
    /// What plays, as `nori_ios_now` answers it.
    init(_ d: [String: Any]) {
        self.init()
        state = PlayState(rawValue: d["state"] as? Int ?? 0) ?? .idle
        index = d["index"] as? Int ?? -1
        ms = d["ms"] as? Int ?? 0
        fadingMs = d["fadingMs"] as? Int ?? 0
        pace = d["pace"] as? Double ?? 1
        mixing = d["mixing"] as? Bool ?? false
        if let m = d["mix"] as? [String: Any], let from = m["from"] as? UInt64, let to = m["to"] as? UInt64,
           let index = m["index"] as? Int, let start = m["start"] as? Int, let length = m["length"] as? Int {
            mix = Mix(from: from, to: to, index: index, live: m["live"] as? Bool == true, start: start, length: length)
        }
        if let m = d["mixMarks"] as? [Double], m.count == 2 { mixMarks = (m[0], m[1]) }
        repeatMode = d["repeat"] as? Int ?? 0
        shuffle = d["shuffle"] as? Bool ?? false
        length = d["len"] as? Int ?? 0
        song = (d["song"] as? [String: Any]).map(Item.init)
        suffix = d["suffix"] as? String ?? ""
        kbps = d["kbps"] as? Int ?? 0
        hz = d["hz"] as? Int ?? 0
        bits = d["bits"] as? Int ?? 0
        device = d["device"] as? String
        deviceKind = d["kind"] as? Int ?? 0
        modes = d["modes"] as? String ?? ""
        previousQueue = (d["previous"] as? NSNumber)?.int64Value ?? 0
        remote = d["remote"] as? Bool ?? false
        volume = d["volume"] as? Int
        jam = d["jam"] as? Bool ?? false
        bridging = d["bridging"] as? Bool ?? false
        if let sleep = d["sleep"] as? [String: Any] {
            sleepAt = (sleep["left"] as? NSNumber).map { Date(timeIntervalSinceNow: $0.doubleValue / 1000) }
            sleepEnds = sleep["end"] as? Bool ?? false
        }
        system = d["system"] as? Bool ?? false
        buffering = d["buffering"] as? Bool ?? false
        stamp = Date()
    }
}

extension Item: Identifiable {}

@MainActor enum Haptics {
    private static let light = UIImpactFeedbackGenerator(style: .light)
    static func tap() { light.impactOccurred() }
    static func done() { UINotificationFeedbackGenerator().notificationOccurred(.success) }
}
