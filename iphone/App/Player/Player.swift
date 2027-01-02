import AVKit
import SwiftUI

/// The player: the cover from edge to edge melting into the page, the title with the seal and more, the seek
/// bar, then lyrics, previous, play, next and queue, then where the sound goes. Lyrics, the queue and the mix take the
/// cover's place, and the controls they share move between their places. While another device plays, it shows
/// and controls that device's music; a jam guest's is the jam's.
struct Player: View {
    let push: (Route) -> Void

    enum Panel { case art, lyrics, queue, mix }
    /// The geometry reader must observe a panel loaded asynchronously even when playback is paused.
    @Observable fileprivate final class Panels {
        var current = Panel.art
        var mix: MixPicture?
    }

    @State private var panels = Panels()
    private var panel: Panel { panels.current }
    /// The panels shown now: the one left stays until the change is over.
    @State private var away = Mover(0)
    @State private var flying = false
    @State private var sheet: PageSheet?
    @State private var devices = false
    @State private var parts = Parts()
    @State private var wantsMix = false

    private var mixHere: Bool {
        let now = Nori.shared.now
        return now.device == nil && !now.jam && now.song?.station != true && Casts.shared.now == nil && Setting.value("autoMix") != "OFF"
    }

    private var transition: Now.Mix? { mixHere ? Nori.shared.now.mix : nil }

    /// How tall the controls are, as they were laid out.
    private struct Parts: Equatable {
        var title: CGFloat = 78, seek: CGFloat = 58, transport: CGFloat = 86, output: CGFloat = 52
        var all: CGFloat { title + seek + transport + output }
    }

    /// The player's side margin.
    static let gutter: CGFloat = 33

    var body: some View {
        let deck = SleeveDeck.shared, now = Nori.shared.now, song = deck.here.song.key.isEmpty ? now.song ?? Item([:]) : deck.here.song
        let look = deck.look ?? Theme.shared.look
        GeometryReader { g in
            let safe = UIApplication.shared.window?.safeAreaInsets ?? .zero, size = g.size, wide = size.width > size.height
            let place = place(size, safe, wide)
            ZStack(alignment: .topLeading) {
                // The page rises first, then the cover on its own way at full strength, then the words and controls.
                DeckPage(place: place).modifier(Shelf())
                if panel == .lyrics, !wide { FlyingThumb(song: song) } else { FlyingCover(place: place).modifier(Shelf(solid: true)) }
                ZStack(alignment: .topLeading) {
                    if wide { across(song, now, place, size, safe) } else { upright(song, now, place, size, safe) }
                }
                .frame(width: size.width, height: size.height, alignment: .topLeading)
                .modifier(Shelf())
            }
            .background { LoopDirector(art: panel == .art && !flying) }
            .onChange(of: place, initial: true) { deck.placed(place) }
            .onChange(of: panel == .queue || panel == .mix || wide, initial: true) { _, hidden in PlayerSheet.shared.fliesCover = !hidden }
        }
        // A name typed in a sheet over the player leaves it where it is.
        .ignoresSafeArea(.keyboard)
        .wearing(look)
        .environment(\.colorScheme, look.dark ? .dark : .light)
        .sheet(item: $sheet) { SheetView(sheet: $0, push: { r in push(r) }).environment(\.look, look) }
        .sheet(isPresented: $devices) { DevicesSheet(push: push).environment(\.look, look) }
        .onChange(of: "\(Theme.shared.look.page) \(Theme.shared.coversTint)") { deck.dyed() }
        // Lyrics keep the screen on as long as they follow the music.
        .onChange(of: panel == .lyrics && PlayerSheet.shared.shown && (now.jam ? Nori.shared.jam?.playing ?? false : now.playing)) { _, on in Awake.shared.lyrics = on }
        .onChange(of: PanelAsked.shared.panel, initial: true) { _, asked in if let asked { PanelAsked.shared.panel = nil; show(asked) } }
        .onChange(of: PlayerSheet.shared.shown) { _, on in
            if on { deck.seen() } else {
                deck.rest()
                wantsMix = false
                if panel == .mix { show(.art) }
            }
        }
        .onChange(of: Nori.shared.returns) { if PlayerSheet.shared.shown { deck.seen() } }
        .accessibilityAction(.escape) {
            if panel == .mix { show(.art) } else { PlayerSheet.shared.close() }
        }
        .task(id: wantsMix ? transition : nil) {
            guard wantsMix else { return }
            if let plan = transition, let next = await MixPicture.load(plan) {
                guard !Task.isCancelled, wantsMix, transition == plan else { return }
                show(.mix, mix: next)
            } else {
                // A seek or skip can briefly leave the engine without a plan.
                if panel == .mix, mixHere { try? await Task.sleep(for: .seconds(1)) }
                guard !Task.isCancelled else { return }
                wantsMix = false
                if panel == .mix { show(.art) }
            }
        }
        // A station has no lyrics.
        .onChange(of: now.song?.station == true) { _, station in if station, panel == .lyrics { show(.art) } }
    }

