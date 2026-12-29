import AVFoundation
import MediaPlayer
import Network
import SwiftUI
import UniformTypeIdentifiers

/// The network, told to the library as it changes: what it costs, and that one came up.
enum Network {
    private static let monitor = NWPathMonitor()

    static func start() {
        monitor.pathUpdateHandler = { path in
            let kind = path.status != .satisfied ? "offline" : path.isExpensive || path.isConstrained ? "metered" : "unmetered"
            Ask.network(kind).send()
            if path.status == .satisfied { nori_ios_network_back() }
            let up = path.status == .satisfied
            DispatchQueue.main.async { Nori.shared.networkChanged(up: up) }
        }
        monitor.start(queue: DispatchQueue(label: "nori.network", qos: .utility))
    }
}

/// Services plugins look for on the local network (a Chromecast), found through Bonjour. What is found goes to
/// the plugin host by its address.
final class Services: NSObject, NetServiceBrowserDelegate, NetServiceDelegate {
    private static var looking: [String: Services] = [:]

    static func start() {
        nori_ios_on_services { kind, on in
            guard let kind = kind.map({ String(cString: $0) }) else { return }
            DispatchQueue.main.async {
                Services.looking.removeValue(forKey: kind)?.browser.stop()
                if on != 0 { Services.looking[kind] = Services(kind) }
            }
        }
    }

    private let kind: String
    private let browser = NetServiceBrowser()
    private var resolving: [String: NetService] = [:]

    private init(_ kind: String) {
        self.kind = kind
        super.init()
        browser.delegate = self
        browser.searchForServices(ofType: kind + ".", inDomain: "local.")
    }

    func netServiceBrowser(_: NetServiceBrowser, didFind service: NetService, moreComing: Bool) {
        resolving[service.name] = service
        service.delegate = self
        service.resolve(withTimeout: 5)
    }

    func netServiceBrowser(_: NetServiceBrowser, didRemove service: NetService, moreComing: Bool) { resolving[service.name] = nil }

    func netServiceDidResolveAddress(_ s: NetService) {
        guard let host = (s.addresses ?? []).lazy.compactMap(Services.ipv4).first else { return }
        // The system's own reading ends the app on a field without a value.
        let txt = Bonjour.fields(s.txtRecordData() ?? Data())
        Ask.serviceFound(kind: kind, name: s.name, host: host, port: s.port, txt: txt).go()
    }

    private static func ipv4(_ address: Data) -> String? {
        var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
        let ok = address.withUnsafeBytes { raw -> Bool in
            guard let sa = raw.bindMemory(to: sockaddr.self).baseAddress, sa.pointee.sa_family == sa_family_t(AF_INET) else { return false }
            return getnameinfo(sa, socklen_t(address.count), &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST) == 0
        }
        return ok ? String(cString: host) : nil
    }
}

/// The lock screen, Control Center and headset keys.
@MainActor final class NowPlaying {
    static let shared = NowPlaying()
    private var art: (id: String, image: MPMediaItemArtwork?) = ("", nil)
    private var volumeWatch: NSKeyValueObservation?
    private var wired = false

    private func wire() {
        guard !wired else { return }
        wired = true
        let c = MPRemoteCommandCenter.shared()
        for (command, key) in [(c.playCommand, 0), (c.pauseCommand, 1), (c.togglePlayPauseCommand, 2), (c.nextTrackCommand, 3), (c.previousTrackCommand, 4)] as [(MPRemoteCommand, Int32)] {
            command.addTarget { _ in nori_ios_media_key(key); return .success }
        }
        c.changePlaybackPositionCommand.addTarget { event in
            guard let e = event as? MPChangePlaybackPositionCommandEvent else { return .commandFailed }
            nori_ios_seek(Int64(e.positionTime * 1000))
            return .success
        }
        c.likeCommand.localizedTitle = Say.favorite
        c.likeCommand.addTarget { _ in
            DispatchQueue.main.async {
                guard let song = Nori.shared.now.song else { return }
                Nori.shared.favorite(song, !Nori.shared.isFavorite(song))
            }
            return .success
        }
        // A car's screen and Siri switch these.
        c.changeShuffleModeCommand.addTarget { event in
            guard let e = event as? MPChangeShuffleModeCommandEvent else { return .commandFailed }
            nori_ios_shuffle(e.shuffleType == .off ? 0 : 1)
            DispatchQueue.main.async { Nori.shared.refresh() }
            return .success
        }
        c.changeRepeatModeCommand.addTarget { event in
            guard let e = event as? MPChangeRepeatModeCommandEvent else { return .commandFailed }
            DispatchQueue.main.async {
                let wanted = e.repeatType == .off ? 0 : e.repeatType == .one ? 1 : 2
                for _ in 0..<2 where Nori.shared.now.repeatMode != wanted { nori_ios_cycle_repeat(); Nori.shared.refresh() }
            }
            return .success
        }
        let session = AVAudioSession.sharedInstance()
        nori_ios_volume(session.outputVolume)
        volumeWatch = session.observe(\.outputVolume, options: [.new]) { s, _ in nori_ios_volume(s.outputVolume) }
    }

