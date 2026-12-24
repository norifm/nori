import AVFoundation
import SwiftUI

/// What a plugin gives the player's sleeve: a still picture in the cover's place, or a loop that plays over it.
/// Asked once a song while the player is on screen, and for the next song ahead, so its picture and loop are
/// there when it comes; never further, and nothing while hidden.
@MainActor final class PluginSleeves {
    static let shared = PluginSleeves()

    struct Loop: Equatable { let song: String, url: String, poster: String }

    /// What each song asked for has; nil in it for nori's own cover.
    private var known: [String: Loop?] = [:]
    private var files: [String: Task<URL?, Never>] = [:]

    /// The player shows `song`, with `next` after it.
    func look(_ song: String, next: String?) async {
        let near = [song, next].compactMap { $0 }.filter { !$0.isEmpty }
        known = known.filter { near.contains($0.key) }
        for key in near {
            if known[key] == nil { await ask(key) }
            guard !Task.isCancelled else { return }
            if key == song { SleeveLoop.shared.belongs(known[key] ?? nil) }
        }
    }

    private func ask(_ key: String) async {
        guard let d = try? await Ask.pluginArtwork(key).answer() else { return }
        guard let d = d as? [String: Any], let url = d["url"] as? String else { return known[key] = .some(nil) }
        guard d["looping"] as? Bool == true else {
            known[key] = .some(nil)
            return SleeveDeck.shared.dress(key, in: url)
        }
        let loop = Loop(song: key, url: url, poster: d["poster"] as? String ?? "")
        known[key] = loop
        _ = file(loop)
        if !loop.poster.isEmpty { _ = await Covers.load(loop.poster, px: SleevePicture.px) }
    }

    /// The loop as a file on this device, or its own address where it can't be one; nil when it did not come.
    func file(_ loop: Loop) -> Task<URL?, Never> {
        if let on = files[loop.url] { return on }
        let made = Task { () -> URL? in
            let d = (try? await Ask.pluginLoop(loop.song, loop.url).answer()) as? [String: Any]
            return (d?["file"] as? String).map { URL(fileURLWithPath: $0) } ?? (d?["stream"] as? String).flatMap(URL.init(string:))
        }
        if files.count > 4 { files = [:] }
        files[loop.url] = made
        Task { if await made.value == nil { files[loop.url] = nil } }
        return made
    }
}

/// A plugin's looping sleeve on screen. It plays, muted, only while the player stands open on the cover with the
/// app in front, its record at rest, no finger on the player and movement not reduced. Under the video lies a
/// still of the same picture, so nothing changes when it comes or goes: its poster before it has played for this
/// song, then the last frame it showed. Paused music leaves it moving; put away, it is let go of altogether.
@MainActor @Observable final class SleeveLoop {
    static let shared = SleeveLoop()

    /// The song whose record the stills and the video lie on.
    private(set) var song: String?
    private(set) var still: Image?
    /// How much of the still, and of the video over it, is drawn.
    let under = Mover(0), video = Mover(0)
    private(set) var present = false

    /// A finger is on the player.
    var touching = false

    @ObservationIgnored private var loop: PluginSleeves.Loop?
    @ObservationIgnored let view = LoopView()
    @ObservationIgnored private var player: AVQueuePlayer?
    @ObservationIgnored private var looper: AVPlayerLooper?
    @ObservationIgnored private var ended: NSObjectProtocol?
    @ObservationIgnored private var playing: String?
    /// Where each loop stopped, to go on from there.
    @ObservationIgnored private var stopped: [String: CMTime] = [:]
    @ObservationIgnored private var calmSince: Date?

    private static let comes = 480.0, leaves = 160.0, settles = 0.35, side: CGFloat = 1080

    /// The song in the sleeve is `next`'s, or has none.
    func belongs(_ next: PluginSleeves.Loop?) {
        guard next != loop else { return }
        loop = next
        Task {
            if under.value > 0 || video.value > 0 {
                await keepFrame()
                under.fade(0, ms: Self.leaves)
                video.fade(0, ms: Self.leaves)
                try? await Task.sleep(for: .milliseconds(Self.leaves))
            }
            guard loop == next else { return }
            release()
            (song, still, present) = (next?.song, nil, next != nil)
            guard let next, !next.poster.isEmpty, let image = await Covers.load(next.poster, px: SleevePicture.px), loop == next, still == nil else { return }
            still = Image(uiImage: image)
            under.fade(1, ms: PlayerSheet.shared.shown ? Self.comes : 0)
        }
    }

    /// Whether everything lets it play, but for the finger (`calm`), and on screen at all (`live`).
    func direct(live: Bool, calm: Bool) async {
        calmSince = calm ? calmSince ?? .now : nil
        guard live, let loop else {
            await keepFrame()
            guard !Task.isCancelled else { return }
            return release()
        }
        guard calm, !touching, Theme.shared.moves else {
            player?.pause()
            return await keepFrame()
        }
        let wait = Self.settles + (calmSince ?? .now).timeIntervalSinceNow
        if wait > 0 { try? await Task.sleep(for: .seconds(wait)) }
        guard !Task.isCancelled else { return }
        if playing != loop.url {
            guard let from = await PluginSleeves.shared.file(loop).value, !Task.isCancelled, self.loop == loop else { return }
            await load(from, loop)
        }
        guard !Task.isCancelled, self.loop == loop else { return }
        player?.play()
        // Over the still only once its first frame is there.
        while !view.layerShown.isReadyForDisplay { try? await Task.sleep(for: .milliseconds(16)); if Task.isCancelled { return } }
        if video.value < 1 { video.fade(1, ms: Self.comes) { self.under.snap(1) } }
    }

