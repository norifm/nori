import AVKit
import SwiftUI

/// The player: the cover from edge to edge melting into the page, the title with the seal and more, the seek
/// bar, then lyrics, previous, play, next and queue, then where the sound goes. Lyrics and the queue take the
/// cover's place, and the controls they share move between their places. While another device plays, it shows
/// and controls that device's music; a jam guest's is the jam's.
struct Player: View {
    let push: (Route) -> Void

    enum Panel { case art, lyrics, queue }
    @State private var panel = Panel.art
    /// The panels shown now: the one left stays until the change is over.
    @State private var away = Mover(0)
    @State private var flying = false
    @State private var sheet: PageSheet?
    @State private var devices = false
    @State private var parts = Parts()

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
                DeckPage(place: place).modifier(Backdrop(place: place))
                if panel == .lyrics, !wide { FlyingThumb(song: song) } else if let page = PlayerSheet.shared.page { PageFlight(place: place, page: page) } else { FlyingCover(place: place).modifier(Shelf(solid: true)) }
                ZStack(alignment: .topLeading) {
                    if wide { across(song, now, place, size, safe) } else { upright(song, now, place, size, safe) }
                }
                .frame(width: size.width, height: size.height, alignment: .topLeading)
                .modifier(Front())
            }
            .background { LoopDirector(art: panel == .art && !flying) }
            .onChange(of: place, initial: true) { deck.placed(place) }
            .onChange(of: panel == .queue || wide, initial: true) { PlayerSheet.shared.fliesCover = !(panel == .queue || wide) }
            .onChange(of: panel == .art && !wide, initial: true) { PlayerSheet.shared.meetsPage = panel == .art && !wide }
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
        .onChange(of: PlayerSheet.shared.shown) { _, on in if on { deck.seen() } else { deck.rest() } }
        // A station has no lyrics.
        .onChange(of: now.song?.station == true) { _, station in if station, panel == .lyrics { show(.art) } }
    }

    /// The player's page on the way: up as a shelf, or in place behind a cover it shares with the page under it. One view
    /// either way, scaled or moved: the choice falls as a move sets out, and must not build the player anew.
    private struct Backdrop: ViewModifier {
        let place: SleevePlace
        func body(content: Content) -> some View {
            let page = PlayerSheet.shared.page
            content
                .modifier(PageShelf(on: page != nil, foot: { t in page.map { PageFlight.box(t, $0, place).maxY } ?? 0 }, rest: place.rect.maxY))
                .modifier(Shelf(on: page == nil))
        }
    }

    private struct Front: ViewModifier {
        func body(content: Content) -> some View {
            let page = PlayerSheet.shared.page
            content.modifier(PageShelf(on: page != nil)).modifier(Shelf(on: page == nil))
        }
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
        // With the cover the spare room is shared out between them; under a panel they stand at the foot.
        let output = end - parts.output - (art ? free * 0.25 / 0.37 : 0)
        let transport = output - parts.transport - (art ? free * 0.10 / 0.37 : 0)
        let seek = transport - parts.seek, title = seek - parts.title
        let top = max(safe.top, 20) + 22, room = (panel == .lyrics ? seek : title) - top

        Resting(place: place, away: away, flying: flying, dissolve: panel == .queue ? 0 : 1)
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
            QueuePanel(sheet: { sheet = $0 }, push: push, back: { show(.art) }).padding(.horizontal, 26).frame(width: size.width, height: max(1, room)).offset(y: top).transition(.opacity)
        }
        // Lyrics and the queue scroll, so there only the strip above them puts the player away.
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

    /// On its side the cover, the lyrics or the queue stand on the left, the controls in a column beside them.
    @ViewBuilder private func across(_ song: Item, _ now: Now, _ place: SleevePlace, _ size: CGSize, _ safe: UIEdgeInsets) -> some View {
        let at = place.rect.maxX - 28
        SwiftUI.Group {
            switch panel {
            case .art: SleeveRecords(place: place).frame(width: size.width, height: size.height, alignment: .topLeading)
            case .lyrics: LyricsPanel(song: song, back: { show(.art) }, more: { menu(song) }, headed: false).padding(.leading, safe.left).frame(width: at, height: size.height)
            case .queue: QueuePanel(sheet: { sheet = $0 }, push: push, back: { show(.art) }).padding(.horizontal, 26).padding(.leading, safe.left).padding(.top, 12).frame(width: at, height: size.height)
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
                if Nori.shared.rules.stars, !song.station, !Nori.shared.now.jam { Seal(item: song, size: 28) }
                GlyphButton(glyph: Iconoir.moreHoriz, label: Say.more, size: 28) { menu(song) }
            }
            .offset(x: 8)
        }
        .animation(Theme.shared.fade, value: song.station ? "\(song.key) \(song.title)" : song.key)
        .padding(.horizontal, Self.gutter)
        .padding(.top, 2)
    }

    private func tone(_ role: Look.Role) -> Color { (SleeveDeck.shared.look ?? Theme.shared.look)[role] }

    private func seekBar(_ now: Now) -> some View { SeekBar(now: now, shown: PlayerSheet.shared.shown).padding(.horizontal, Self.gutter).padding(.vertical, 4) }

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
        if now.jam, let words = audio == 4 ? L("Paused by host") : audio == 3 || audio == 0 && Nori.shared.jam?.pausedHere == true ? Say.jamPausedHere : nil {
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

    /// Where the sound goes, by glyph and name; while a jam is on its button stands there, with an admin's own speaker.
    private func destination(_ now: Now) -> some View {
        let d = takenJSON(nori_ios_output_look()) as? [String: Any] ?? [:], cast = Casts.shared.now
        let glyph = now.device != nil ? Glyph.device(now.deviceKind) : cast.map { $0.tv ? Iconoir.tv : Iconoir.soundHigh } ?? Glyph.output(d["glyph"] as? Int ?? 0)
        let words = now.device ?? cast?.name ?? Say.outputLabel(port: d["port"] as? Int ?? 0, name: d["name"] as? String)
        return HStack(spacing: 0) {
            if now.jam || HostedJam.shared.on {
                JamButton(size: 20) { if now.jam { show(.queue) } else { devices = true } }
                if let speaker = Nori.shared.jam?.adminSpeaker, now.jam, speaker != 0 { JamAudioButton(audio: speaker, size: 22, side: 48, speaker: true) }
            } else {
                Button { devices = true } label: {
                    HStack(spacing: 10) { Glyph(glyph, 22); Text(words).type(15, most: 21).lineLimit(1) }.foregroundStyle(tone(now.device == nil && cast == nil ? .onVariant : .on)).padding(.horizontal, 14).frame(minHeight: 48)
                }
                .buttonStyle(Pressed())
                .accessibilityLabel("\(Say.output): \(words)")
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
    private func show(_ next: Panel) {
        guard next != panel else { return }
        let ms = Stage.shared.moveMs, flies = (panel == .art || next == .art) && (panel == .lyrics || next == .lyrics) && UIApplication.shared.window.map { $0.bounds.height > $0.bounds.width } ?? true
        let change: Animation? = Theme.shared.still ? nil : .timingCurve(0.4, 0, 0.2, 1, duration: ms / 1000)
        flying = flies && Theme.shared.moves
        if flies { away.glide(next == .lyrics ? 1 : 0, ms: ms, curve: [0.4, 0, 0.2, 1]) { flying = false } } else { away.snap(next == .lyrics ? 1 : 0) }
        withAnimation(change) { panel = next }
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

/// The system's output picker, pressed on the app's behalf: it has no call of its own.
struct RoutePicker: UIViewRepresentable {
    @Binding var open: Bool
    func makeUIView(context: Context) -> AVRoutePickerView {
        let v = AVRoutePickerView()
        v.prioritizesVideoDevices = false
        v.alpha = 0.011
        return v
    }
    func updateUIView(_ v: AVRoutePickerView, context: Context) {
        guard open else { return }
        DispatchQueue.main.async {
            open = false
            v.subviews.compactMap { $0 as? UIButton }.first?.sendActions(for: .touchUpInside)
        }
    }
}

/// A panel asked of the player from elsewhere.
@MainActor @Observable final class PanelAsked {
    static let shared = PanelAsked()
    var panel: Player.Panel?
}

/// Where the music plays: this phone and its outputs, speakers plugins cast to, my other devices; a jam to
/// start or join; and offline mode.
struct DevicesSheet: View {
    let push: (Route) -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    /// The music goes to one place: wherever it goes now, a cast's device stops.
    private func pick(_ device: String) {
        if Casts.shared.now != nil { Ask.castStop.go() }
        nori_ios_remote_pick(device)
        dismiss()
    }

    /// Joins the jam at `link`, one of my other devices' or shown nearby; why it did not shows under the rows.
    private func join(_ link: String) {
        guard joining == nil else { return }
        (joining, failed) = (link, nil)
        Nori.shared.joinFailed = nil
        Nori.shared.join(link, says: false)
    }

    @State private var routes = false
    @State private var next: JamSheet.Way?
    /// The invite of the jam being joined from its row, and why the last one was not.
    @State private var joining: String?
    @State private var failed: String?

    var body: some View {
        let nori = Nori.shared, now = nori.now
        let _ = nori.changes
        let d = takenJSON(nori_ios_remote_devices()) as? [String: Any] ?? [:], devices = d["devices"] as? [[String: Any]] ?? [], reached = d["reached"] as? [[String: Any]] ?? []
        let casts = Casts.shared, hosted = HostedJam.shared
        let remote = Setting.value("remoteControl") != "false", jams = remote && !now.jam
        let found = SyncState.read().jams
        SheetPage(title: L("Playing on")) {
            Group {
                PlaceRow(title: Say.thisIPhone, glyph: Iconoir.smartphoneDevice, plays: d["here"] as? Bool ?? true && casts.now == nil) { pick("") }
                // A plugin's device, playing: picking this phone above ends the cast.
                if let cast = casts.now { PlaceRow(title: cast.name, glyph: Casts.glyph(cast.look), detail: casts.target ? L("Playing there") : L("Casting"), end: casts.volume.map { "\($0) %" }, plays: true) {} }
                // What plugins found on the network, as any other place the music can go.
                ForEach(casts.targets.indices, id: \.self) { i in
                    let t = casts.targets[i], name = t["name"] as? String ?? ""
                    PlaceRow(title: name, glyph: Casts.glyph(t["look"] as? String ?? "")) {
                        Ask.castTo(plugin: t["plugin"] as? String ?? "", id: t["id"] as? String ?? "", name: name).go()
                        nori_ios_remote_pick("")
                        dismiss()
                    }
                }
                // While a jam is hosted the music stays here.
                if !hosted.on {
                    ForEach(devices.indices, id: \.self) { i in
                        let v = devices[i], song = [v["title"] as? String, v["artist"] as? String].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
                        PlaceRow(title: v["name"] as? String ?? "", glyph: Glyph.device(v["kind"] as? Int ?? 0), detail: song.isEmpty ? Say.deviceIdle : song, end: v["nearby"] as? Bool == true ? L("Nearby") : nil, plays: v["active"] as? Bool == true) { pick(v["id"] as? String ?? "") }
                    }
                    // A speaker another device casts to: the music goes through that device.
                    ForEach(reached.indices, id: \.self) { i in
                        PlaceRow(title: reached[i]["name"] as? String ?? "", glyph: Casts.glyph(reached[i]["look"] as? String ?? ""), detail: LF("Through %@", reached[i]["via"] as? String ?? "")) {
                            if casts.now != nil { Ask.castStop.go() }
                            nori_ios_remote_cast_on(Int32(i))
                            dismiss()
                        }
                    }
                }
            }
            if !hosted.on, let why = Say.refused(d["refused"] as? Int ?? 0) { Text(why).type(15).foregroundStyle(Color.wrong).padding(.horizontal, Space.gutter).padding(.vertical, 6) }
            if let volume = now.volume, now.device != nil {
                VolumeBar(percent: volume).padding(.horizontal, Space.gutter).padding(.top, 10)
            }
            Group {
                // iOS has the phone's own outputs, and AirPlay's, in a picker of its own.
                SheetRow(title: L("Audio output"), glyph: Iconoir.soundHigh) { routes = true }.background { RoutePicker(open: $routes).frame(width: 44, height: 44) }
                if hosted.on {
                    GroupRow(title: Say.yourJam, detail: hosted.line, glyph: Iconoir.community, action: { dismiss(); PanelAsked.shared.panel = .queue; nori.playerOpen = true }) {
                        GlyphButton(glyph: Iconoir.logOut, label: L("End"), size: 22) { hosted.does(.jamEnd) }.padding(.trailing, -10)
                    }
                } else if jams {
                    if hosted.start == "Offered" { SheetRow(title: Say.startJam, glyph: Iconoir.community) { next = .start } } else if hosted.start == "Unsupported" {
                        SheetRow(title: Say.startJam, glyph: Iconoir.community, detail: L("This library can’t play for guests")) {}.disabled(true)
                    }
                    SheetRow(title: L("Join a Jam…"), glyph: Iconoir.userPlus) { next = .join }
                    ForEach(found.indices, id: \.self) { i in
                        let link = found[i]["link"] as? String ?? ""
                        SheetRow(title: Say.nearbyJam(found[i]["host"] as? String ?? ""), glyph: Iconoir.antennaSignal, detail: joining == link ? Say.joining : nil) { join(link) }.transition(.opacity)
                    }
                }
            }
            if let failed { Text(failed).type(15).foregroundStyle(Color.wrong).padding(.horizontal, Space.gutter).padding(.vertical, 6) }
            if hosted.on { JamPeople { next = $0 }.transition(.opacity) }
            Group {
                if SyncState.read().on { SheetRow(title: Say.syncPair, glyph: Iconoir.plus) { dismiss(); push(.pair("")) } }
                SheetRow(title: Say.yourDevices, glyph: Iconoir.settings) { dismiss(); push(.yourDevices) }
            }
            PluginDevices()
        }
        .animation(Theme.shared.motion, value: found.count)
        .onAppear { nori_ios_remote_watch(1); nori_ios_sync_jam_look(1); Ask.outputPicker(open: true).go() }
        .onDisappear { nori_ios_remote_watch(0); nori_ios_sync_jam_look(0); Ask.outputPicker(open: false).go() }
        .onChange(of: nori.joinFailed) { _, why in if let why, joining != nil { (joining, failed) = (nil, why) } }
        .onChange(of: now.jam) { _, joined in if joined, joining != nil { dismiss() } }
        .task { await Casts.shared.read() }
        .task(id: nori.changes.devices) { await HostedJam.shared.read() }
        .sheet(item: $next) { JamSheet(way: $0).environment(\.look, look) }
    }
}

/// A place the music can play: the one playing has its name and glyph in the accent, the rest are ink.
private struct PlaceRow: View {
    let title: String, glyph: [GlyphPart]
    var detail: String?, end: String?
    var plays = false
    let action: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        Button(action: action) {
            HStack(spacing: 0) {
                Glyph(glyph, 20).padding(.trailing, Space.groupInset)
                VStack(alignment: .leading, spacing: 0) {
                    Text(title).type(16).lineLimit(1)
                    if let detail, !detail.isEmpty { Text(detail).type(13).foregroundStyle(look.soft).lineLimit(1) }
                }
                Spacer(minLength: 8)
                if let end { Text(end).type(13, most: 19).foregroundStyle(look.soft).lineLimit(1) }
            }
            .foregroundStyle(plays ? look.lit : look.text)
            .padding(.horizontal, Space.groupInset).padding(.vertical, 8).frame(minHeight: 52).contentShape(Rectangle())
        }
        .buttonStyle(Pressed())
        .accessibilityAddTraits(plays ? .isSelected : [])
        ._trait(RowInset.self, Space.groupInset * 2 + 20)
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
                .accessibilityLabel(Say.volume)
            Glyph(Iconoir.soundHigh, 20).foregroundStyle(look.soft)
        }
    }
}