    /// The sleeve's place: at the top, as wide as the screen. Where the controls under it leave too little room it
    /// goes up past the top edge rather than push them off the foot.
    private func place(_ size: CGSize, _ safe: UIEdgeInsets, _ wide: Bool) -> SleevePlace {
        if wide {
            let half = min(size.height, size.width / 2)
            return SleevePlace(rect: CGRect(x: 0, y: 0, width: min(half + 28, size.width * 0.7), height: size.height), across: true)
        }
        let height = SleevePlace.height(size.width, screen: size.height)
        return SleevePlace(rect: CGRect(x: 0, y: min(0, spare(size, safe, height)), width: size.width, height: height))
    }

    /// The column's height no control takes; under nothing where the screen is short.
    private func spare(_ size: CGSize, _ safe: UIEdgeInsets, _ sleeve: CGFloat) -> CGFloat {
        size.height - foot(safe) - (sleeve - SleevePlace.rise) - parts.all
    }

    private func foot(_ safe: UIEdgeInsets) -> CGFloat { safe.bottom > 0 ? 24 : 8 }

    // MARK: upright

    @ViewBuilder private func upright(_ song: Item, _ now: Now, _ place: SleevePlace, _ size: CGSize, _ safe: UIEdgeInsets) -> some View {
        let art = panel == .art, end = size.height - foot(safe)
        let free = max(0, spare(size, safe, place.rect.height))
        // The mix takes the cover’s place without moving the controls.
        let output = end - parts.output - (art || panel == .mix ? free * 0.25 / 0.37 : 0)
        let transport = output - parts.transport - (art || panel == .mix ? free * 0.10 / 0.37 : 0)
        let seek = transport - parts.seek, title = seek - parts.title
        let top = max(safe.top, 20) + 22, room = (panel == .lyrics ? seek : title) - top

        Resting(place: place, away: away, flying: flying, dissolve: panel == .queue || panel == .mix ? 0 : 1)
            .contentShape(Rectangle())
            .frame(width: size.width, height: size.height)
            .dragsSheet(art) { g, ended in
                guard may(\.skip) else { return }
                if ended { SleeveDeck.shared.release(g.velocity.width) } else { SleeveDeck.shared.drag(g.translation.width) }
            }
            .accessibilityHidden(true)
        if flying { Flight(place: place, away: away) }
        if panel == .lyrics {
            LyricsPanel(song: song, back: { show(.art) }, more: { menu(song) }).environment(\.coverFlies, flying).frame(width: size.width, height: max(1, room)).offset(y: top).transition(.opacity)
        }
        if panel == .queue {
            QueuePanel(sheet: { sheet = $0 }, push: push, back: { show(.art) }).padding(.horizontal, QueuePanel.side).frame(width: size.width, height: max(1, room)).offset(y: top).transition(.opacity)
        }
        if panel == .mix, let picture = panels.mix {
            MixPanel(picture: picture, back: { show(.art) }, height: max(1, room))
                .frame(width: size.width, height: max(1, room)).offset(y: top).transition(.opacity)
        }
        // The panels scroll, so there only the strip above them puts the player away.
        if !art { Color.clear.frame(width: size.width, height: top + 4).contentShape(Rectangle()).dragsSheet() }

        titleRow(song).measured { parts.title = $0 }.dragsSheet(art).offset(y: title).opacity(panel == .lyrics ? 0 : 1).allowsHitTesting(panel != .lyrics).accessibilityHidden(panel == .lyrics)
        seekBar(now).measured { parts.seek = $0 }.offset(y: seek)
        transports(now).measured { parts.transport = $0 }.dragsSheet(art).offset(y: transport)
        destination(now).frame(maxWidth: .infinity).measured { parts.output = $0 }.offset(y: output)
    }

