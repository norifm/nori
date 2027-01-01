import SwiftUI

/// The song's lyrics in the cover's place, under its small cover and name.
struct LyricsPanel: View {
    let song: Item
    let back: () -> Void
    let more: () -> Void
    /// Sideways the title and its buttons stand with the controls.
    var headed = true
    @Environment(\.look) private var look
    @State private var found: LyricWords?
    @State private var browsing: String?
    @State private var waits = true
    @State private var tall: CGFloat = 0

    static let cover: CGFloat = 64, corner: CGFloat = 9

    var body: some View {
        VStack(spacing: 0) {
            if headed { header }
            // Loading, the words or that there are none, each fading into the next: a new song's words rise in, and
            // finer ones for the same song take the place of the ones shown.
            ZStack {
                let words = found?.song == song.key ? found : nil
                if let words, !words.lines.isEmpty {
                    LyricsList(words: words, look: look, now: Nori.shared.now.stamp, shown: PlayerSheet.shared.shown, browsing: $browsing)
                        .mask(LinearGradient(stops: Stage.shared.lyricsMask, startPoint: .top, endPoint: .bottom))
                        .overlay(alignment: .bottom) {
                            if words.synced, browsing == words.song {
                                Pill(title: L("Follow lyrics")) { browsing = nil }.padding(.bottom, 8)
                            }
                        }
                        .id("\(words.id) \(LyricsController.settings)")
                        .transition(words.finer ? .opacity.animation(.linear(duration: 0.32)) : rising)
                } else if words == nil, waits {
                    LoadingDots(dot: 9, after: 0.35).transition(.opacity.animation(.easeOut(duration: 0.2)))
                } else {
                    Text(words?.failed == true ? Say.lyricsFailed : L("No lyrics")).type(16).foregroundStyle(look.soft)
                        .multilineTextAlignment(.center).padding(.horizontal, Space.gutter).transition(rising)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { tall = $0 }
            .animation(.linear(duration: 0.4), value: "\(song.key) \(found?.id ?? "") \(waits)")
        }
        .onAppear { look(up: song.key) }
        // Looked up while the player shows them: put away, it stays on this panel.
        .onChange(of: song.key) { _, key in
            browsing = nil
            if PlayerSheet.shared.shown { look(up: key) }
        }
        .onChange(of: PlayerSheet.shared.shown) { _, shown in
            if shown { look(up: song.key) } else { nori_ios_lyrics_closed() }
        }
        .onChange(of: Nori.shared.lyrics.count) { read() }
        .onDisappear { nori_ios_lyrics_closed() }
    }

    /// The words leaving fade where they stand, and the new ones rise in.
    private var rising: AnyTransition {
        let rise = Theme.shared.moves ? tall / 40 : 0
        return .asymmetric(
            insertion: .opacity.animation(.timingCurve(0.33, 0, 0.67, 1, duration: 0.38).delay(0.08))
                .combined(with: .offset(y: rise).animation(.timingCurve(0.33, 0, 0.67, 1, duration: 0.42).delay(0.08))),
            removal: .opacity.animation(.timingCurve(0.33, 0, 0.67, 1, duration: 0.2)))
    }

    private func look(up key: String) {
        waits = true
        nori_ios_lyrics(key)
        read()
    }

    private func read() {
        guard let words = LyricWords.shown(song.key) else { return }
        if words != found { found = words.after(found) }
        waits = false
    }

    private var header: some View {
        HStack(spacing: 12) {
            // The cover and the title go back to the artwork, as the song playing does in the queue.
            HStack(spacing: 12) {
                Cover(id: song.cover, side: Self.cover, radius: Self.corner)
                    .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { r in if PlayerSheet.shared.stands { PlayerSheet.shared.panelCover = r } }
                    .modifier(Waits())
                VStack(alignment: .leading, spacing: 2) {
                    ReadOut(text: song.title, times: 2) { $0.type(16, .semibold, most: 24).tracking(-0.2) }
                    Text(song.subtitle).type(13, most: 19).foregroundStyle(look[.on60]).lineLimit(1)
                }
                .id(song.key)
                .transition(.opacity)
            }
            .animation(Theme.shared.fade, value: song.key)
            .frame(maxWidth: .infinity, alignment: .leading)
            .held(tap: back)
            HStack(spacing: 0) {
                if Nori.shared.rules.stars, !song.unsealed, !Nori.shared.now.jam { Seal(item: song, size: 28) }
                GlyphButton(glyph: Iconoir.moreHoriz, label: Say.more, size: 28, action: more)
            }
        }
        .padding(.leading, Space.gutter)
        .padding(.trailing, 12)
        .padding(.top, 4)
        .padding(.bottom, 8)
        .dragsSheet()
    }

    /// Gone while the cover on its way here, or from here, is the one drawn.
    private struct Waits: ViewModifier {
        @Environment(\.coverFlies) private var flies
        func body(content: Content) -> some View { content.opacity(flies || PlayerSheet.shared.coverInFlight ? 0 : 1) }
    }
}

private struct CoverFliesKey: EnvironmentKey { static var defaultValue: Bool { false } }

extension EnvironmentValues {
    /// The cover is on its way between the sleeve and the lyrics' small one.
    var coverFlies: Bool { get { self[CoverFliesKey.self] } set { self[CoverFliesKey.self] = newValue } }
}

/// The lyrics found for a song, as the library gives them.
struct LyricWords: Equatable {
    struct Word: Equatable { let start, end: Int, from, to: Double }
    struct Line: Equatable {
        let text, backing, translation: String
        let words, backingWords: [Word]
        /// The duet's second voice, on the right.
        let right: Bool
        /// Sung behind the lead: drawn lighter.
        let quiet: Bool
        let start: Int64
    }

    let song: String
    var lines: [Line] = []
    var synced = false, byWord = false, failed = false
    /// Where they came from, a plugin's by its id; who timed them, and by how much they are moved.
    var origin = "", plugin: String?, timing = ""
    var offset = 0
    /// In the place of the same song's coarser words.
    private(set) var finer = false

    /// The same words moved in time are the same page.
    var id: String { "\(song) \(origin) \(plugin ?? "") \(byWord) \(lines.count) \(lines.first?.start ?? 0) \(failed)" }

    static func == (a: Self, b: Self) -> Bool { a.id == b.id && a.offset == b.offset && a.timing == b.timing && a.lines == b.lines }

    /// What is shown for `song`; nil while it is looked for.
    static func shown(_ song: String) -> LyricWords? {
        guard let d = takenValue(nori_ios_lyrics_page(song)) as? [String: Any] else { return nil }
        func words(_ v: Any?) -> [Word] {
            (v as? [[NSNumber]] ?? []).filter { $0.count == 4 }.map { Word(start: $0[0].intValue, end: $0[1].intValue, from: $0[2].doubleValue, to: $0[3].doubleValue) }
        }
        var w = LyricWords(song: song)
        w.lines = (d["lines"] as? [[String: Any]] ?? []).map { l in
            Line(text: l["t"] as? String ?? "", backing: l["b"] as? String ?? "", translation: l["tr"] as? String ?? "", words: words(l["w"]), backingWords: words(l["bw"]),
                 right: l["voice"] as? Int == 1, quiet: l["quiet"] as? Bool ?? false, start: (l["s"] as? NSNumber)?.int64Value ?? 0)
        }
        (w.synced, w.byWord, w.failed) = (d["synced"] as? Bool ?? false, d["words"] as? Bool ?? false, d["failed"] as? Bool ?? false)
        (w.plugin, w.timing, w.offset) = ((d["origin"] as? [String: Any])?["plugin"] as? String, d["timing"] as? String ?? "", d["offset"] as? Int ?? 0)
        w.origin = d["origin"] as? String ?? ""
        return w
    }

    func after(_ old: LyricWords?) -> LyricWords {
        var w = self
        w.finer = old?.song == song && old?.lines.isEmpty == false
        return w
    }
}

/// Three dots that swell in turn while something is on its way, once it has taken a while.
struct LoadingDots: View {
    var dot: CGFloat = 7
    /// How long what is waited for may take before the dots show, in seconds.
    var after = 0.25
    @Environment(\.look) private var look
    @State private var seen = false

    var body: some View {
        let still = !Theme.shared.moves
        TimelineView(.animation(minimumInterval: 1.0 / 30, paused: !seen || still)) { time in
            HStack(spacing: dot * 0.7) {
                ForEach(0..<3, id: \.self) { i in
                    let t = still ? 0.5 : (time.date.timeIntervalSinceReferenceDate / 1.3 - Double(i) / 3).truncatingRemainder(dividingBy: 1), pulse = 0.5 - 0.5 * cos(t * 2 * .pi)
                    Circle().fill(look.text).opacity(0.22 + 0.5 * pulse).scaleEffect(0.78 + 0.22 * pulse).frame(width: dot, height: dot)
                }
            }
        }
        .opacity(seen ? 1 : 0)
        .accessibilityElement()
        .accessibilityLabel(L("Loading"))
        .task {
            try? await Task.sleep(for: .seconds(after))
            withAnimation(.easeInOut(duration: 0.3)) { seen = true }
        }
    }
}

/// The lines, drawn with Core Text: a word fills, rises and glows as it is sung, paced by the core's clock, and
/// nothing runs between lines, while paused, waiting for bytes or out of sight. UIKit's, as a line is drawn many
/// times a second.
private struct LyricsList: UIViewControllerRepresentable {
    let words: LyricWords
    let look: Look
    /// Moves with each word on where the song is.
    let now: Date
    /// The player is up: put away, the words stand still.
    let shown: Bool

    @Binding var browsing: String?

    func makeUIViewController(context: Context) -> LyricsController { LyricsController(words, look, $browsing) }

    func updateUIViewController(_ c: LyricsController, context: Context) {
        if c.look != look { c.look = look }
        if c.words != words { c.retime(words) }
        c.tick(force: true)
        if browsing != words.song { c.resumeFollowing() }
    }
}

/// A text laid out for its width once, with the place of each of its words, so that a frame makes nothing new.
private final class LyricLayout {
    struct Row { let line: CTLine, from: Int, to: Int, x, top, base, width: CGFloat, rtl: Bool }

    let words: [LyricWords.Word]
    private(set) var rows: [Row] = []
    /// Where each word stands: a box on every row it is on.
    private(set) var boxes: [[CGRect]] = []
    let height: CGFloat, lead: CGFloat, length: Int

    /// `lead`: how far apart the rows stand; `right`: set against the right.
    init(_ text: String, _ font: UIFont, kern: CGFloat, lead: CGFloat, right: Bool, width: CGFloat, words: [LyricWords.Word]) {
        self.words = words
        self.lead = lead
        let set = NSAttributedString(string: text, attributes: [.font: font, .kern: kern, NSAttributedString.Key(kCTForegroundColorFromContextAttributeName as String): true])
        let setter = CTTypesetterCreateWithAttributedString(set)
        length = set.length
        // Room over and under the letters is shared out evenly, as Android sets its lines.
        let base = (lead - font.ascender + font.descender) / 2 + font.ascender
        var at = 0
        while at < length {
            let n = max(1, CTTypesetterSuggestLineBreak(setter, at, Double(max(1, width))))
            let line = CTTypesetterCreateLine(setter, CFRange(location: at, length: n))
            let wide = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil) - CTLineGetTrailingWhitespaceWidth(line))
            let runs = CTLineGetGlyphRuns(line) as? [CTRun] ?? [], rtl = runs.first.map { CTRunGetStatus($0).contains(.rightToLeft) } ?? false
            rows.append(Row(line: line, from: at, to: at + n, x: right != rtl ? width - wide : 0, top: CGFloat(rows.count) * lead, base: CGFloat(rows.count) * lead + base, width: wide, rtl: rtl))
            at += n
        }
        height = CGFloat(max(1, rows.count)) * lead
        boxes = words.map { w in
            rows.compactMap { r in
                let from = max(w.start, r.from), to = min(w.end, r.to)
                guard from < to else { return nil }
                let a = CTLineGetOffsetForStringIndex(r.line, from, nil), b = CTLineGetOffsetForStringIndex(r.line, to, nil)
                return CGRect(x: r.x + min(a, b), y: r.top, width: abs(b - a), height: lead)
            }
        }
    }
}

