import ActivityKit
import AppIntents
import SwiftUI
import WidgetKit

@main struct NoriWidgets: WidgetBundle {
    var body: some Widget {
        NowWidget()
        CoverWidget()
        LyricsWidget()
        MixesWidget()
        AlbumsWidget()
        NextWidget()
        NowLive()
    }
}

struct Entry: TimelineEntry {
    let date: Date
    let state: GlanceState
}

struct Provider: TimelineProvider {
    let kind: String
    static let sample = GlanceState(title: "Seven Goblins", artist: "Masayoshi Takanaka", album: "The Rainbow Goblins", playing: false, seconds: 191,
                                    next: [.init(title: "The Sunset Valley", artist: "Masayoshi Takanaka"), .init(title: "Soon", artist: "Masayoshi Takanaka"), .init(title: "Thunderstorm", artist: "Masayoshi Takanaka")])
    func placeholder(in _: Context) -> Entry { Entry(date: .now, state: Provider.sample) }
    func getSnapshot(in context: Context, completion: @escaping (Entry) -> Void) {
        let s = GlanceStore.read()
        if !context.isPreview { GlanceStore.shown.insert(kind) }
        completion(Entry(date: .now, state: context.isPreview && s.empty ? Provider.sample : s))
    }
    /// One entry: the app has the widgets drawn again as what they show changes.
    func getTimeline(in _: Context, completion: @escaping (Timeline<Entry>) -> Void) {
        GlanceStore.shown.insert(kind)
        completion(Timeline(entries: [Entry(date: .now, state: GlanceStore.read())], policy: .never))
    }
}

private extension GlanceState {
    var paper: Color { Color(glance: colors.page) }
    var text: Color { Color(glance: colors.ink) }
    var soft: Color { Color(glance: colors.quiet) }
    var lit: Color { Color(glance: colors.accent) }
    var idleWords: String { words["idle"] ?? "nori" }
}

/// One of nori's icons in the foreground color.
struct Mark: View {
    let parts: [GlyphPart]
    let side: CGFloat
    var body: some View {
        Canvas { ctx, size in
            let k = size.width / 24
            for p in parts {
                let path = Path(GlyphPath.parse(p.d).cgPath).applying(CGAffineTransform(scaleX: k, y: k))
                if p.fill { ctx.fill(path, with: .foreground, style: FillStyle(eoFill: p.evenOdd)) }
                if p.stroke { ctx.stroke(path, with: .foreground, style: StrokeStyle(lineWidth: p.width * k, lineCap: p.round ? .round : .butt, lineJoin: p.round ? .round : .miter)) }
            }
        }
        .frame(width: side, height: side)
        .accessibilityHidden(true)
    }
}

private struct Art: View {
    let state: GlanceState
    var name: String?
    let side: CGFloat
    var radius: CGFloat = 8
    var body: some View {
        ZStack {
            state.text.opacity(0.1)
            if let image = GlanceStore.cover(name ?? (side <= 24 ? state.thumb : state.cover)) { Image(uiImage: image).resizable().scaledToFill() } else { Mark(parts: Iconoir.musicNote, side: side * 0.36).foregroundStyle(state.text.opacity(0.4)) }
        }
        .frame(width: side, height: side)
        .clipShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
        .accessibilityHidden(true)
    }
}

private struct Progress: View {
    let state: GlanceState
    var body: some View {
        SwiftUI.Group {
            if let span = state.span { ProgressView(timerInterval: span, countsDown: false) { EmptyView() } currentValueLabel: { EmptyView() } } else {
                ProgressView(value: min(1, state.elapsed / Double(max(1, state.seconds))))
            }
        }
        .progressViewStyle(.linear).tint(state.text).opacity(state.live || state.seconds == 0 ? 0 : 1)
        .accessibilityHidden(true)
    }
}