    /// The sleeve where it lies: not while its cover flies, to the mini player or to the lyrics.
    private struct Resting: View {
        let place: SleevePlace, away: Mover, flying: Bool, dissolve: Double
        var body: some View {
            ZStack(alignment: .topLeading) {
                Color.clear
                SleeveRecords(place: place).opacity(dissolve).modifier(Lies(away: away, flying: flying))
            }
        }

        private struct Lies: ViewModifier {
            let away: Mover, flying: Bool
            func body(content: Content) -> some View {
                let sheet = PlayerSheet.shared
                content.opacity(flying || away.value > 0 || (sheet.progress.value < 1 && sheet.coverInFlight) ? 0 : 1)
            }
        }
    }

    private struct Flight: View {
        let place: SleevePlace, away: Mover
        var body: some View { PanelFlight(place: place, away: away.value) }
    }

    // MARK: sideways

    /// On its side the cover or a panel stands on the left, the controls in a column beside it.
    @ViewBuilder private func across(_ song: Item, _ now: Now, _ place: SleevePlace, _ size: CGSize, _ safe: UIEdgeInsets) -> some View {
        let at = place.rect.maxX - 28
        SwiftUI.Group {
            switch panel {
            case .art: SleeveRecords(place: place).frame(width: size.width, height: size.height, alignment: .topLeading)
            case .lyrics: LyricsPanel(song: song, back: { show(.art) }, more: { menu(song) }, headed: false).padding(.leading, safe.left).frame(width: at, height: size.height)
            case .mix:
                if let picture = panels.mix {
                    MixPanel(picture: picture, back: { show(.art) }, height: size.height)
                        .padding(.leading, safe.left).frame(width: at, height: size.height)
                }
            case .queue: QueuePanel(sheet: { sheet = $0 }, push: push, back: { show(.art) }).padding(.horizontal, QueuePanel.side).padding(.leading, safe.left).padding(.top, 12).frame(width: at, height: size.height)
            }
        }
        .transition(.opacity)
        VStack(spacing: 0) {
            titleRow(song)
            seekBar(now)
            transports(now)
            destination(now)
        }
        .padding(.trailing, safe.right)
        .frame(width: size.width - at, height: size.height)
        .contentShape(Rectangle())
        .dragsSheet()
        .offset(x: at)
    }

    // MARK: parts

    private func titleRow(_ song: Item) -> some View {
        HStack(alignment: .center, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                ReadOut(text: song.key.isEmpty ? "" : Say.title(song.title), times: PlayerSheet.shared.shown ? 2 : 0) { $0.type(26, .semibold, .title, most: 34).tracking(-0.3) }.foregroundStyle(tone(.on))
                // Each keeps its line when empty, so the seek bar and the transport stay put.
                link(song.subtitle, .medium, 16, .on60, song.artistId.isEmpty ? nil : .page(PageRef(kind: NORI_PAGE_ARTIST, arg: song.artistId, title: song.subtitle)))
                link(Say.album(song.album, id: song.albumId), .regular, 14, .on45, song.albumId.isEmpty ? nil : .page(PageRef(kind: NORI_PAGE_ALBUM, arg: song.albumId, title: song.album, cover: song.cover)))
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            // Another song's words cross-fade in.
            .id(song.station ? "\(song.key) \(song.title)" : song.key)
            .transition(.asymmetric(insertion: .opacity.animation(Theme.shared.fade), removal: .opacity.animation(Theme.shared.fadeOut)))
            HStack(spacing: 4) {
                if Nori.shared.rules.stars, !song.unsealed, !Nori.shared.now.jam { Seal(item: song, size: 28) }
                GlyphButton(glyph: Iconoir.moreHoriz, label: Say.more, size: 28) { menu(song) }
            }
            .offset(x: 8)
        }
        .animation(Theme.shared.fade, value: song.station ? "\(song.key) \(song.title)" : song.key)
        .padding(.horizontal, Self.gutter)
        .padding(.top, 2)
    }

    private func tone(_ role: Look.Role) -> Color { (SleeveDeck.shared.look ?? Theme.shared.look)[role] }

    private func seekBar(_ now: Now) -> some View {
        SeekBar(now: now, shown: PlayerSheet.shared.shown, mix: transition, mixOpen: panel == .mix && mixHere) {
            if panel == .mix { show(.art) } else { wantsMix.toggle() }
        }
        .padding(.horizontal, Self.gutter).padding(.vertical, 4)
        .zIndex(1)
    }