/// How a word stands at a moment of its song.
private extension LyricWords.Word {
    private static func ease(_ t: Double) -> CGFloat { smooth(CGFloat(t), 0, 1) }

    /// It rises as it is sung, a quick one no faster than can be followed, and settles once it is done.
    func lift(_ ms: Double) -> CGFloat {
        guard ms > from else { return 0 }
        let up = Self.ease((ms - from) / max(to - from, Stage.shared.riseMinMs))
        return ms <= to ? up : up * (1 - Self.ease((ms - to) / Stage.shared.settleMs))
    }

    /// One held long gathers light while it is held, and lets go of it after.
    func glow(_ ms: Double) -> CGFloat {
        guard to - from >= Stage.shared.heldMs, ms > from else { return 0 }
        return ms < to ? Self.ease((ms - from) / (to - from)) : 1 - Self.ease((ms - to) / Stage.shared.glowFadeMs)
    }

    func stirs(_ ms: Double) -> Bool { lift(ms) > 0 || glow(ms) > 0 }
}

/// A line or its backing vocals, lit as far as it is sung with an edge that fades. Sung words are as bright as the
/// line is and glow, the others no brighter than the core has unsung ones.
private final class LyricText: UIView {
    /// How far light and a rising word reach past the letters.
    static let margin: CGFloat = 20
    private static let feather: CGFloat = 24, spread: CGFloat = 14, rise: CGFloat = 2, swell: CGFloat = 0.04, shine: CGFloat = 0.5, blur: CGFloat = 8.4, light: CGFloat = 0.22
    private static let unsung = CGFloat(nori_ios_lyric_unsung())
    /// Lit to clear, soft at both ends.
    private static let edge: CGImage = {
        let bytes = (0..<256).map { UInt8((smooth(1 - CGFloat($0) / 255, 0, 1) * 255).rounded()) }
        return CGImage(width: 256, height: 1, bitsPerComponent: 8, bitsPerPixel: 8, bytesPerRow: 256, space: CGColorSpaceCreateDeviceGray(), bitmapInfo: [],
                       provider: CGDataProvider(data: Data(bytes) as CFData)!, decode: nil, shouldInterpolate: true, intent: .defaultIntent)!
    }()

