import SwiftUI

/// The AutoMix transition in the cover's place: both songs' sound on one clock, what the mix does and when. Tap or
/// drag the chart to go there, tap a letter to look at that moment. The plan and the clock are the core's
/// (`nori_ios_mix_screen`, `nori_ios_mix_clock`), drawn as Android's See mix (`MixSheet.kt`).
struct MixPanel: View {
    let picture: MixPicture
    let back: () -> Void
    /// The chart shares this height with the scrollable cues.
    let height: CGFloat

    @State private var inspect: Int?
    @State private var activeCues: [Int] = []
    @State private var zoomed = false
    /// Where a seek asked to go. The head waits there until the music is there.
    @State private var landing: Landing?
    @Environment(\.look) private var look
    @Environment(\.scenePhase) private var phase

    struct Landing: Equatable { let at: Double, index: Int }

    /// Align the lane titles with the song title below the chart.
    private static let side = Player.gutter - Space.groupInset

    var body: some View {
        let now = Nori.shared.now, live = picture.live
        let follows = live && inspect == nil
        // Still frames while nothing moves, and none behind another app or a locked screen.
        let rests = !PlayerSheet.shared.shown || phase != .active || !now.playing || now.buffering || inspect != nil
        VStack(spacing: 0) {
            TimelineView(.animation(minimumInterval: live ? (Theme.shared.moves ? 1 / 30 : 0.2) : 0.5, paused: rests)) { _ in
                VStack(spacing: 0) {
                    let head = picture.head(now, inspect)
                    header(head, follows: follows)
                    chart(picture, head)
                        .onChange(of: picture.activeCues(at: follows ? head.ms : inspect), initial: true) { _, value in activeCues = value }
                }
            }
            .padding(.horizontal, Self.side)
            cues(picture)
        }
        .frame(height: height, alignment: .top)
        // Another pair, or this one begins: what was looked at is over.
        .onChange(of: picture.id) { (inspect, zoomed, landing) = (nil, false, nil) }
        .onChange(of: now.stamp) { checkLanding(now) }
        .task(id: landing) {
            guard landing != nil else { return }
            try? await Task.sleep(for: .seconds(4))
            if !Task.isCancelled { landing = nil }
        }
    }

    private var graph: CGFloat { min(222, max(84, min(height - 200, height * 0.42))) }

    private func header(_ head: MixHead, follows: Bool) -> some View {
        HStack(spacing: Space.tight) {
            Text(follows ? Say.mixing : L("Preview")).type(15, .semibold, most: 20)
                .foregroundStyle(follows ? look.lit : look.text).lineLimit(1).accessibilityAddTraits(.isHeader)
            Text("\(MixPicture.time(head.ms)) / \(MixPicture.time(picture.length))").type(13, .medium, .digits, most: 17).foregroundStyle(look.soft).lineLimit(1)
            Spacer(minLength: 0)
            if picture.live, !follows {
                Button(L("Follow mix")) { inspect = nil }.type(13, .semibold, most: 17).foregroundStyle(look.lit).lineLimit(1).buttonStyle(Pressed()).frame(minHeight: 44)
            }
            GlyphButton(glyph: zoomed ? Iconoir.minusCircle : Iconoir.plusCircle, label: zoomed ? L("Full mix") : L("Zoom in"), size: 20, side: 40, quiet: true) {
                withAnimation(Theme.shared.motion) { zoomed.toggle() }
            }
            GlyphButton(glyph: Iconoir.xmark, label: Say.close, size: 20, side: 40, quiet: true, action: back)
                .keyboardShortcut(.cancelAction)
        }
        .frame(height: 44)
        .padding(.leading, Space.groupInset)
    }