private struct Controls: View {
    let state: GlanceState
    var size: CGFloat = 26
    var spread = false
    var body: some View {
        HStack(spacing: spread ? 0 : size * 0.7) {
            Button(intent: PreviousIntent()) { Mark(parts: Iconoir.rewindSolid, side: size * 0.84) }.accessibilityLabel("Previous")
            if spread { Spacer() }
            Button(intent: ToggleIntent()) { Mark(parts: state.playing ? Iconoir.pauseSolid : Iconoir.playSolid, side: size * 1.2) }.accessibilityLabel(state.words[state.playing ? "pause" : "play"] ?? "Play or pause")
            if spread { Spacer() }
            Button(intent: NextIntent()) { Mark(parts: Iconoir.forwardSolid, side: size * 0.84) }.accessibilityLabel("Next")
        }
        .buttonStyle(.plain).foregroundStyle(state.text)
    }
}

private struct Words: View {
    let state: GlanceState
    var size: CGFloat = 16
    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(state.empty ? state.idleWords : state.title).font(.custom("Literata-Regular", size: size).weight(.semibold)).foregroundStyle(state.text).lineLimit(state.empty ? 2 : 1).minimumScaleFactor(0.8)
            if !state.artist.isEmpty { Text(state.artist).font(.custom("InterVariable", size: size * 0.8)).foregroundStyle(state.soft).lineLimit(1) }
        }
    }
}

struct NowWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "now", provider: Provider(kind: "now")) { NowView(state: $0.state) }
            .configurationDisplayName("Player").description("What’s playing, with its controls. Resize it for a bigger cover.")
            .supportedFamilies([.systemSmall, .systemMedium, .systemLarge, .accessoryRectangular, .accessoryInline])
    }
}

private struct NowView: View {
    let state: GlanceState
    @Environment(\.widgetFamily) private var family

    var body: some View {
        SwiftUI.Group {
            switch family {
            case .accessoryInline: Text(state.empty ? "nori" : "\(state.title) · \(state.artist)")
            case .accessoryRectangular:
                VStack(alignment: .leading, spacing: 1) { Text(state.empty ? state.idleWords : state.title).font(.headline).lineLimit(1); Text(state.artist).font(.subheadline).lineLimit(1); if !state.empty { Progress(state: state) } }.frame(maxWidth: .infinity, alignment: .leading)
            case .systemMedium:
                // The cover at the start, melting into the page, and the song past it.
                GeometryReader { g in
                    VStack(alignment: .leading, spacing: 8) { Spacer(minLength: 0); Words(state: state, size: 18); Progress(state: state); Controls(state: state, size: 25, spread: true); Spacer(minLength: 0) }
                        .padding(.leading, Melt.band(g.size) * 0.88 - 16).frame(maxWidth: .infinity, alignment: .leading)
                }
            case .systemLarge:
                VStack(alignment: .leading, spacing: 10) { Spacer(minLength: 0); Words(state: state, size: 22); Progress(state: state); Controls(state: state, size: 28, spread: true).padding(.horizontal, 24) }
            default: Tile(state: state)
            }
        }
        // A bar that ran by itself did not turn into a still one in place: the paused widget kept showing play.
        .id(state.playing)
        .transaction { $0.animation = nil }
        .containerBackground(for: .widget) { if family == .systemMedium || family == .systemLarge || family == .systemSmall { Melt(state: state, across: family == .systemMedium, foot: family == .systemLarge ? 140 : Tile.foot) } }
        .widgetURL(URL(string: "nori://player"))
    }
}

/// The page with the cover over it, dissolving across towards the end or down into it, as an album's page opens.
private struct Melt: View {
    let state: GlanceState
    var across = false
    /// The room under the picture that is the page's alone.
    var foot: CGFloat = 0

    /// How far a band's cover reaches.
    static func band(_ size: CGSize) -> CGFloat { min((size.height + 32) * 1.12, (size.width + 32) * 0.55) }