    var layout: LyricLayout? { didSet { if layout !== oldValue { setNeedsDisplay() } } }
    var ink = UIColor.label { didSet { if ink != oldValue { setNeedsDisplay() } } }
    /// Not timed: lit whole, without a glow.
    var flat = false
    private var drawn: (level: CGFloat, sung: CGFloat, ms: Double) = (-1, 0, 0)

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = false
        backgroundColor = .clear
        isUserInteractionEnabled = false
        contentMode = .redraw
    }

    required init?(coder: NSCoder) { fatalError() }

    /// The text `level` lit, as far as `sung`, its words moving as they do at `ms` (nil: they do not). A line no
    /// brighter than unsung words is drawn once, and dims as a layer does.
    func show(level: CGFloat, sung: CGFloat, ms: Double?) {
        let moving = ms.map { t in layout?.words.contains { $0.stirs(t) } ?? false } ?? false
        let next: (level: CGFloat, sung: CGFloat, ms: Double)
        if flat || (level <= Self.unsung && !moving) { next = (0, 0, 0) } else { next = (level, sung, moving ? ms! : 0) }
        alpha = next.level == 0 ? level : 1
        if next != drawn {
            drawn = next
            setNeedsDisplay()
        }
    }

    override func draw(_ rect: CGRect) {
        guard let d = layout, let ctx = UIGraphicsGetCurrentContext() else { return }
        ctx.translateBy(x: Self.margin, y: Self.margin)
        guard drawn.level > 0 else { return letters(ctx, d, 1) }
        let (level, sung, ms) = drawn, low = min(level, Self.unsung), over = level > low ? (level - low) / (1 - low) : 0
        if over > 0 { glow(ctx, d, sung, over) }
        let moving = ms > 0 ? d.words.indices.filter { d.words[$0].stirs(ms) } : []
        guard !moving.isEmpty else { return both(ctx, d, sung, low, over) }
        ctx.saveGState()
        ctx.addRect(bounds.offsetBy(dx: -Self.margin, dy: -Self.margin))
        for i in moving { ctx.addRects(d.boxes[i]) }
        ctx.clip(using: .evenOdd)
        both(ctx, d, sung, low, over)
        ctx.restoreGState()
        for i in moving {
            let g = d.words[i].glow(ms), whole = d.boxes[i].reduce(CGRect.null) { $0.union($1) }
            guard !whole.isNull else { continue }
            ctx.saveGState()
            ctx.translateBy(x: 0, y: -d.words[i].lift(ms) * Self.rise)
            if g > 0 {
                ctx.translateBy(x: whole.midX, y: whole.midY)
                ctx.scaleBy(x: 1 + Self.swell * g, y: 1 + Self.swell * g)
                ctx.translateBy(x: -whole.midX, y: -whole.midY)
                d.boxes[i].forEach { halo(ctx, $0, g * over) }
            }
            ctx.clip(to: d.boxes[i])
            both(ctx, d, sung, low, over)
            ctx.restoreGState()
        }
    }

    /// The letters unsung, and what is sung over them.
    private func both(_ ctx: CGContext, _ d: LyricLayout, _ sung: CGFloat, _ low: CGFloat, _ over: CGFloat) {
        letters(ctx, d, low)
        if over > 0 { lit(ctx, d, sung) { letters(ctx, d, over, $0) } }
    }

    private func letters(_ ctx: CGContext, _ d: LyricLayout, _ share: CGFloat, _ only: Int? = nil, dx: CGFloat = 0) {
        ctx.setFillColor(ink.withAlphaComponent(ink.cgColor.alpha * share).cgColor)
        ctx.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        for (i, r) in d.rows.enumerated() where only == nil || only == i {
            ctx.textPosition = CGPoint(x: r.x + dx, y: r.base)
            CTLineDraw(r.line, ctx)
        }
    }

    /// Runs `draw` for each row that is sung, clipped to what is: whole rows, then the one being sung up to an edge
    /// that fades over the feather, the other way for right-to-left words.
    private func lit(_ ctx: CGContext, _ d: LyricLayout, _ sung: CGFloat, _ draw: (Int) -> Void) {
        let left = -Self.spread, right = bounds.width - Self.margin
        for (i, r) in d.rows.enumerated() where sung > CGFloat(r.from) {
            let top = i == 0 ? -Self.spread : r.top, foot = i == d.rows.count - 1 ? r.top + d.lead + Self.spread : r.top + d.lead
            guard sung < CGFloat(r.to), sung < CGFloat(d.length) else {
                ctx.saveGState()
                ctx.clip(to: CGRect(x: left, y: top, width: right - left, height: foot - top))
                draw(i)
                ctx.restoreGState()
                continue
            }
            let at = Int(sung), a = CTLineGetOffsetForStringIndex(r.line, at, nil), b = CTLineGetOffsetForStringIndex(r.line, at + 1, nil)
            let x = r.x + a + (b - a) * (sung - CGFloat(at)), half = Self.feather / 2
            let solid = r.rtl ? CGRect(x: x + half, y: top, width: max(0, right - x - half), height: foot - top) : CGRect(x: left, y: top, width: max(0, x - half - left), height: foot - top)
            ctx.saveGState()
            ctx.clip(to: solid)
            draw(i)
            ctx.restoreGState()
            ctx.saveGState()
            let soft = CGRect(x: x - half, y: top, width: Self.feather, height: foot - top)
            if r.rtl {
                ctx.translateBy(x: x, y: 0)
                ctx.scaleBy(x: -1, y: 1)
                ctx.translateBy(x: -x, y: 0)
                ctx.clip(to: soft, mask: Self.edge)
                ctx.translateBy(x: x, y: 0)
                ctx.scaleBy(x: -1, y: 1)
                ctx.translateBy(x: -x, y: 0)
            } else { ctx.clip(to: soft, mask: Self.edge) }
            draw(i)
            ctx.restoreGState()
        }
    }

    /// The light behind the sung words: their shadow alone, thrown by letters drawn out of sight.
    private func glow(_ ctx: CGContext, _ d: LyricLayout, _ sung: CGFloat, _ over: CGFloat) {
        let away = bounds.width * 2
        ctx.saveGState()
        ctx.setShadow(offset: CGSize(width: away, height: 0), blur: Self.blur, color: ink.withAlphaComponent(ink.cgColor.alpha * Self.shine * over).cgColor)
        lit(ctx, d, sung) { letters(ctx, d, 1, $0, dx: -away) }
        ctx.restoreGState()
    }

    /// A held word's light, wider than it is tall.
    private func halo(_ ctx: CGContext, _ box: CGRect, _ share: CGFloat) {
        let r = box.height / 2 + Self.spread / 2, c = ink.withAlphaComponent(ink.cgColor.alpha * Self.light * share)
        guard let g = CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB), colors: [c.cgColor, c.withAlphaComponent(0).cgColor] as CFArray, locations: [0, 1]) else { return }
        ctx.saveGState()
        ctx.translateBy(x: box.midX, y: box.midY)
        ctx.scaleBy(x: max(1, (box.width + Self.spread * 2) / (r * 2)), y: 1)
        ctx.drawRadialGradient(g, startCenter: .zero, startRadius: 0, endCenter: .zero, endRadius: r, options: [])
        ctx.restoreGState()
    }
}