    private func load(_ url: URL, _ loop: PluginSleeves.Loop) async {
        release()
        let asset = AVURLAsset(url: url), item = AVPlayerItem(asset: asset), p = AVQueuePlayer()
        item.preferredMaximumResolution = CGSize(width: Self.side, height: Self.side)
        // Nothing of it is heard, sent to a television, or keeps the screen on.
        p.isMuted = true
        p.allowsExternalPlayback = false
        p.preventsDisplaySleepDuringVideoPlayback = false
        if url.isFileURL {
            for track in (try? await asset.loadTracks(withMediaType: .audio)) ?? [] { item.tracks.first { $0.assetTrack == track }?.isEnabled = false }
            looper = AVPlayerLooper(player: p, templateItem: item)
        } else {
            p.actionAtItemEnd = .none
            p.insert(item, after: nil)
            ended = NotificationCenter.default.addObserver(forName: AVPlayerItem.didPlayToEndTimeNotification, object: item, queue: .main) { [weak p] _ in p?.seek(to: .zero, toleranceBefore: .zero, toleranceAfter: .zero) }
        }
        if let at = stopped[loop.url] { await p.seek(to: at, toleranceBefore: .zero, toleranceAfter: .zero) }
        (player, playing) = (p, loop.url)
        view.layerShown.player = p
    }

    /// The frame it stands at becomes the still under it.
    private func keepFrame() async {
        guard let player, let playing, let item = player.currentItem, video.value > 0 else { return }
        let at = player.currentTime()
        stopped[playing] = at
        guard item.asset is AVURLAsset, (item.asset as? AVURLAsset)?.url.isFileURL == true else { return }
        let maker = AVAssetImageGenerator(asset: item.asset)
        (maker.requestedTimeToleranceBefore, maker.requestedTimeToleranceAfter) = (.zero, .zero)
        maker.maximumSize = CGSize(width: Self.side, height: Self.side)
        maker.appliesPreferredTrackTransform = true
        guard let frame = try? await maker.image(at: at).image, self.playing == playing else { return }
        still = Image(decorative: frame, scale: 1)
        under.snap(1)
    }

    private func release() {
        if let playing, let player { stopped[playing] = player.currentTime() }
        if let ended { NotificationCenter.default.removeObserver(ended) }
        player?.pause()
        looper?.disableLooping()
        (player, looper, ended, playing) = (nil, nil, nil, nil)
        view.layerShown.player = nil
        video.snap(0)
    }

    final class LoopView: UIView {
        override class var layerClass: AnyClass { AVPlayerLayer.self }
        var layerShown: AVPlayerLayer { layer as! AVPlayerLayer }
        override init(frame: CGRect) {
            super.init(frame: frame)
            layerShown.videoGravity = .resizeAspectFill
            isUserInteractionEnabled = false
        }
        required init?(coder: NSCoder) { nil }
    }
}

/// What lies over song `key`'s cover of its loop: the still, and at rest the video.
struct LoopFace: View {
    let key: String
    var live = false
    var reach: CGFloat = 1

    var body: some View {
        let loop = SleeveLoop.shared
        if loop.present, loop.song == key {
            ZStack {
                if let still = loop.still { still.resizable().scaledToFill().modifier(Fades(by: loop.under)).opacity(reach) }
                if live { Video().modifier(Fades(by: loop.video)) }
            }
            .allowsHitTesting(false)
        }
    }

    private struct Video: UIViewRepresentable {
        func makeUIView(context: Context) -> UIView {
            // The one view the player draws into, wherever it is shown.
            let holder = UIView()
            holder.clipsToBounds = true
            return holder
        }
        func updateUIView(_ holder: UIView, context: Context) {
            let v = SleeveLoop.shared.view
            guard v.superview !== holder else { return }
            v.frame = holder.bounds
            v.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            holder.addSubview(v)
        }
    }
}

/// Tells the loop when to play and the plugins that the player is on screen.
struct LoopDirector: View {
    let art: Bool
    @Environment(\.scenePhase) private var phase

    var body: some View {
        let deck = SleeveDeck.shared, sheet = PlayerSheet.shared, loop = SleeveLoop.shared
        let live = sheet.shown && phase == .active
        let calm = live && sheet.stands && art && !deck.holding && deck.offset.value == 0 && deck.natural.value == 0 && deck.lift.value == 0
        Color.clear.frame(width: 0, height: 0)
            .task(id: "\(live) \(calm) \(loop.touching) \(loop.song ?? "") \(Theme.shared.moves)") { await loop.direct(live: live, calm: calm) }
            .task(id: "\(live) \(deck.here.key) \(deck.after?.key ?? "")") { if live { await PluginSleeves.shared.look(deck.here.key, next: deck.after?.key) } }
            .onChange(of: live, initial: true) { Ask.playerShown($1).go() }
    }
}