    var body: some View {
        GeometryReader { g in
            let size = across ? CGSize(width: min(g.size.height * 1.12, g.size.width * 0.55), height: g.size.height) : CGSize(width: g.size.width, height: foot > 0 ? min(g.size.width, (g.size.height - foot) / 0.8) : g.size.height)
            let c = state.colors, stops = [Gradient.Stop(color: Color(glance: c.edge).opacity(0), location: 0.6), .init(color: Color(glance: c.edge), location: 0.76), .init(color: Color(glance: c.mid), location: 0.88), .init(color: state.paper, location: 1)]
            ZStack(alignment: .topLeading) {
                state.paper
                Picture(name: state.cover, colors: c).frame(width: size.width, height: size.height).clipped()
                    .overlay { LinearGradient(stops: stops, startPoint: across ? .leading : .top, endPoint: across ? .trailing : .bottom) }
            }
        }
    }
}

/// A cover filling its place, or its plate when there is no picture.
private struct Picture: View {
    let name: String
    let colors: GlanceState.Colors

    var body: some View {
        if let image = GlanceStore.cover(name) { Color.clear.overlay { Image(uiImage: image).resizable().scaledToFill() }.clipped() } else {
            GeometryReader { g in
                let side = min(g.size.width, g.size.height) * 0.34
                ZStack {
                    LinearGradient(colors: [Color(glance: colors.plate), Color(glance: colors.plateEnd)], startPoint: .topLeading, endPoint: .bottomTrailing)
                    Mark(parts: Iconoir.musicNote, side: side).foregroundStyle(Color(glance: colors.note))
                }
            }
        }
    }
}

/// The song's name at the foot of its dissolving cover, with its Play.
private struct Tile: View {
    /// From the widget's foot to over the words, where the cover has dissolved enough to read them.
    static let foot: CGFloat = 58
    let state: GlanceState
    var body: some View {
        VStack {
            Spacer(minLength: 0)
            HStack(alignment: .bottom, spacing: 8) {
                Words(state: state)
                Spacer(minLength: 0)
                if !state.empty {
                    Button(intent: ToggleIntent()) { Mark(parts: state.playing ? Iconoir.pauseSolid : Iconoir.playSolid, side: 20).foregroundStyle(Color(glance: state.colors.pillInk)).frame(width: 40, height: 40).background(Color(glance: state.colors.pill), in: Circle()) }
                        .buttonStyle(.plain).accessibilityLabel(state.words[state.playing ? "pause" : "play"] ?? "Play or pause")
                }
            }
        }
    }
}

struct CoverWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "cover", provider: Provider(kind: "cover")) { entry in
            Tile(state: entry.state).id(entry.state.playing).transaction { $0.animation = nil }
                .containerBackground(for: .widget) { Melt(state: entry.state, foot: Tile.foot) }.widgetURL(URL(string: "nori://player"))
        }
        .configurationDisplayName("Cover").description("The cover of what’s playing, with play and pause.")
        .supportedFamilies([.systemSmall, .systemLarge])
    }
}

/// The line being sung, and the next one: an entry for each, so the system turns them over and the app sleeps.
struct LyricsProvider: TimelineProvider {
    struct Line: TimelineEntry {
        let date: Date
        let state: GlanceState
        var now = "", next = "", note = false
    }

    func placeholder(in _: Context) -> Line { Line(date: .now, state: Provider.sample, now: "♪") }
    func getSnapshot(in context: Context, completion: @escaping (Line) -> Void) {
        let s = GlanceStore.read()
        if !context.isPreview { GlanceStore.shown.insert("lyrics") }
        completion(LyricsProvider.lines(context.isPreview && s.empty ? Provider.sample : s)[0])
    }
    func getTimeline(in _: Context, completion: @escaping (Timeline<Line>) -> Void) {
        GlanceStore.shown.insert("lyrics")
        completion(Timeline(entries: LyricsProvider.lines(GlanceStore.read()), policy: .never))
    }