private final class LyricsController: UITableViewController {
    /// A line: its words, its backing vocals under them and its translation.
    private final class Cell: UITableViewCell {
        let line = LyricText(), backing = LyricText(), translation = LyricText()

        override init(style: CellStyle, reuseIdentifier: String?) {
            super.init(style: style, reuseIdentifier: reuseIdentifier)
            backgroundColor = .clear
            selectionStyle = .none
            isAccessibilityElement = true
            translation.flat = true
            [line, backing, translation].forEach(contentView.addSubview)
        }

        required init?(coder: NSCoder) { fatalError() }

        func place(_ p: Place, _ x: CGFloat, _ width: CGFloat) {
            var y = LyricsController.pad
            for (view, layout, gap) in [(line, p.line, 0), (backing, p.backing, 2), (translation, p.translation, 0)] as [(LyricText, LyricLayout?, CGFloat)] {
                view.layout = layout
                view.isHidden = layout == nil
                guard let layout else { continue }
                view.frame = CGRect(x: x, y: y + gap, width: width, height: layout.height).insetBy(dx: -LyricText.margin, dy: -LyricText.margin)
                y += gap + layout.height
            }
        }
    }

    private struct Place {
        let line: LyricLayout?, backing: LyricLayout?, translation: LyricLayout?
        let height: CGFloat
    }