    private func chart(_ p: MixPicture, _ head: MixHead) -> some View {
        VStack(spacing: 0) {
            MixDeck(lane: p.outgoing, ink: MixInk.outgoing, at: head.ms, length: p.length)
            MixGraph(picture: p, zoom: zoomed ? min(10, max(1, CGFloat(p.length) / 8800)) : 0.5, head: head, landing: landing?.at, chosen: inspect, seekable: Nori.shared.now.song?.station != true,
                     seek: { seek(p, $0) }, look: { inspectCue(at: $0) })
                .frame(height: graph)
            MixDeck(lane: p.incoming, ink: MixInk.incoming, at: head.ms, length: p.length)
            HStack(spacing: Space.row) {
                legend(L("Volume"), MixInk.volume)
                if !p.outgoing.bass.isEmpty { legend(L("Bass"), MixInk.bass) }
                if !p.outgoing.filter.isEmpty || !p.incoming.filter.isEmpty { legend(L("Filter"), MixInk.filter) }
            }
            .frame(maxWidth: .infinity).frame(height: 28)
            .background(.white.opacity(0.05))
        }
        .background(MixInk.paper)
        .clipShape(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
        .id(p.pair)
        .transition(.opacity)
    }

    private func legend(_ words: String, _ ink: Color) -> some View {
        HStack(spacing: 5) {
            Capsule().fill(ink).frame(width: 14, height: 2)
            Text(words).type(12, .medium, most: 15).foregroundStyle(MixInk.volume).lineLimit(1)
        }
    }

    /// What the mix does, by the chart's letters. A tap looks at that moment without leaving the music; again, goes back.
    private func cues(_ p: MixPicture) -> some View {
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(p.cues.indices, id: \.self) { i in
                    let cue = p.cues[i], chosen = activeCues.contains(i)
                    Button { inspectCue(at: cue.at) } label: {
                        HStack(alignment: .top, spacing: Space.row) {
                            Text(cue.letter).type(12, .semibold, most: 14).foregroundStyle(MixInk.paper).frame(width: 22, height: 22).background(cue.ink, in: Circle())
                            VStack(alignment: .leading, spacing: 1) {
                                Text(cue.title).type(14, .semibold, most: 20).foregroundStyle(chosen ? look.lit : look.text)
                                Text(cue.info).type(13, most: 19).foregroundStyle(look.soft)
                            }
                            .multilineTextAlignment(.leading)
                            Spacer(minLength: 0)
                            VStack(alignment: .trailing, spacing: 1) {
                                Text(MixPicture.time(cue.at))
                                if cue.end > cue.at { Text("– " + MixPicture.time(cue.end)) }
                            }
                            .type(12, .medium, .digits, most: 16).foregroundStyle(look.soft).padding(.top, 2)
                        }
                        .padding(.horizontal, Space.groupInset).padding(.vertical, Space.tight).frame(minHeight: 44)
                        .background(chosen ? look.lit.opacity(0.09) : .clear, in: RoundedRectangle(cornerRadius: Radius.card, style: .continuous))
                    }
                    .buttonStyle(Pressed())
                    .accessibilityElement(children: .combine)
                    .accessibilityAddTraits(chosen ? .isSelected : [])
                }
            }
            .padding(.top, Space.tight).padding(.bottom, Space.section)
        }
        .scrollIndicators(.hidden)
        .scrollBounceBehavior(.basedOnSize)
        .padding(.horizontal, Self.side)
        .mask { VStack(spacing: 0) { Color.black; LinearGradient(colors: [.black, .clear], startPoint: .top, endPoint: .bottom).frame(height: Space.section) } }
    }

    private func inspectCue(at ms: Int) {
        landing = nil
        inspect = inspect == ms ? nil : ms
        if inspect != nil, !zoomed { withAnimation(Theme.shared.motion) { zoomed = true } }
    }

    private func seek(_ p: MixPicture, _ at: Double) {
        inspect = nil
        let index = nori_ios_mix_seek(p.fromSeq, p.toSeq, Float(at))
        // The queue moved on under the finger.
        guard index >= 0 else { return Nori.shared.refresh() }
        Haptics.tap()
        landing = Landing(at: at, index: Int(index))
        Nori.shared.refresh()
    }

    /// The engine reports a seek after the new position reaches the output.
    private func checkLanding(_ now: Now) {
        guard let sent = landing, now.index == sent.index || picture.live else { return }
        let aim = sent.at * 2 - 0.5
        let delta = abs(picture.head(now, nil).at - aim)
        if delta * Double(aim < 0 ? picture.start * 2 : picture.length) < 1500 { landing = nil }
    }
}

/// The chart's own inks, the same on every page and client.
enum MixInk {
    static let outgoing = Color(argb: 0xFFFF_98AF), incoming = Color(argb: 0xFF79_D8EC)
    static let outgoingDeep = Color(argb: 0xFFC2_4764), incomingDeep = Color(argb: 0xFF24_8CAA)
    static let volume = Color(argb: 0xFFF2_F4FF), bass = Color(argb: 0xFFFF_CA59), filter = Color(argb: 0xFF85_E3B2)
    static let paper = Color(argb: 0xFF18_181B)
}