    static func lines(_ s: GlanceState) -> [Line] {
        guard !s.empty else { return [Line(date: .now, state: s, now: s.idleWords, note: true)] }
        guard let first = s.lines.first else { return [Line(date: .now, state: s, now: s.sung.isEmpty ? "♪" : s.sung, note: s.sung != "♪")] }
        guard first.at >= 0 else { return [Line(date: .now, state: s, now: first.text, next: s.lines.dropFirst().first?.text ?? "")] }
        let place = s.playing ? Date.now.timeIntervalSince(s.started) : s.elapsed
        let entry = { (i: Int, date: Date) in
            Line(date: date, state: s, now: i >= 0 && !s.lines[i].text.isEmpty ? s.lines[i].text : "♪", next: s.lines[(i + 1)...].first { !$0.text.isEmpty }?.text ?? "")
        }
        let at = (s.lines.firstIndex { $0.at > place } ?? s.lines.count) - 1
        guard s.playing else { return [entry(at, .now)] }
        return [entry(at, .now)] + s.lines.indices.dropFirst(at + 1).map { entry($0, s.started.addingTimeInterval(s.lines[$0].at)) }
    }
}

struct LyricsWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "lyrics", provider: LyricsProvider()) { LyricsView(entry: $0) }
            .configurationDisplayName("Lyrics").description("The line being sung, as it’s sung.")
            .supportedFamilies([.systemMedium, .systemSmall])
    }
}

private struct LyricsView: View {
    let entry: LyricsProvider.Line

    var body: some View {
        let s = entry.state
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Art(state: s, name: s.thumb, side: 26, radius: 6)
                Text(s.empty ? s.words["lyrics"] ?? "nori" : [s.title, s.artist].filter { !$0.isEmpty }.joined(separator: " · ")).font(.custom("InterVariable", size: 12)).foregroundStyle(s.soft).lineLimit(1)
            }
            Spacer(minLength: 0)
            Text(entry.now).font(.custom("Literata-Regular", size: 20).weight(.semibold)).foregroundStyle(entry.note ? s.soft : s.text).lineLimit(3).minimumScaleFactor(0.8)
            if !entry.next.isEmpty { Text(entry.next).font(.custom("InterVariable", size: 14)).foregroundStyle(Color(glance: s.colors.next)).lineLimit(1) }
            Spacer(minLength: 0)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .containerBackground(for: .widget) {
            ZStack { s.paper; if let wash = GlanceStore.cover(s.wash) { Color.clear.overlay { Image(uiImage: wash).resizable().scaledToFill() }.clipped() } }
        }
        .widgetURL(URL(string: s.empty ? "nori://player" : "nori://player/lyrics"))
    }
}

struct ShelfProvider: TimelineProvider {
    struct Shelf: TimelineEntry { let date: Date; let shelves: GlanceShelves }
    let kind: String
    static let sample = GlanceShelves(mixes: ["Favorites", "Quick picks", "Discover"].map { .init(name: $0, colors: [0xFF3B3A5A, 0xFF1E1D33, 0x001E1D33, 0x991E1D33, 0xFF1E1D33]) }, albums: Array(repeating: .init(), count: 9), words: ["mixes": "For you", "albums": "Random albums"])
    func placeholder(in _: Context) -> Shelf { Shelf(date: .now, shelves: Self.sample) }
    func getSnapshot(in context: Context, completion: @escaping (Shelf) -> Void) {
        let s = GlanceStore.shelves()
        if !context.isPreview { GlanceStore.shown.insert(kind) }
        completion(Shelf(date: .now, shelves: context.isPreview && (kind == "mixes" ? s.mixes : s.albums).isEmpty ? Self.sample : s))
    }
    func getTimeline(in _: Context, completion: @escaping (Timeline<Shelf>) -> Void) {
        GlanceStore.shown.insert(kind)
        completion(Timeline(entries: [Shelf(date: .now, shelves: GlanceStore.shelves())], policy: .never))
    }
}