    /// What moves of a line: how lit it is, and how far a line left before its end is filled in.
    private struct Change {
        let from, to: CGFloat, start, seconds: Double
        /// Where it is at `t`; nil once it is there.
        func at(_ t: Double) -> CGFloat? { t >= start + seconds ? nil : from + (to - from) * LyricsController.ease.value(at: max(0, (t - start) / seconds)) }
    }

    private enum Pace { case still, timer(Timer), link(CADisplayLink) }

    fileprivate static let pad: CGFloat = 8
    private static let lane: CGFloat = 48
    fileprivate static let ease = UnitCurve.bezier(startControlPoint: UnitPoint(x: 0.25, y: 0.1), endControlPoint: UnitPoint(x: 0.25, y: 1))
    /// The words followed on screen, which finer ones for the same song start from.
    private static weak var followed: LyricsController?

    /// The settings the lines are laid out by: a change of them is another page.
    static var settings: String { ["lyricsSize", "lyricsSweep", "lyricsTranslation"].map { Setting.value($0) ?? "" }.joined(separator: " ") }

    private(set) var words: LyricWords
    var look: Look { didSet { paint() } }
    private let sweeps, translates, duet: Bool
    private let size, lead, kern: CGFloat
    private var clock: OpaquePointer?
    private var places: [Place] = []
    private var measured = CGSize.zero
    private var pace = Pace.still
    /// When the clock is asked again while words fill, by the display's own time.
    private var due = 0.0
    /// The lines before the lit one still sung with it, as the clock says them.
    private var beside: UInt32 = 0
    private var active = -1, sung: CGFloat = 0, backingSung: CGFloat = 0, ms = 0.0
    private var levels: [CGFloat] = [], held: [(CGFloat, CGFloat)] = []
    private var lighting: [Int: Change] = [:], filling: [Int: (Change, Change)] = [:], glide: Change?
    /// Shared with replacement words for this song, even when the clock is replaced.
    @Binding private var browsing: String?
    private var roams: Bool
    private var returns: Task<Void, Never>?
    private var placed = false