/// Where the head is: along the overlap (0..1, and half of it again either side for the songs alone), and the overlap's
/// own clock.
struct MixHead: Equatable {
    var at: Double, ms: Int
}

/// The core's `MixView`, its curves ready to draw.
final class MixPicture {
    static func load(_ plan: Now.Mix) async -> MixPicture? {
        await offMain {
            guard let d = takenValue(nori_ios_mix_screen()) as? [String: Any], let picture = MixPicture(d),
                  picture.fromSeq == plan.from, picture.toSeq == plan.to, picture.live == plan.live,
                  picture.fromIndex == plan.index, picture.start == plan.start, picture.length == plan.length else { return nil }
            return picture
        }
    }

    private var last = MixHead(at: -0.5, ms: 0)

    /// Once the song the picture leaves is over, the head stays until the next pair is here.
    func head(_ now: Now, _ inspect: Int?) -> MixHead {
        let span = Double(length)
        if let inspect { return MixHead(at: Double(inspect) / span, ms: inspect) }
        if live {
            var from: Int32 = 0, ms: Int64 = 0
            if nori_ios_mix_clock(&from, &ms) != 0, Int(from) == fromIndex {
                let at = min(length, max(0, Int(ms) - start))
                last = MixHead(at: Double(at) / span, ms: at)
            }
        } else if now.index == fromIndex {
            let over = now.position - start
            last = over < 0 ? MixHead(at: Double(over) / Double(max(1, start)) / 2, ms: 0) : MixHead(at: min(1, Double(over) / span), ms: min(length, over))
        }
        return last
    }

    struct Lane {
        let title: String, key: String, bpm: Int
        let readings: [(song: Int?, gain: Int?)]
        let solo: [UInt8], source: [UInt8], wave: [UInt8], upper: [UInt8], volume: [UInt8], bass: [UInt8], filter: [UInt8]

        init(_ d: [String: Any]) {
            let bytes = { (name: String) in (d[name] as? [NSNumber] ?? []).map(\.uint8Value) }
            title = Say.title((d["song"] as? [String: Any])?["title"] as? String ?? "")
            let facts = d["analysis"] as? [String: Any] ?? [:]
            let k = facts["shifted_key"] as? [String: Any] ?? facts["key"] as? [String: Any]
            key = k.map { "\($0["note"] as? String ?? "") · \($0["camelot"] as? String ?? "")\($0["tentative"] as? Bool == true ? "?" : "")" } ?? ""
            bpm = d["bpm"] as? Int ?? 0
            readings = (d["readings"] as? [[String: Any]] ?? []).map { ($0["song_ms"] as? Int, $0["gain_db"] as? Int) }
            (solo, source, wave, upper) = (bytes("solo"), bytes("source"), bytes("wave"), bytes("upper"))
            (volume, bass, filter) = (bytes("volume"), bytes("bass"), bytes("filter"))
        }
    }

    struct Cue {
        let letter: String, at: Int, end: Int, title: String, info: String, ink: Color

        init(_ d: [String: Any], _ place: Int) {
            let action = d["action"] as? String ?? "", words = Say.mixMove(action)
            letter = String(UnicodeScalar(UInt8(65 + place % 26)))
            at = d["at_ms"] as? Int ?? 0
            end = d["end_ms"] as? Int ?? at
            info = words.info
            let hz = (d["from_hz"] as? Int, d["to_hz"] as? Int)
            switch hz {
            case (let a?, let b?) where a != b: title = "\(words.title) · \(a) → \(b) Hz"
            case (let a?, _): title = "\(words.title) · \(a) Hz"
            default: title = words.title
            }
            ink = switch action {
            case "BassSwap", "Handoff": MixInk.bass
            case "Blend": MixInk.volume
            default: MixInk.filter
            }
        }
    }

    let live: Bool, fromIndex: Int, fromSeq: UInt64, toSeq: UInt64, start: Int, length: Int
    let outgoing: Lane, incoming: Lane, cues: [Cue], beats: [Int]
    /// A cue selection expires when this pair changes or starts mixing.
    let pair: String, id: String

    init?(_ screen: [String: Any]) {
        guard let d = screen["mix"] as? [String: Any], let out = d["outgoing"] as? [String: Any], let into = d["incoming"] as? [String: Any],
              let a = d["from_seq"] as? NSNumber, let b = d["to_seq"] as? NSNumber, let length = d["duration_ms"] as? Int, length > 0 else { return nil }
        live = screen["page"] as? String == "Live"
        (fromSeq, toSeq) = (a.uint64Value, b.uint64Value)
        (fromIndex, start, self.length) = (d["from_index"] as? Int ?? -1, d["start_ms"] as? Int ?? 0, length)
        (outgoing, incoming) = (Lane(out), Lane(into))
        cues = (d["cues"] as? [[String: Any]] ?? []).enumerated().map { Cue($1, $0) }
        beats = d["beats_ms"] as? [Int] ?? []
        pair = "\(a) \(b)"
        id = "\(pair) \(live)"
    }