    private func transports(_ now: Now) -> some View {
        // What a jam's guest may not use is left out; its play is its own listening.
        let audio = now.jam ? Nori.shared.jam?.guestAudio ?? 0 : 0
        return VStack(spacing: 8) {
        HStack(spacing: 0) {
            GlyphButton(glyph: Iconoir.quoteMessage, label: Say.lyrics, side: 48, lit: panel == .lyrics, idle: true) { show(panel == .lyrics ? .art : .lyrics) }
                .offset(y: 2).disabled(now.song?.station == true).opacity(now.song?.station == true ? 0.3 : 1)
            Spacer(minLength: 0)
            // The buttons send the record across as a swipe does; a previous that only starts this song again doesn't.
            if may(\.skip) { transport(Iconoir.rewindSolid, Say.previous) { if panel != .art || !SleeveDeck.shared.press(1) { nori_ios_previous() } } }
            Spacer(minLength: 0)
            let playing = now.jam ? Nori.shared.jam?.playing ?? false : now.playing
            if audio != 0 { JamAudioButton(audio: audio, size: 60, side: 68) } else if may(\.play) {
                Button { Haptics.tap(); nori_ios_toggle() } label: { PlayPause(playing: playing, waits: now.buffering, size: 60).frame(width: 68, height: 68) }
                    .buttonStyle(Pressed()).accessibilityLabel(playing ? Say.pause : Say.play)
            }
            Spacer(minLength: 0)
            if may(\.skip) { transport(Iconoir.forwardSolid, Say.next) { if panel != .art || !SleeveDeck.shared.press(-1) { nori_ios_next() } } }
            Spacer(minLength: 0)
            GlyphButton(glyph: Iconoir.playlist, label: Say.queue, side: 48, lit: panel == .queue, idle: true) { show(panel == .queue ? .art : .queue) }
        }
        // Paused here while the jam plays on, or by its host.
        if now.jam, let words = audio == 1 ? L("Listen here") : audio == 4 ? L("Paused by host") : audio == 3 || audio == 0 && Nori.shared.jam?.pausedHere == true ? Say.jamPausedHere : nil {
            Text(words).type(15, most: 21).foregroundStyle(tone(.on60))
        }
        }
        .padding(.horizontal, 18)
        .padding(.top, 18)
    }

    /// Whether a jam guest's role lets it use a control; anyone else may.
    private func may(_ what: KeyPath<Jam, Int>) -> Bool {
        guard Nori.shared.now.jam, let jam = Nori.shared.jam else { return true }
        return jam[keyPath: what] != 0
    }

    private func transport(_ glyph: [GlyphPart], _ label: String, _ run: @escaping () -> Void) -> some View {
        Button(action: run) { Glyph(glyph, 38).frame(width: 56, height: 56) }
            .buttonStyle(Pressed()).accessibilityLabel(label)
    }

    private func link(_ words: String, _ weight: UIFont.Weight, _ size: CGFloat, _ role: Look.Role, _ to: Route?) -> some View {
        Button { if let to { push(to) } } label: { Text(words.isEmpty ? " " : words).type(size, weight, most: size + 8).foregroundStyle(tone(role)).lineLimit(1) }
            .buttonStyle(Pressed()).disabled(to == nil).accessibilityHidden(words.isEmpty)
    }

    /// Keep the current route available even while hosting or listening to a Jam.
    private func destination(_ now: Now) -> some View {
        let d = takenValue(nori_ios_output_look()) as? [String: Any] ?? [:], cast = Casts.shared.now
        let glyph = now.device != nil ? Glyph.device(now.deviceKind) : cast.map { $0.tv ? Iconoir.tv : Iconoir.soundHigh } ?? Glyph.output(d["glyph"] as? Int ?? 0)
        let words = now.device ?? cast?.name ?? Say.outputLabel(port: d["port"] as? Int ?? 0, name: d["name"] as? String)
        return HStack(spacing: 0) {
            if let volume = now.device != nil ? now.volume : Casts.shared.volume, !now.jam {
                VolumeBar(percent: volume).frame(maxWidth: 168).padding(.leading, Space.gutter)
            }
            Button { devices = true } label: {
                HStack(spacing: 10) { Glyph(glyph, 22); Text(words).type(15, most: 21).lineLimit(1) }
                    .foregroundStyle(tone(now.device == nil && cast == nil ? .onVariant : .on))
                    .padding(.horizontal, 14).frame(minHeight: 48)
            }
            .buttonStyle(Pressed())
            .accessibilityLabel("\(Say.output): \(words)")
            if let speaker = Nori.shared.jam?.adminSpeaker, now.jam, speaker != 0 {
                JamAudioButton(audio: speaker, size: 22, side: 48, speaker: true)
            }
        }
        .frame(minHeight: 48)
        .padding(.vertical, 2)
        .frame(maxWidth: .infinity)
        .overlay(alignment: .bottom) { PluginStatus(song: now.song?.key ?? "").fixedSize(horizontal: false, vertical: true).frame(height: 0, alignment: .top).offset(y: -10) }
    }