    init(_ words: LyricWords, _ look: Look, _ browsing: Binding<String?>) {
        _browsing = browsing
        roams = browsing.wrappedValue == words.song
        (self.words, self.look) = (words, look)
        (size, lead, kern) = switch Setting.value("lyricsSize") {
        case "0": (16, 24, -0.2)
        case "2": (28, 36, -0.7)
        default: (24, 32, -0.5)
        }
        translates = Setting.value("lyricsTranslation") != "false"
        duet = words.lines.contains(where: \.right)
        clock = nori_ios_lyric_clock(words.song, Int64(Nori.shared.now.position))
        sweeps = Setting.value("lyricsSweep") != "false" && clock.map { nori_ios_lyric_sweeps($0) == 1 } ?? false
        super.init(style: .plain)
        levels = words.lines.indices.map(strength)
        held = Array(repeating: (0, 0), count: words.lines.count)
    }

    required init?(coder: NSCoder) { fatalError() }

    deinit { nori_ios_lyric_free(clock) }

    override func viewDidLoad() {
        super.viewDidLoad()
        tableView.backgroundColor = .clear
        tableView.separatorStyle = .none
        tableView.showsVerticalScrollIndicator = false
        // Exact heights: an estimate puts a long line in the wrong place when the list scrolls to it.
        tableView.estimatedRowHeight = 0
        tableView.contentInsetAdjustmentBehavior = .never
        tableView.register(Cell.self, forCellReuseIdentifier: "line")
        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(shown), name: UIApplication.didBecomeActiveNotification, object: nil)
        center.addObserver(self, selector: #selector(stop), name: UIApplication.didEnterBackgroundNotification, object: nil)
        center.addObserver(self, selector: #selector(resized), name: UIContentSizeCategory.didChangeNotification, object: nil)
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        settle()
        tick(force: true)
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        returns?.cancel()
        stop()
    }

    @objc private func shown() { tick(force: true) }

    @objc private func resized() {
        measured = .zero
        tableView.setNeedsLayout()
    }

    /// The same words, moved in time or joined differently for highlighting.
    func retime(_ words: LyricWords) {
        let respanned = words.lines != self.words.lines
        self.words = words
        nori_ios_lyric_free(clock)
        clock = nori_ios_lyric_clock(words.song, Int64(Nori.shared.now.position))
        // Each layout keeps the spans that lift and glow.
        if respanned, measured != .zero {
            places = words.lines.map(place)
            tableView.reloadData()
        }
    }

    // MARK: where the lines stand

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let now = tableView.bounds.size
        guard now != measured, now.width > 0, now.height > 0 else { return }
        let first = measured == .zero && !placed, wide = now.width != measured.width
        measured = now
        tableView.contentInset = UIEdgeInsets(top: Self.pad, left: 0, bottom: now.height / 2, right: 0)
        if wide {
            places = words.lines.map(place)
            tableView.reloadData()
        }
        if first {
            carry()
            tick(force: true)
        } else { follow(still: wide) }
    }

    private func place(_ l: LyricWords.Line) -> Place {
        let width = measured.width - Space.gutter * 2 - (duet ? Self.lane : 0), scale = UIFontMetrics(forTextStyle: .title2)
        let layout = { (text: String, size: CGFloat, lead: CGFloat, weight: UIFont.Weight, kern: CGFloat, words: [LyricWords.Word]) in
            LyricLayout(text, Fonts.font(size, weight, .title2), kern: kern, lead: scale.scaledValue(for: lead), right: l.right, width: width, words: words)
        }
        let line = layout(l.text, size, lead, !words.synced ? .bold : l.quiet ? .regular : .semibold, kern, sweeps ? l.words : [])
        let backing = l.backing.isEmpty ? nil : layout(l.backing, size * 0.72, lead, .regular, kern, sweeps ? l.backingWords : [])
        let translation = l.translation.isEmpty || !translates ? nil : layout(l.translation, 15, 20, .regular, 0, [])
        return Place(line: line, backing: backing, translation: translation, height: line.height + (backing.map { $0.height + 2 } ?? 0) + (translation?.height ?? 0) + Self.pad * 2)
    }

    /// Finer words for the song start on the line that was lit, with the line that was seen where it was.
    private func carry() {
        defer { Self.followed = self }
        guard let old = Self.followed, old !== self, old.words.song == words.song, !old.words.lines.isEmpty, let clock else { return }
        let starts = old.words.lines.map(\.start), next = words.lines.map(\.start), timed: Int32 = old.words.synced && words.synced ? 1 : 0
        if old.words.lines.indices.contains(old.active) {
            active = Int(nori_ios_lyric_land(clock, starts, UInt32(starts.count), Int32(old.active), next, UInt32(next.count), timed))
            levels = words.lines.indices.map(strength)
        }
        let seen = old.tableView.indexPathsForVisibleRows?.map(\.row) ?? []
        guard let at = seen.contains(old.active) ? old.active : seen.first, let spare = nori_ios_lyric_clock(words.song, 0) else { return }
        let line = Int(nori_ios_lyric_land(spare, starts, UInt32(starts.count), Int32(at), next, UInt32(next.count), timed))
        nori_ios_lyric_free(spare)
        guard words.lines.indices.contains(line) else { return }
        let y = old.tableView.rectForRow(at: IndexPath(row: at, section: 0)).minY - old.tableView.contentOffset.y
        tableView.contentOffset.y = within(tableView.rectForRow(at: IndexPath(row: line, section: 0)).minY - y)
        placed = true
    }