    func activeCues(at ms: Int?) -> [Int] {
        guard let ms else { return [] }
        return cues.indices.filter { i in
            let cue = cues[i]
            let end = cue.end > cue.at ? cue.end : cues.first { $0.at > cue.at }?.at ?? Int.max
            return ms >= cue.at && ms < end
        }
    }

    static func time(_ ms: Int) -> String {
        let tenths = (ms + 50) / 100
        return String(format: "%d:%02d.%d", tenths / 600, tenths / 10 % 60, tenths % 10)
    }

    // MARK: curves

    struct Plot { let path: Path, ink: Color, filled: Bool }
    private var drawn: (size: CGSize, plots: [Plot])?

    /// The curves over an overlap `size` wide and tall, kept until that changes: a moving head makes none again.
    func plots(_ size: CGSize) -> [Plot] {
        if let drawn, drawn.size == size { return drawn.plots }
        var plots: [Plot] = []
        let (w, h) = (size.width, size.height)
        func lane(_ lane: Lane, _ mid: CGFloat, _ deep: Color, _ light: Color) {
            func add(_ data: [UInt8], _ ink: Color, _ tall: CGFloat, _ shift: CGFloat = 0, wave: Bool = false, gaps: Bool = false, from: CGFloat = 0, span: CGFloat = 1) {
                guard data.count > 1 else { return }
                let step = w * span / CGFloat(data.count - 1), axis = (mid + shift) * h
                let x = { (i: Int) in from * w + CGFloat(i) * step }, y = { (i: Int) in CGFloat(data[i]) * tall * h / 255 }
                let path = Path { p in
                    var open = false
                    for i in data.indices {
                        // Zero on a filter: it is off.
                        if gaps, data[i] == 0 { open = false; continue }
                        let point = CGPoint(x: x(i), y: axis - y(i))
                        if open { p.addLine(to: point) } else { p.move(to: point) }
                        open = true
                    }
                    guard wave else { return }
                    for i in data.indices.reversed() { p.addLine(to: CGPoint(x: x(i), y: axis + y(i))) }
                    p.closeSubpath()
                }
                plots.append(Plot(path: path, ink: ink, filled: wave))
            }
            add(lane.solo, light, 0.18, wave: true, from: mid < 0.5 ? -0.5 : 1, span: 0.5)
            add(lane.source, light.opacity(0.19), 0.195, wave: true)
            add(lane.wave, deep, 0.195, wave: true)
            add(lane.upper, light, 0.155, wave: true)
            add(lane.volume, MixInk.volume, 0.35, 0.155)
            add(lane.bass, MixInk.bass, 0.38, 0.19)
            add(lane.filter, MixInk.filter, 0.32, 0.14, gaps: true)
        }
        lane(outgoing, 0.24, MixInk.outgoingDeep, MixInk.outgoing)
        lane(incoming, 0.76, MixInk.incomingDeep, MixInk.incoming)
        drawn = (size, plots)
        return plots
    }
}

/// A song's line over or under its half of the chart: its name, key and tempo, its fader and its own clock.
private struct MixDeck: View {
    let lane: MixPicture.Lane, ink: Color, at: Int, length: Int

    var body: some View {
        let reading = lane.readings[safe: Int((Double(at) / Double(max(1, length)) * Double(lane.readings.count - 1)).rounded())]
        HStack(spacing: Space.tight) {
            Text(lane.title).type(14, .semibold, most: 17).foregroundStyle(ink).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
            if !lane.key.isEmpty {
                Text(lane.key).type(12, .medium, most: 14).foregroundStyle(ink).lineLimit(1).fixedSize().padding(.horizontal, 6).padding(.vertical, 2).background(ink.opacity(0.14), in: Capsule())
            }
            if lane.bpm > 0 { Text("\(lane.bpm) BPM").type(12, .medium, most: 14).foregroundStyle(MixInk.volume.opacity(0.75)).lineLimit(1).fixedSize() }
            Text(reading?.gain.map { "\($0) dB" } ?? "−∞ dB").type(12, .medium, .digits, most: 14).foregroundStyle(ink).lineLimit(1).fixedSize().frame(minWidth: 42, alignment: .trailing)
            Text(reading?.song.map(MixPicture.time) ?? "—").type(12, .medium, .digits, most: 14).foregroundStyle(MixInk.volume).lineLimit(1).fixedSize().frame(minWidth: 44, alignment: .trailing)
        }
        .padding(.horizontal, Space.groupInset).frame(height: 34)
        .accessibilityElement(children: .combine)
    }
}