    // MARK: panels

    /// The panels dissolve into each other while the controls they share move. Between the cover and the lyrics
    /// one cover travels: the sleeve shrinks into the lyrics' small one and grows back out of it.
    private func show(_ next: Panel, mix: MixPicture? = nil) {
        if next != .mix { wantsMix = false }
        guard next != panel else { panels.mix = mix; return }
        let ms = Stage.shared.moveMs, flies = (panel == .art || next == .art) && (panel == .lyrics || next == .lyrics) && UIApplication.shared.window.map { $0.bounds.height > $0.bounds.width } ?? true
        let change: Animation? = Theme.shared.still ? nil : .timingCurve(0.4, 0, 0.2, 1, duration: ms / 1000)
        flying = flies && Theme.shared.moves
        if flies { away.glide(next == .lyrics ? 1 : 0, ms: ms, curve: [0.4, 0, 0.2, 1]) { flying = false } } else { away.snap(next == .lyrics ? 1 : 0) }
        withAnimation(change) {
            panels.current = next
            panels.mix = mix
        }
    }

    private func menu(_ song: Item) {
        let list = nori_ios_keep_now(Nori.shared.token())
        if list != 0 { sheet = .song(SongPick(song: song, list: list, index: 0, player: true)) }
    }
}

extension View {
    /// Tells its height as it is laid out.
    fileprivate func measured(_ height: @escaping (CGFloat) -> Void) -> some View { onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height($0) } }
}

/// The native control receives the tap across the row. Its own AirPlay glyph would cover the row's words.
private struct RoutePicker: UIViewRepresentable {
    func makeUIView(context: Context) -> AVRoutePickerView {
        let picker = AVRoutePickerView()
        picker.prioritizesVideoDevices = false
        picker.tintColor = .clear
        picker.activeTintColor = .clear
        return picker
    }

    func updateUIView(_ picker: AVRoutePickerView, context: Context) {}

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: AVRoutePickerView, context: Context) -> CGSize? {
        proposal.replacingUnspecifiedDimensions(by: CGSize(width: 44, height: 44))
    }
}

/// A panel asked of the player from elsewhere.
@MainActor @Observable final class PanelAsked {
    static let shared = PanelAsked()
    var panel: Player.Panel?
}

/// A sheet as tall as its page. Only the content scrolls, and only once the screen has no more room for it.
struct PlaybackSheet<Content: View, Footer: View>: View {
    let title: String
    var back: (() -> Void)?
    @ViewBuilder let content: Content
    @ViewBuilder let footer: Footer
    @Environment(\.dismiss) private var dismiss
    @State private var head: CGFloat = 44
    @State private var page: CGFloat = 320
    @State private var foot: CGFloat = 0

    var body: some View {
        let look = Theme.shared.look
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                if let back { GlyphButton(glyph: Iconoir.navArrowLeft, label: Say.setupBack, size: 21, action: back) }
                Text(title).type(19, .semibold, most: 28).tracking(-0.2).lineLimit(2).accessibilityAddTraits(.isHeader)
                    .padding(.leading, back == nil ? Space.gutter - Space.tight : 0)
                Spacer(minLength: Space.tight)
                GlyphButton(glyph: Iconoir.xmark, label: Say.close, size: 20, quiet: true) { dismiss() }
            }
            .padding(.horizontal, Space.tight)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { head = $0 }
            ScrollView {
                VStack(spacing: 0) { content }.frame(maxWidth: .infinity)
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { page = $0 }
            }
            .scrollBounceBehavior(.basedOnSize)
            // Another page starts at its top.
            .id(title)
            VStack(spacing: 0) { footer }
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { foot = $0 }
        }
        .padding(.bottom, Space.tight)
        .presentationDragIndicator(.hidden)
        .sheetDepth(height: head + page + foot + Space.tight)
        .presentationCornerRadius(Radius.sheet)
        .presentationBackground(look.raised)
        .environment(\.inSheet, true)
        .environment(\.colorScheme, look.dark ? .dark : .light)
        .wearing(look)
    }
}