    private func showArtwork(_ image: UIImage, for id: String) {
        guard art.id == id else { return }
        art.image = MPMediaItemArtwork(boundsSize: image.size) { _ in image }
        show(Nori.shared.now)
    }

    func show(_ now: Now) {
        wire()
        let center = MPNowPlayingInfoCenter.default()
        guard now.system, let song = now.song else {
            center.nowPlayingInfo = nil
            return
        }
        // A jam's guest is offered what their role allows.
        let c = MPRemoteCommandCenter.shared(), jam = now.jam ? Nori.shared.jam : nil, skips = !now.jam || (jam?.skip ?? 0) != 0
        c.likeCommand.isEnabled = Nori.shared.rules.stars && !song.external && !song.unsealed && !now.jam
        c.likeCommand.isActive = Nori.shared.isFavorite(song)
        c.changePlaybackPositionCommand.isEnabled = !song.station && (!now.jam || (jam?.seek ?? 0) != 0)
        (c.nextTrackCommand.isEnabled, c.previousTrackCommand.isEnabled) = (skips, skips)
        for command in [c.playCommand, c.pauseCommand, c.togglePlayPauseCommand] { command.isEnabled = !now.jam || (jam?.play ?? 0) != 0 }
        (c.changeShuffleModeCommand.isEnabled, c.changeRepeatModeCommand.isEnabled) = (!now.jam || jam?.reorders == true, !now.jam || jam?.reorders == true)
        c.changeShuffleModeCommand.currentShuffleType = now.shuffle ? .items : .off
        c.changeRepeatModeCommand.currentRepeatType = now.repeatMode == 0 ? .off : now.repeatMode == 1 ? .one : .all
        // Whose jam it is stands with the artist, as iOS shows no line of its own for it.
        let artist = [song.subtitle, jam.map { "Jam · \($0.host)" } ?? ""].filter { !$0.isEmpty }.joined(separator: " · ")
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: Say.title(song.title), MPMediaItemPropertyArtist: artist, MPMediaItemPropertyAlbumTitle: song.album,
            MPNowPlayingInfoPropertyElapsedPlaybackTime: Double(now.position) / 1000,
            MPNowPlayingInfoPropertyPlaybackRate: now.playing && !now.buffering ? now.pace : 0.0,
            MPNowPlayingInfoPropertyDefaultPlaybackRate: 1.0,
            MPNowPlayingInfoPropertyPlaybackQueueIndex: max(0, now.index),
            MPNowPlayingInfoPropertyPlaybackQueueCount: now.length,
            MPNowPlayingInfoPropertyIsLiveStream: song.station,
        ]
        if song.seconds > 0 { info[MPMediaItemPropertyPlaybackDuration] = Double(song.seconds) }
        if art.id != song.cover {
            art = (song.cover, nil)
            let id = song.cover
            Task {
                // A stand-in fills the lock screen while the requested picture still needs a retry.
                let standIn: (UIImage) -> Void = { [self] image in
                    if art.image == nil { showArtwork(image, for: id) }
                }
                var found = await Covers.load(id, px: 1000, meanwhile: standIn)
                for wait in [15, 120] where found == nil {
                    try? await Task.sleep(for: .seconds(wait))
                    guard art.id == id else { return }
                    found = await Covers.load(id, px: 1000, meanwhile: standIn)
                }
                if let found { showArtwork(found, for: id) }
            }
        }
        if let image = art.image { info[MPMediaItemPropertyArtwork] = image }
        center.nowPlayingInfo = info
        center.playbackState = now.playing ? .playing : .paused
    }
}

/// When the signature AltStore gave nori runs out, read from the profile it was signed with.
@MainActor @Observable final class SignatureNotice {
    static let shared = SignatureNotice()
    /// Whole days left, from two on down; nil while there is longer, or no end (a simulator).
    private(set) var days: Int?
    private var dismissed = UserDefaults.standard.double(forKey: "nori.signature.seen")
    private var ends: Date?

    func check() {
        ends = SignatureNotice.expiry()
        guard let ends else { days = nil; return }
        let left = Int((ends.timeIntervalSinceNow / 86400).rounded(.down))
        days = left < 2 && dismissed != ends.timeIntervalSince1970 + Double(max(0, left)) ? max(0, left) : nil
    }

    func dismiss() {
        guard let ends, let days else { return }
        dismissed = ends.timeIntervalSince1970 + Double(days)
        UserDefaults.standard.set(dismissed, forKey: "nori.signature.seen")
        self.days = nil
    }