/// Both songs on one clock. Seen whole, the overlap is the middle half and the songs alone are either side;
/// nearer, only the overlap, following the head.
private struct MixGraph: View, Animatable {
    let picture: MixPicture
    var zoom: CGFloat
    let head: MixHead
    let landing: Double?
    let chosen: Int?
    let seekable: Bool
    let seek: (Double) -> Void
    let look: (Int) -> Void

    /// Where a finger holds the head, 0..1 of the picture, and the picture's left edge while it does.
    @State private var held: Double?
    @State private var origin: CGFloat = 0

    private static let radius: CGFloat = 10

    var animatableData: CGFloat {
        get { zoom }
        set { zoom = newValue }
    }

    /// The left edge on screen, in screens from the overlap's start.
    private var left: CGFloat { zoom < 1 ? (zoom - 1) / 2 : min(zoom - 1, max(0, CGFloat(head.at) * zoom - 0.5)) }

    var body: some View {
        GeometryReader { g in
            let size = g.size, asked = held ?? landing
            let offset = (asked == nil ? left : origin) * size.width
            let x = CGFloat(asked.map { $0 * 2 - 0.5 } ?? head.at) * size.width * zoom - offset
            let marks = marks(size.width, offset)
            ZStack(alignment: .topLeading) {
                Score(picture: picture, zoom: zoom, offset: offset).equatable()
                Canvas { c, size in
                    guard (0...size.width).contains(x) else { return }
                    func line(_ w: CGFloat, _ ink: Color) { c.fill(Path(CGRect(x: x - w / 2, y: 0, width: w, height: size.height)), with: .color(ink)) }
                    c.fill(Path(CGRect(x: x, y: 0, width: size.width - x, height: size.height)), with: .color(.black.opacity(0.16)))
                    line(3, .black.opacity(0.55))
                    line(1.6, .white)
                    for y in [5, size.height - 5] { c.fill(Path(ellipseIn: CGRect(x: x - 4, y: y - 4, width: 8, height: 8)), with: .color(.white)) }
                }
                Canvas { c, size in
                    for m in marks {
                        let cue = picture.cues[m.cue]
                        c.fill(Path(CGRect(x: m.line - 0.5, y: 0, width: 1, height: size.height)), with: .color(cue.ink.opacity(0.65)))
                    }
                    for m in marks {
                        let cue = picture.cues[m.cue], r = Self.radius, center = CGPoint(x: m.label, y: size.height / 2)
                        let circle = { (r: CGFloat) in Path(ellipseIn: CGRect(x: center.x - r, y: center.y - r, width: 2 * r, height: 2 * r)) }
                        c.fill(circle(r + (cue.at == chosen ? 3 : 1.5)), with: .color(cue.at == chosen ? .white : MixInk.paper))
                        c.fill(circle(r), with: .color(cue.ink))
                        c.draw(Text(cue.letter).font(.system(size: 12, weight: .bold)).foregroundColor(.black), at: center)
                    }
                }
            }
            .contentShape(Rectangle())
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { v in
                        guard seekable, held != nil || abs(v.translation.width) > 6 else { return }
                        if held == nil { origin = left }
                        held = place(v.location.x, size.width)
                    }
                    .onEnded { v in
                        defer { held = nil }
                        if let held { return seek(held) }
                        guard abs(v.translation.width) < 10, abs(v.translation.height) < 10 else { return }
                        if let m = marks.min(by: { abs($0.label - v.location.x) < abs($1.label - v.location.x) }), abs(m.label - v.location.x) < 14, abs(v.location.y - size.height / 2) < 22 {
                            return look(picture.cues[m.cue].at)
                        }
                        guard seekable else { return }
                        origin = left
                        seek(place(v.location.x, size.width))
                    }
            )
        }
        .clipped()
        .accessibilityElement()
        .accessibilityLabel(L("Mix"))
        .accessibilityValue("\(MixPicture.time(head.ms)) / \(MixPicture.time(picture.length))")
        .accessibilityAdjustableAction { way in
            guard seekable else { return }
            origin = left
            seek(min(1, max(0, 0.25 + head.at / 2 + (way == .increment ? 0.05 : -0.05))))
        }
    }

    /// The place under `x`, 0..1 of the whole picture.
    private func place(_ x: CGFloat, _ width: CGFloat) -> Double { Double(min(1, max(0, 0.25 + (origin + x / width) / (2 * zoom)))) }

    /// The cues on screen: each line at its exact time, the letters spread so that each stays legible.
    private func marks(_ width: CGFloat, _ offset: CGFloat) -> [(cue: Int, line: CGFloat, label: CGFloat)] {
        let gap = 2.25 * Self.radius, inset = Self.radius + 2
        var out: [(cue: Int, line: CGFloat, label: CGFloat)] = [], last = -gap
        for (i, cue) in picture.cues.enumerated() {
            let x = CGFloat(cue.at) / CGFloat(picture.length) * width * zoom - offset
            guard (0...width).contains(x) else { continue }
            last = max(last + gap, x, inset)
            out.append((i, x, last))
        }
        var limit = width - inset
        for i in out.indices.reversed() {
            out[i].label = min(out[i].label, limit)
            limit = out[i].label - gap
        }
        return out
    }

    /// The sound and the faders, drawn again only as they scroll or grow.
    private struct Score: View, Equatable {
        let picture: MixPicture, zoom: CGFloat, offset: CGFloat

        static func == (a: Score, b: Score) -> Bool { a.picture === b.picture && a.zoom == b.zoom && a.offset == b.offset }

        var body: some View {
            Canvas { c, size in
                let w = size.width * zoom, h = size.height
                c.translateBy(x: -offset, y: 0)
                func line(_ x: CGFloat, _ height: CGFloat, _ share: Double) { c.fill(Path(CGRect(x: x, y: 0, width: 0.5, height: height)), with: .color(.white.opacity(share))) }
                for x in [0, w] { line(x, h, 0.4) }
                for beat in picture.beats {
                    let x = CGFloat(beat) / CGFloat(picture.length) * w
                    line(x, h, 0.1)
                    line(x, 4, 0.38)
                }
                for plot in picture.plots(CGSize(width: w, height: h)) {
                    if plot.filled { c.fill(plot.path, with: .color(plot.ink)) } else {
                        c.stroke(plot.path, with: .color(.black.opacity(0.52)), lineWidth: 3)
                        c.stroke(plot.path, with: .color(plot.ink), lineWidth: 1.6)
                    }
                }
            }
        }
    }
}