extension PlaybackSheet where Footer == EmptyView {
    init(title: String, back: (() -> Void)? = nil, @ViewBuilder content: () -> Content) {
        self.init(title: title, back: back, content: content, footer: { EmptyView() })
    }
}

/// The output sheet keeps discovery order only for its lifetime.
struct DevicesSheet: View {
    let push: (Route) -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    private func pick(_ device: String) {
        if device.isEmpty && Casts.shared.now != nil { Ask(name: .castStop).go() }
        // Keep the result in sight, including a refusal from the other device.
        nori_ios_remote_pick(device)
    }

    /// Joins the jam at `link`, one of my other devices' or shown nearby; why it did not shows under the rows.
    private func join(_ link: String) {
        guard joining == nil else { return }
        (joining, failed) = (link, nil)
        Nori.shared.joinFailed = nil
        Nori.shared.join(link, says: false)
    }

    @State private var next: JamSheet.Way?
    /// The device whose page is open, by id.
    @State private var page: String?
    /// The invite of the jam being joined from its row, and why the last one was not.
    @State private var joining: String?
    @State private var failed: String?

    @State private var order: [String] = []

    var body: some View {
        let nori = Nori.shared, now = nori.now, hosted = HostedJam.shared
        let _ = nori.changes
        let snapshot = takenValue(nori_ios_remote_devices(Input.array(order.map(Input.text)).owned(), 1)) as? [String: Any] ?? [:]
        let keys = snapshot["order"] as? [String] ?? []
        let rows = (snapshot["rows"] as? [[String: Any]] ?? []).map(OutputPlace.init)
        // It goes with its device, or once there is nothing to do on it.
        let opened = rows.first { $0.page != nil && $0.text("id") == page }
        // Only the list shows where sync stands.
        let sync = opened == nil ? SyncState.read() : SyncState(d: [:])
        let showJam = now.jam || hosted.on || Setting.value("remoteControl") != "false"
        VStack(spacing: 0) {
            if let next {
                JamSheet(way: next) { self.next = nil }
            } else if let opened {
                PlaybackSheet(title: opened.name, back: { page = nil }) { devicePage(opened) }
            } else {
                PlaybackSheet(title: now.jam ? L("On this device") : L("Playing on")) {
                    ForEach(rows) { output in
                        if output.local && output.active { speakers(output) } else { place(output) }
                    }
                    .padding(.horizontal, Space.gutter - Space.groupInset)
                    if !now.jam {
                        PluginDevices()
                        if !hosted.on, showJam,
                           let nearby = sync.jams.first, let link = nearby["link"] as? String {
                            HStack {
                                PlaceRow(title: Say.nearbyJam(nearby["host"] as? String ?? ""), glyph: Iconoir.community, detail: joining == link ? Say.joining : nil) { join(link) }
                                Button(L("Join")) { join(link) }.padding(.trailing, Space.groupInset)
                            }
                            .padding(.horizontal, Space.gutter - Space.groupInset)
                        }
                    }
                    if let failed { Text(failed).type(15).foregroundStyle(Color.wrong).padding(Space.groupInset) }
                } footer: {
                    if !now.jam {
                        let pair = snapshot["pair"] as? Bool == true && sync.devices.isEmpty
                        PlaceRow(title: pair ? Say.syncPair : L("Manage devices"), glyph: pair ? Iconoir.plus : Iconoir.settings, chevron: true) {
                            if pair && sync.on { dismiss(); push(.pair("")) } else { manage() }
                        }
                        .padding(.horizontal, Space.gutter - Space.groupInset)
                    }
                    if showJam {
                        Hairline().padding(.horizontal, Space.gutter)
                        jamRows(hosted, guest: now.jam)
                            .padding(.horizontal, Space.gutter - Space.groupInset)
                    }
                }
            }
        }
        .onChange(of: keys, initial: true) { _, value in order = value }
        .onChange(of: opened == nil) { _, gone in if gone { page = nil } }
        .onAppear { nori_ios_remote_watch(1); nori_ios_sync_jam_look(1); Ask.outputPicker(open: true).go() }
        .onDisappear { nori_ios_remote_watch(0); nori_ios_sync_jam_look(0); Ask.outputPicker(open: false).go() }
        .onChange(of: nori.joinFailed) { _, why in if let why, joining != nil { (joining, failed) = (nil, why) } }
        .onChange(of: now.jam) { _, joined in
            if joined, joining != nil { dismiss() }
            if !joined, next == .guest { next = nil }
        }
        .task { await Casts.shared.read() }
        .task(id: nori.changes.devices) { await HostedJam.shared.read() }
        .onChange(of: hosted.on) { _, on in if !on, next == .people || next == .invite { next = nil } }
    }