/// A shelf's name over its tiles.
private struct ShelfHead<End: View>: View {
    let title: String
    let colors: GlanceState.Colors
    @ViewBuilder var end: End
    var body: some View {
        HStack { Text(title).font(.custom("InterVariable", size: 16).weight(.semibold)).foregroundStyle(Color(glance: colors.ink)).lineLimit(1); Spacer(minLength: 0); end }.frame(height: 26)
    }
}

struct MixesWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "mixes", provider: ShelfProvider(kind: "mixes")) { MixesView(shelves: $0.shelves) }
            .configurationDisplayName("For you").description("Your favorites and today’s mixes.")
            .supportedFamilies([.systemSmall, .systemMedium])
    }
}

private struct MixesView: View {
    let shelves: GlanceShelves
    @Environment(\.widgetFamily) private var family

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ShelfHead(title: shelves.words["mixes"] ?? "For you", colors: shelves.colors) {}
            HStack(spacing: 10) {
                ForEach(shelves.mixes.prefix(family == .systemSmall ? 1 : 3), id: \.self) { t in Button(intent: PlayTileIntent(kind: Int(t.kind), id: t.id)) { MixFace(tile: t, colors: shelves.colors) }.buttonStyle(.plain).accessibilityLabel(t.name) }
            }
            .frame(maxHeight: .infinity)
        }
        .containerBackground(Color(glance: shelves.colors.page), for: .widget)
    }
}

/// A "For you" tile as Home draws it: the mix's color running to its deeper one, its covers, four as a square of four,
/// and the band rising under its name.
private struct MixFace: View {
    let tile: GlanceShelves.Tile
    let colors: GlanceState.Colors

    var body: some View {
        let c = (tile.colors.count == 5 ? tile.colors : [0xFF3B3A5A, 0xFF1E1D33, 0x001E1D33, 0x991E1D33, 0xFF1E1D33]).map { Color(glance: $0) }
        ZStack(alignment: .bottomLeading) {
            LinearGradient(colors: [c[0], c[1]], startPoint: .topLeading, endPoint: .bottomTrailing)
            if tile.covers.count >= 4 { VStack(spacing: 0) { ForEach(0..<2, id: \.self) { row in HStack(spacing: 0) { ForEach(0..<2, id: \.self) { Self.part(tile.covers[row * 2 + $0]) } } } } } else if let one = tile.covers.first { Self.part(one) }
            LinearGradient(stops: [.init(color: c[2], location: 0), .init(color: c[2], location: 0.38), .init(color: c[3], location: 0.72), .init(color: c[4], location: 1)], startPoint: .top, endPoint: .bottom)
            HStack(spacing: 5) {
                Mark(parts: tile.favorites ? Iconoir.seal : Iconoir.sparks, side: 14)
                Text(tile.name).font(.custom("Literata-Regular", size: 14).weight(.semibold)).lineLimit(1).minimumScaleFactor(0.8)
            }
            .foregroundStyle(.white).padding(8)
        }
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    @ViewBuilder private static func part(_ name: String) -> some View {
        Color.clear.overlay { if let image = GlanceStore.cover(name) { Image(uiImage: image).resizable().scaledToFill() } }.clipped()
    }
}

struct AlbumsWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "albums", provider: ShelfProvider(kind: "albums")) { AlbumsView(shelves: $0.shelves) }
            .configurationDisplayName("Random albums").description("A few albums from your library, shuffled when you want.")
            .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
    }
}

private struct AlbumsView: View {
    let shelves: GlanceShelves
    @Environment(\.widgetFamily) private var family