    private func within(_ y: CGFloat) -> CGFloat { min(max(y, -Self.pad), max(-Self.pad, tableView.contentSize.height + tableView.contentInset.bottom - tableView.bounds.height)) }

    /// The line being sung comes to rest a third of the way down; before the first the list is at its top, and
    /// after the last it stays there. A line out of sight is gone to at once: gliding past a song's worth of words is a wait.
    private func follow(over seconds: Double = Double(620) / 1000, still: Bool = false, returning: Bool = false) {
        guard !roams, !places.isEmpty, measured != .zero else { return }
        guard words.synced || !placed else { return }
        guard active >= 0 else {
            (glide, placed) = (nil, true)
            return tableView.contentOffset.y = -Self.pad
        }
        let row = min(active, words.lines.count - 1), rect = tableView.rectForRow(at: IndexPath(row: row, section: 0)), y = within(rect.minY - measured.height / 3)
        let seen = rect.intersects(CGRect(origin: tableView.contentOffset, size: measured))
        guard placed, !still, seen || returning, Theme.shared.moves, seconds > 0 else {
            (glide, placed) = (nil, true)
            return tableView.contentOffset.y = y
        }
        guard abs(tableView.contentOffset.y - y) >= 1 else { return }
        glide = Change(from: tableView.contentOffset.y, to: y, start: CACurrentMediaTime(), seconds: seconds)
        run()
    }

    // MARK: time

    @objc private func stop() {
        halt()
        // Whatever was moving is where it was going.
        for (row, c) in lighting { levels[row] = c.to }
        for (row, f) in filling { held[row] = (f.0.to, f.1.to) }
        if let glide { tableView.contentOffset.y = glide.to }
        (lighting, filling, glide) = ([:], [:], nil)
        paint()
    }

    private func halt() {
        switch pace {
        case .timer(let t): t.invalidate()
        case .link(let l): l.invalidate()
        case .still: break
        }
        pace = .still
    }

    private var changing: Bool { glide != nil || !lighting.isEmpty || !filling.isEmpty }

    private func run() {
        if case .link = pace { return }
        halt()
        let link = CADisplayLink(target: self, selector: #selector(frame))
        link.add(to: .main, forMode: .common)
        pace = .link(link)
    }

    @objc private func frame(_ link: CADisplayLink) {
        let t = link.targetTimestamp
        if let g = glide {
            tableView.contentOffset.y = g.at(t) ?? g.to
            if g.at(t) == nil { glide = nil }
        }
        for (row, c) in lighting {
            levels[row] = c.at(t) ?? c.to
            if c.at(t) == nil { lighting[row] = nil }
        }
        for (row, f) in filling {
            held[row] = (f.0.at(t) ?? f.0.to, f.1.at(t) ?? f.1.to)
            if f.0.at(t) == nil { filling[row] = nil }
        }
        if t >= due { tick(force: false) } else if changing { paint() }
        link.preferredFrameRateRange = changing ? CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120) : CAFrameRateRange(minimum: 30, maximum: 60, preferred: 60)
    }

    func tick(force: Bool) {
        guard let clock, PlayerSheet.shared.shown, viewIfLoaded?.window != nil, measured != .zero, UIApplication.shared.applicationState != .background else { return halt() }
        let now = Nori.shared.now
        // On their way out the words stay as they were left: the place is the next song's.
        guard now.song?.key == words.song else { return changing ? () : halt() }
        var step = NoriLyricStep()
        nori_ios_lyric_advance(clock, Int64(now.position), sweeps ? (Theme.shared.moves ? 2 : 1) : 0, force ? 1 : 0, &step)
        if step.redraw != 0 || !placed { show(step) } else if changing { paint() }
        guard now.moving, step.wait > 0 else {
            due = .infinity
            return changing ? run() : halt()
        }
        if sweeps, step.still == 0 {
            // A frame is a sixtieth of a second to the core, on any display.
            due = CACurrentMediaTime() + Double(step.wait) / 60 - 0.004
            run()
        } else {
            due = CACurrentMediaTime() + Double(step.wait) / 1000
            if changing { return run() }
            halt()
            let t = Timer(timeInterval: Double(step.wait) / 1000, repeats: false) { [weak self] _ in self?.tick(force: false) }
            t.tolerance = 0.01
            RunLoop.main.add(t, forMode: .common)
            pace = .timer(t)
        }
    }

    private func sings(_ row: Int) -> Bool { row == active || nori_ios_lyric_held(beside, Int32(row), Int32(active)) == 1 }

    private func strength(_ row: Int) -> CGFloat { words.synced && sings(row) ? 1 : CGFloat(nori_ios_lyric_strength(words.synced ? 1 : 0, Int32(row), Int32(active))) }