    private func place(_ output: OutputPlace) -> some View {
        let options: (() -> Void)? = output.page == nil ? nil : { page = output.text("id") }
        return PlaceRow(title: output.name, glyph: output.glyph, detail: output.detail, plays: output.active, remote: !output.local, options: options) {
            if output.active { options?() } else { move(output) }
        }
        .disabled(output.active && options == nil)
    }

    /// Another device's page: what plays there, and leaving it or controlling it.
    private func devicePage(_ output: OutputPlace) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: Space.groupInset) {
                Cover(id: output.text("cover"), side: 52)
                VStack(alignment: .leading, spacing: 0) {
                    Text(output.text("title")).type(16, .semibold).foregroundStyle(look.text).lineLimit(1)
                    Text(output.text("artist")).type(13).foregroundStyle(look.soft).lineLimit(1)
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, Space.groupInset).padding(.top, 6).padding(.bottom, 10)
            .accessibilityElement(children: .combine)
            if output.page == "Disconnect" {
                PlaceRow(title: Say.disconnect, glyph: Iconoir.linkSlash, detail: Say.disconnectDetail(playing: output.playing)) {
                    nori_ios_remote_disconnect(output.text("id"))
                    page = nil
                }
            } else {
                PlaceRow(title: Say.connect, glyph: Iconoir.link, detail: Say.connectDetail) {
                    nori_ios_remote_connect(output.text("id"))
                    page = nil
                }
            }
        }
        .padding(.horizontal, Space.gutter - Space.groupInset)
    }

    /// This iPhone while it plays: a tap opens the system's outputs.
    private func speakers(_ output: OutputPlace) -> some View {
        let look = takenValue(nori_ios_output_look()) as? [String: Any] ?? [:]
        let port = look["port"] as? Int ?? 0
        let name = Say.outputName(port: port, name: look["name"] as? String)
        return PlaceLabel(title: output.name, glyph: output.glyph, detail: port == 0 ? output.detail : name, plays: true, chevron: true)
            .accessibilityHidden(true)
            .overlay {
                RoutePicker().accessibilityLabel(output.name).accessibilityValue(name).accessibilityHint(L("Audio output")).accessibilityAddTraits(.isSelected)
            }
    }
}

private struct OutputPlace: Identifiable {
    let row: [String: Any], data: [String: Any]
    init(_ raw: [String: Any]) {
        row = raw["row"] as? [String: Any] ?? [:]
        data = raw["data"] as? [String: Any] ?? [:]
    }
    var id: String { row["key"] as? String ?? "" }
    var kind: String { row["kind"] as? String ?? "" }
    var active: Bool { row["active"] as? Bool == true }
    var local: Bool { kind == "Here" }
    func text(_ key: String) -> String { data[key] as? String ?? "" }
    var playing: Bool { data["playing"] as? Bool == true }
    /// What its page offers, "Disconnect" or "Connect"; nil: it has none.
    var page: String? { data["page"] as? String }
    var name: String { local ? Say.thisIPhone : text("name") }
    @MainActor var glyph: [GlyphPart] {
        if local { return Iconoir.smartphoneDevice }
        if kind == "Device" { return Glyph.device(data["type"] as? Int ?? 0) }
        return Casts.glyph(text("look"))
    }
    @MainActor var detail: String? {
        switch row["detail"] as? String {
        case "Playing" where local:
            // Said while another device plays too, even with the music here paused.
            Nori.shared.now.playing ? Nori.shared.now.song.map { LF("Playing %@", $0.title.isolatedName) } : nil
        case "Bring": Say.moveHere
        case "Playing": LF("Playing %@", text("title").isolatedName)
        case "Through": LF("Through %@", text("via"))
        case "Offline": L("Offline")
        case "Refused": Say.refused(data["refused"] as? Int ?? 0)
        case "Plugin": ["nori.dlna": "DLNA", "community.dlna": "DLNA", "nori.chromecast": "Chromecast"][text("plugin")] ?? text("plugin")
        default: nil
        }
    }
}