    static func expiry() -> Date? {
        guard let url = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision"), let data = try? Data(contentsOf: url) else { return nil }
        return expiry(of: data)
    }

    /// The end date in a provisioning profile: a property list inside a signed envelope.
    static func expiry(of profile: Data) -> Date? {
        guard let from = profile.range(of: Data("<?xml".utf8)), let to = profile.range(of: Data("</plist>".utf8), in: from.lowerBound..<profile.endIndex),
              let plist = try? PropertyListSerialization.propertyList(from: profile[from.lowerBound..<to.upperBound], format: nil) as? [String: Any] else { return nil }
        return plist["ExpirationDate"] as? Date
    }

    /// The notice on Home.
    struct Row: View {
        var body: some View {
            if let days = SignatureNotice.shared.days {
                Group {
                    GroupRow(title: Say.signatureEnds(days), detail: Say.signatureHow, glyph: Iconoir.warningCircle, action: { UIApplication.shared.open(URL(string: "altstore://")!) }) {
                        GlyphButton(glyph: Iconoir.xmark, label: Say.close, size: 17, side: 32, quiet: true) { withAnimation(Theme.shared.motion) { SignatureNotice.shared.dismiss() } }
                    }
                }
                .padding(.bottom, 10)
            }
        }
    }
}

/// A moment iOS gives to finish something out of sight, given back once it is done or iOS asks: one held longer
/// ends the app.
@MainActor final class Grace {
    private var id = UIBackgroundTaskIdentifier.invalid

    init() {
        id = UIApplication.shared.beginBackgroundTask { MainActor.assumeIsolated { self.end() } }
    }

    func end() {
        guard id != .invalid else { return }
        UIApplication.shared.endBackgroundTask(id)
        id = .invalid
    }
}

/// Downloads go on a while after the app leaves the screen: as long as iOS gives, or as music plays.
@MainActor final class KeepsWorking {
    static let shared = KeepsWorking()
    private var task = UIBackgroundTaskIdentifier.invalid

    func left(working: Bool) {
        guard working, task == .invalid else { return }
        task = UIApplication.shared.beginBackgroundTask(withName: "downloads") { self.end() }
    }

    func end() {
        guard task != .invalid else { return }
        UIApplication.shared.endBackgroundTask(task)
        task = .invalid
    }
}

/// The system's file picker, over whatever shows.
@MainActor final class FilePicker: NSObject, UIDocumentPickerDelegate {
    private static var open: FilePicker?
    private let done: (URL) -> Void
    private var left: () -> Void = {}

    private init(_ done: @escaping (URL) -> Void) { self.done = done }

    /// `done` gets a copy of the file picked, the app's own to read.
    static func pick(_ types: [UTType], done: @escaping (URL) -> Void) {
        let me = FilePicker(done)
        open = me
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: types, asCopy: true)
        picker.delegate = me
        UIApplication.shared.top?.present(picker, animated: true)
    }

    /// Asks where to keep `file`; then whether it was kept.
    static func save(_ file: URL, done: @escaping (Bool) -> Void) {
        let me = FilePicker { _ in done(true) }
        me.left = { done(false) }
        open = me
        let picker = UIDocumentPickerViewController(forExporting: [file], asCopy: true)
        picker.delegate = me
        UIApplication.shared.top?.present(picker, animated: true)
    }

    /// Asks where to keep `text`, as the file `name`.
    static func save(_ text: String, as name: String) {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(name)
        guard (try? text.write(to: file, atomically: true, encoding: .utf8)) != nil else { return Nori.shared.say(Say.failed) }
        let me = FilePicker { _ in }
        open = me
        let picker = UIDocumentPickerViewController(forExporting: [file], asCopy: true)
        picker.delegate = me
        UIApplication.shared.top?.present(picker, animated: true)
    }

    func documentPicker(_: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        if let url = urls.first { done(url) }
        FilePicker.open = nil
    }

    func documentPickerWasCancelled(_: UIDocumentPickerViewController) { left(); FilePicker.open = nil }
}

extension UIApplication {
    var window: UIWindow? { connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first }
    /// The controller on top, to present the system's own over.
    var top: UIViewController? {
        var top = window?.rootViewController
        while let next = top?.presentedViewController { top = next }
        return top
    }
}

/// The playlists in a picked file, reviewed on the import page before one is made.
@MainActor enum Importing {
    static func file(_ url: URL, read: @escaping ([[String: Any]]) -> Void) {
        let name = url.lastPathComponent
        off({ () -> [[String: Any]] in
            guard let data = try? Data(contentsOf: url) else { return [] }
            return data.withUnsafeBytes { takenJSON(nori_ios_import_file(name, $0.bindMemory(to: UInt8.self).baseAddress, $0.count)) as? [[String: Any]] ?? [] }
        }) { lists in
            if lists.isEmpty { return Nori.shared.say(Say.importFileEmpty) }
            read(lists)
        }
    }
}