    private func show(_ step: NoriLyricStep) {
        let was = active, near = max(0, min(was, Int(step.active)) - 8)..<max(0, min(words.lines.count, max(was, Int(step.active)) + 1))
        let sang = near.filter(sings), same = beside == step.held
        if words.lines.indices.contains(was), was == Int(step.active) || sweeps { held[was] = (sung, backingSung) }
        (active, sung, backingSung, ms) = (Int(step.active), CGFloat(step.sung), CGFloat(step.backing_sung), Double(nori_ios_lyric_ms(clock)))
        beside = step.held
        if active != was || !same {
            let seconds = Theme.shared.moves ? Double(step.glide_ms) / 1000 : 0, t = CACurrentMediaTime(), seen = Set(tableView.indexPathsForVisibleRows?.map(\.row) ?? [])
            for row in words.lines.indices {
                let to = strength(row)
                guard seconds > 0, placed, seen.contains(row) else {
                    (levels[row], lighting[row]) = (to, nil)
                    continue
                }
                if levels[row] != to { lighting[row] = Change(from: levels[row], to: to, start: t, seconds: seconds) }
            }
            // A line left before its last word was done is filled in as the light moves on, in a third of the time.
            for was in sang where sweeps && !sings(was) {
                let full = (CGFloat(places[was].line?.length ?? 0), CGFloat(places[was].backing?.length ?? 0)), h = held[was]
                let ends = (h.0 > 0 ? full.0 : 0, h.1 > 0 ? full.1 : 0)
                if seconds > 0, h.0 < ends.0 || h.1 < ends.1 {
                    filling[was] = (Change(from: h.0, to: ends.0, start: t, seconds: seconds / 3), Change(from: h.1, to: ends.1, start: t, seconds: seconds / 3))
                } else { held[was] = ends }
            }
            filling[active] = nil
        }
        if sweeps, beside != 0 {
            for row in near where row != active && sings(row) {
                var behind: Float = 0
                let far = nori_ios_lyric_sung(clock, Int32(row), &behind)
                (held[row], filling[row]) = ((CGFloat(far), CGFloat(behind)), nil)
            }
        }
        if active != was {
            follow(over: Double(step.glide_ms) / 1000)
        } else if !placed { follow(still: true) }
        paint()
    }

    private func paint() {
        for case let cell as Cell in tableView.visibleCells {
            if let row = tableView.indexPath(for: cell)?.row { paint(cell, row) }
        }
    }

    private func paint(_ cell: Cell, _ row: Int) {
        guard let level = levels[safe: row] else { return }
        let now = row == active, far: (CGFloat, CGFloat) = !sweeps ? (.greatestFiniteMagnitude, .greatestFiniteMagnitude) : now ? (sung, backingSung) : held[row]
        cell.line.ink = UIColor(look.text)
        (cell.backing.ink, cell.translation.ink) = (UIColor(look[.on80]), UIColor(look[.on80]))
        let moment = sweeps && Theme.shared.moves ? ms : nil
        cell.line.show(level: level, sung: far.0, ms: moment)
        cell.backing.show(level: level, sung: far.1, ms: moment)
        cell.translation.show(level: level, sung: 0, ms: nil)
    }

    // MARK: by hand

    override func scrollViewWillBeginDragging(_: UIScrollView) {
        returns?.cancel()
        (roams, glide) = (true, nil)
        browsing = words.song
    }

    override func scrollViewDidEndDragging(_: UIScrollView, willDecelerate: Bool) { if !willDecelerate { settle() } }
    override func scrollViewDidEndDecelerating(_: UIScrollView) { settle() }

    private func settle() {
        guard words.synced, roams else { return }
        returns?.cancel()
        returns = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(Stage.shared.readingMs))
            guard !Task.isCancelled, let self else { return }
            browsing = nil
            resumeFollowing()
        }
    }

    func resumeFollowing() {
        guard roams else { return }
        returns?.cancel()
        roams = false
        tableView.stopScrollingAndZooming()
        follow(returning: true)
    }

    override func tableView(_: UITableView, numberOfRowsInSection _: Int) -> Int { places.count }
    override func tableView(_: UITableView, heightForRowAt path: IndexPath) -> CGFloat { places[safe: path.row]?.height ?? 44 }

    override func tableView(_ table: UITableView, cellForRowAt path: IndexPath) -> UITableViewCell {
        let cell = table.dequeueReusableCell(withIdentifier: "line", for: path) as! Cell
        guard let l = words.lines[safe: path.row], let place = places[safe: path.row] else { return cell }
        (cell.line.flat, cell.backing.flat) = (!words.synced, !words.synced)
        cell.place(place, Space.gutter + (duet && l.right ? Self.lane : 0), measured.width - Space.gutter * 2 - (duet ? Self.lane : 0))
        cell.accessibilityLabel = [l.text, l.backing, translates ? l.translation : ""].filter { !$0.isEmpty }.joined(separator: ", ")
        cell.accessibilityTraits = words.synced ? .button : .staticText
        paint(cell, path.row)
        return cell
    }

    override func tableView(_: UITableView, didSelectRowAt path: IndexPath) {
        // A jam's guest hears what its host plays.
        guard words.synced, let clock, !Nori.shared.now.jam || Nori.shared.jam?.seek != 0 else { return }
        let at = nori_ios_lyric_tap(clock, Int32(path.row))
        guard at >= 0 else { return }
        nori_ios_seek(at)
        browsing = nil
        tick(force: true)
        resumeFollowing()
    }
}