private extension DevicesSheet {
    func manage() { dismiss(); push(.yourDevices) }

    func move(_ output: OutputPlace) {
        switch output.kind {
        case "Target":
            Ask.castTo(plugin: output.text("plugin"), id: output.text("id"), name: output.name).go()
            nori_ios_remote_pick("")
            dismiss()
        case "Reached":
            nori_ios_remote_cast_on(output.text("plugin"), output.text("id"))
            if !HostedJam.shared.on { dismiss() }
        case "Device", "Here": pick(output.text("id"))
        default: break
        }
    }

    @ViewBuilder func jamRows(_ hosted: HostedJam, guest: Bool) -> some View {
        if guest || hosted.on {
            VStack(alignment: .leading, spacing: 0) {
                JamRow(guest: guest) { next = $0 }
                JamNotes(guest: guest)
            }
            .padding(.horizontal, Space.groupInset)
        } else {
            HStack {
                PlaceRow(title: Say.startJam, glyph: Iconoir.community) { next = .start }
                    .disabled(hosted.start != "Offered").opacity(hosted.start == "Offered" ? 1 : 0.5)
                Button(L("Join")) { next = .join }.padding(.trailing, Space.groupInset)
            }
            if hosted.start == "Unsupported" { Text(L("This library can’t play for guests")).type(13).foregroundStyle(look.soft) }
        }
    }
}

private struct PlaceRow: View {
    let title: String, glyph: [GlyphPart]
    var detail: String?
    var plays = false, remote = false, chevron = false
    /// Opens its page, from a button of its own at the row's end.
    var options: (() -> Void)?
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            PlaceLabel(title: title, glyph: glyph, detail: detail, plays: plays, remote: remote, chevron: chevron, trailing: options == nil ? Space.groupInset : 44)
        }
        .buttonStyle(Pressed())
        .accessibilityAddTraits(plays ? .isSelected : [])
        .overlay(alignment: .trailing) {
            if let options { GlyphButton(glyph: Iconoir.navArrowRight, label: Say.deviceOptions(title), size: 18, quiet: true, action: options) }
        }
        ._trait(RowInset.self, Space.groupInset * 2 + 20)
    }
}

private struct PlaceLabel: View {
    let title: String, glyph: [GlyphPart]
    var detail: String?
    var plays = false, remote = false, chevron = false
    var trailing = Space.groupInset
    @Environment(\.look) private var look

    var body: some View {
        let ink = plays && !remote ? look.lit : look.text
        HStack(spacing: 0) {
            Glyph(glyph, 20).padding(.trailing, Space.groupInset)
            VStack(alignment: .leading, spacing: 0) {
                Text(title).type(16, plays ? .semibold : .regular).lineLimit(1)
                if let detail, !detail.isEmpty { Text(detail).type(13).foregroundStyle(look.soft).lineLimit(1) }
            }
            .layoutPriority(1)
            Spacer(minLength: 8)
            if chevron { Glyph(Iconoir.navArrowRight, 18).foregroundStyle(plays ? ink : look.soft) } else if plays { Glyph(Iconoir.check, 21) }
        }
        .foregroundStyle(ink)
        .padding(.leading, Space.groupInset).padding(.trailing, trailing).padding(.vertical, 4).frame(minHeight: 54).contentShape(Rectangle())
        .background(plays ? ink.opacity(0.08) : Color.clear, in: RoundedRectangle(cornerRadius: Radius.tile))
    }
}

/// Another device's volume.
struct VolumeBar: View {
    let percent: Int
    @State private var held: Double?
    @Environment(\.look) private var look
    var body: some View {
        HStack(spacing: 12) {
            Glyph(Iconoir.soundLow, 20).foregroundStyle(look.soft)
            NoriSlider(value: held ?? Double(percent) / 100, range: 0...1) { held = $0; nori_ios_set_volume(Float($0)) } ended: { held = nil }
                .accessibilityLabel(L("Volume"))
            Glyph(Iconoir.soundHigh, 20).foregroundStyle(look.soft)
        }
    }
}
