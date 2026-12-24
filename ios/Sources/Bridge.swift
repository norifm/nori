import UIKit

extension Notification.Name {
    /// The playing song, state or place changed: read `Core.shared.now`.
    static let noriNow = Notification.Name("noriNow")
    /// A heart was set or cleared: every heart on screen paints again.
    static let noriFavorites = Notification.Name("noriFavorites")
    /// Imported playlists synced by themselves.
    static let noriPlaylists = Notification.Name("noriPlaylists")
    /// Downloads were removed: pages showing them read again.
    static let noriDownloads = Notification.Name("noriDownloads")
    /// The device has a network again: what could not be read is asked for once more.
    static let noriNetworkBack = Notification.Name("noriNetworkBack")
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

    /// The search field holds `query`: `answer` gets what the index has for it, if anything.
    func typed(_ query: String, answer: @escaping (PageAnswer) -> Void) -> UInt64 {
        let t = token()
        pages[t] = answer
        query.withCString { nori_ios_search_typed(t, $0) }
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
        mute(token)
        nori_ios_forget(token)
    }

    /// Stops listening for a page's answers; the rows it has still play.
    func mute(_ token: UInt64) { pages[token] = nil }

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