/// Between the seek bar's times: a transition is planned out of this song, or heard. Opens the mix in the cover's
/// place and closes it again.
struct MixButton: View {
    let live: Bool, open: Bool
    let action: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        Button(action: action) {
            HStack(spacing: 5) {
                Glyph(Iconoir.sineWave, 14)
                Text(live ? Say.mixing : L("Mix")).font(Font(Fonts.digits(11, .semibold))).lineLimit(1)
            }
            .foregroundStyle(live ? look.lit : open ? look.text : look.soft)
            .padding(.horizontal, 16)
            .frame(height: 16)
            .padding(.top, 8).padding(.bottom, 20)
            .contentShape(Rectangle())
        }
        .buttonStyle(Pressed())
        .accessibilityAddTraits(open ? .isSelected : [])
        .accessibilityHint(open ? Say.close : L("See mix"))
    }
}

extension Say {
    /// What a mix does at a cue, and what is heard of it, by the core's `MixMove`.
    static func mixMove(_ move: String) -> (title: String, info: String) {
        switch move {
        case "Blend": return (L("Blend in"), L("The next song fades in."))
        case "Roll": return (L("Roll"), L("The beat repeats in shorter slices."))
        case "Filter": return (L("Filter"), L("The filter changes the tone."))
        case "RollFilter": return (L("Roll & filter"), L("The beat repeats as the filter sweeps."))
        case "BassSwap": return (L("Bass swap"), L("The bass moves to the next song."))
        case "Handoff": return (L("Handoff"), L("The next song takes over."))
        case "Echo": return (L("Echo"), L("The outgoing song echoes away."))
        case "Reverb": return (L("Reverb"), L("The sound trails off into reverb."))
        case "Brake": return (L("Brake"), L("The outgoing song slows to a stop."))
        default: return (L("Loop"), L("A section repeats to keep the beat."))
        }
    }
}