    var body: some View {
        let cols = family == .systemSmall ? 1 : 3, rows = family == .systemLarge ? 3 : 1
        VStack(alignment: .leading, spacing: 6) {
            ShelfHead(title: shelves.words["albums"] ?? "Random albums", colors: shelves.colors) {
                Button(intent: OtherAlbumsIntent()) { Mark(parts: Iconoir.refresh, side: 18).foregroundStyle(Color(glance: shelves.colors.quiet)).frame(width: 34, height: 26, alignment: .trailing) }
                    .buttonStyle(.plain).accessibilityLabel(shelves.words["others"] ?? "Other albums")
            }
            VStack(spacing: 10) {
                ForEach(0..<rows, id: \.self) { row in
                    HStack(spacing: 10) {
                        ForEach(0..<cols, id: \.self) { col in
                            if shelves.albums.indices.contains(row * cols + col) {
                                let t = shelves.albums[row * cols + col]
                                Button(intent: PlayTileIntent(kind: Int(t.kind), id: t.id)) { Picture(name: t.covers.first ?? "", colors: shelves.colors).aspectRatio(1, contentMode: .fit).clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous)) }
                                    .buttonStyle(.plain).accessibilityLabel(t.name)
                            } else { Color.clear.aspectRatio(1, contentMode: .fit) }
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .containerBackground(Color(glance: shelves.colors.page), for: .widget)
    }
}

struct NextWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "next", provider: Provider(kind: "next")) { entry in
            let s = entry.state
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 12) { Art(state: s, side: 52); Words(state: s, size: 17); Spacer(minLength: 0); Controls(state: s, size: 22).fixedSize() }
                if !s.next.isEmpty { Text((s.words["next"] ?? "Playing next").uppercased()).font(.custom("InterVariable", size: 11).weight(.semibold)).kerning(0.6).foregroundStyle(s.soft).padding(.top, 4) }
                ForEach(s.next.prefix(4).indices, id: \.self) { i in
                    HStack(spacing: 10) {
                        Art(state: s, name: s.next[i].cover, side: 40, radius: 6)
                        VStack(alignment: .leading, spacing: 1) { Text(s.next[i].title).font(.custom("InterVariable", size: 14)).foregroundStyle(s.text); Text(s.next[i].artist).font(.custom("InterVariable", size: 12)).foregroundStyle(s.soft) }.lineLimit(1)
                    }
                }
                Spacer(minLength: 0)
            }
            .id(s.playing)
            .transaction { $0.animation = nil }
            .containerBackground(s.paper, for: .widget)
            .widgetURL(URL(string: "nori://player"))
        }
        .configurationDisplayName("Playing next").description("The song playing and those after it.")
        .supportedFamilies([.systemLarge])
    }
}

struct NowLive: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: NowActivity.self) { ctx in
            let s = ctx.state
            HStack(spacing: 14) { Art(state: s, side: 58, radius: 10); VStack(alignment: .leading, spacing: 6) { Words(state: s, size: 17); Progress(state: s) }; Controls(state: s, size: 22).fixedSize() }
                .id(s.playing).padding(16).activityBackgroundTint(s.paper).activitySystemActionForegroundColor(s.text).widgetURL(URL(string: "nori://player"))
        } dynamicIsland: { ctx in
            // The island is black whatever the season: its words are the system's white.
            var s = ctx.state
            let _ = { s.colors.ink = 0xFFFFFFFF; s.colors.quiet = 0xFFB5B2BA }()
            return DynamicIsland {
                DynamicIslandExpandedRegion(.leading) { Art(state: s, side: 52, radius: 10) }
                DynamicIslandExpandedRegion(.center) { Words(state: s, size: 16).frame(maxWidth: .infinity, alignment: .leading) }
                DynamicIslandExpandedRegion(.bottom) { VStack(spacing: 10) { Progress(state: s); Controls(state: s, size: 24) }.id(s.playing) }
            } compactLeading: { Art(state: s, side: 24, radius: 5) } compactTrailing: { Mark(parts: s.playing ? Iconoir.pauseSolid : Iconoir.playSolid, side: 16).foregroundStyle(s.lit) } minimal: { Art(state: s, side: 22, radius: 5) }
                .widgetURL(URL(string: "nori://player")).keylineTint(s.lit)
        }
    }
}
