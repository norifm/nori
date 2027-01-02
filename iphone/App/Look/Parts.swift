import SwiftUI

/// A button that dims under the finger and nothing more.
struct Pressed: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.opacity(configuration.isPressed ? 0.55 : 1).contentShape(Rectangle())
    }
}

/// A tab or a choice: the change it makes answers the tap.
struct Quiet: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { configuration.label.contentShape(Rectangle()) }
}

/// Play or Pause, one growing out of the other; a ring once waiting for sound has taken long enough to notice.
struct PlayPause: View {
    let playing: Bool
    let waits: Bool
    let size: CGFloat
    @State private var ring = false

    var body: some View {
        let glyph = ring ? 2 : playing || waits ? 1 : 0
        ZStack {
            switch glyph {
            case 2: ProgressView().controlSize(size > 40 ? .regular : .small).tint(nil).transition(change)
            case 1: Glyph(Iconoir.pauseSolid, size).transition(change)
            default: Glyph(Iconoir.playSolid, size).transition(change)
            }
        }
        .frame(width: size, height: size)
        .animation(Theme.shared.motion ?? Theme.shared.fade, value: glyph)
        .task(id: waits) {
            if waits { try? await Task.sleep(for: .milliseconds(Stage.shared.spinnerMs)) }
            if !Task.isCancelled { ring = waits }
        }
    }

    private var change: AnyTransition { Theme.shared.moves ? .opacity.combined(with: .scale(scale: 0.8)) : .opacity }
}

/// A line too long for its width reads itself out: it stands a moment, walks round slowly `times` times and then
/// rests at its start, its end going soft.
struct ReadOut<Line: View>: View {
    let text: String
    let times: Int
    @ViewBuilder let line: (Text) -> Line
    @State private var needs: CGFloat = 0
    @State private var has: CGFloat = 0
    @State private var shift: CGFloat = 0
    private let gap: CGFloat = 46

    var body: some View {
        let over = needs > has + 1
        line(Text(text)).lineLimit(1).hidden().frame(maxWidth: .infinity, alignment: .leading)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { has = $0 }
            .overlay(alignment: .leading) {
                HStack(spacing: gap) {
                    line(Text(text)).lineLimit(1).fixedSize().onGeometryChange(for: CGFloat.self) { $0.size.width } action: { needs = $0 }
                    if over, times > 0 { line(Text(text)).lineLimit(1).fixedSize() }
                }
                .offset(x: shift)
            }
            .mask {
                HStack(spacing: 0) {
                    Color.black
                    if over { LinearGradient(colors: [.black, .clear], startPoint: .leading, endPoint: .trailing).frame(width: 20) }
                }
                .padding(.vertical, -6)
            }
            .accessibilityElement(children: .ignore).accessibilityLabel(text)
            .task(id: "\(text) \(over) \(times > 0)") {
                var still = Transaction()
                still.disablesAnimations = true
                withTransaction(still) { shift = 0 }
                guard over, Theme.shared.moves else { return }
                for _ in 0..<times {
                    try? await Task.sleep(for: .seconds(2.6))
                    guard !Task.isCancelled else { return }
                    let way = needs + gap, time = Double(way / 26)
                    withAnimation(.linear(duration: time)) { shift = -way }
                    try? await Task.sleep(for: .seconds(time))
                    guard !Task.isCancelled else { return }
                    withTransaction(still) { shift = 0 }
                }
            }
    }
}

/// An icon as a button, with room for a finger around it.
struct GlyphButton: View {
    let glyph: [GlyphPart]
    let label: String
    var size: CGFloat = 24
    var side: CGFloat = 44
    var lit = false
    var quiet = false
    /// One of a few that light up while on: quiet but plain to see when not.
    var idle = false
    let action: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        Button(action: action) {
            Glyph(glyph, size).foregroundStyle(lit ? look.lit : idle ? look.rest : quiet ? look.soft : look.text).frame(width: side, height: max(44, side))
        }
        .buttonStyle(Pressed())
        .accessibilityLabel(label)
        .accessibilityAddTraits(lit ? .isSelected : [])
    }
}

/// The seal: outlined, or filled for a favorite. Stamped down by a tap, it lands from half as big again.
struct Seal: View {
    let item: Item
    var size: CGFloat = 24
    var side: CGFloat = 44
    var quiet = false
    @State private var stamp: CGFloat = 1
    @Environment(\.look) private var look

    var body: some View {
        let on = Nori.shared.isFavorite(item)
        Button {
            Nori.shared.favorite(item, !on)
            guard !on, Theme.shared.moves else { return }
            stamp = 1.5
            withAnimation(.interpolatingSpring(mass: 1, stiffness: 700, damping: 26.5)) { stamp = 1 }
        } label: {
            Glyph(on ? Iconoir.seal : Iconoir.sealOutline, size).foregroundStyle(on ? look.lit : quiet ? look.soft : look.text)
                .scaleEffect(stamp)
                .frame(width: side, height: 44)
        }
        .buttonStyle(Pressed())
        .accessibilityLabel(Say.favorite)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// A pill: ink filled for a page's main action, or outlined.
struct Pill: View {
    let title: String
    var glyph: [GlyphPart]?
    var filled = true
    var height: CGFloat = 46
    var wide = false
    let action: () -> Void
    @Environment(\.look) private var look
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                if let glyph { Glyph(glyph, 18) }
                Text(title).type(16, .semibold, most: 24).lineLimit(1).minimumScaleFactor(0.8)
            }
            .foregroundStyle(filled ? look.paper : look.text)
            .padding(.horizontal, 20)
            .frame(maxWidth: wide ? .infinity : nil, minHeight: height)
            // One that can't be pressed keeps its words readable on a plate that steps back.
            .background(filled ? look.text.opacity(enabled ? 1 : 0.4) : .clear, in: Capsule())
            .overlay { if !filled { Capsule().strokeBorder(look.line) } }
            .opacity(enabled || filled ? 1 : 0.4)
            .animation(Theme.shared.settle(), value: enabled)
        }
        .buttonStyle(Pressed())
    }
}

/// The line under what is chosen, two points thick, ten under the middle of its words.
private struct ChosenLine: View {
    @Environment(\.look) private var look
    var body: some View { Capsule().fill(look.lit).frame(height: 2).offset(y: 11) }
}

/// Where the words of each of a few choices stand.
private struct WordsAt: PreferenceKey {
    static let defaultValue: [AnyHashable: Anchor<CGRect>] = [:]
    static func reduce(value: inout [AnyHashable: Anchor<CGRect>], nextValue: () -> [AnyHashable: Anchor<CGRect>]) { value.merge(nextValue()) { $1 } }
}

extension View {
    /// The words the line may stand under when `choice` is the one chosen.
    func underlined(as choice: AnyHashable) -> some View { anchorPreference(key: WordsAt.self, value: .bounds) { [choice: $0] } }

    /// One line in the accent under the words of `now`, travelling and growing to the next one chosen.
    func travellingLine(under now: AnyHashable?) -> some View {
        overlayPreferenceValue(WordsAt.self) { places in
            GeometryReader { g in
                if let now, let at = places[now] {
                    let r = g[at]
                    ChosenLine().frame(width: r.width, height: r.height).offset(x: r.minX, y: r.minY)
                }
            }
            .animation(Theme.shared.motion, value: now)
            .allowsHitTesting(false)
        }
    }
}

/// Words that switch something on and off, or do something: underlined in the accent while on, the line growing
/// out of their middle.
struct Chip: View {
    let title: String
    var glyph: [GlyphPart]?
    var after: [GlyphPart]?
    var on = false
    /// How far its words stand from its sides.
    var side: CGFloat = 14
    let action: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                if let glyph { Glyph(glyph, 17) }
                Text(title).type(14, .medium, most: 21).lineLimit(1)
                    .background { ChosenLine().scaleEffect(x: on ? 1 : 0).opacity(on ? 1 : 0).animation(Theme.shared.motion, value: on) }
                if let after { Glyph(after, 14) }
            }
            .foregroundStyle(on ? look.text : look.soft)
            .animation(Theme.shared.fade, value: on)
            .padding(.horizontal, side)
            .frame(minHeight: 34)
        }
        .buttonStyle(Quiet())
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// A few choices, one of them chosen, or any number of them (`many`): on one line sharing its width, or in as few
/// rows of equal columns as their words fit in. One line in the accent travels to the one chosen.
struct Choices<Value: Hashable>: View {
    let all: [Value]
    let words: (Value) -> String
    let on: (Value) -> Bool
    var many = false
    let pick: (Value) -> Void
    @Environment(\.look) private var look

    var body: some View {
        Shared(ease: 8) {
            ForEach(all, id: \.self) { v in
                let lit = on(v)
                Button { pick(v) } label: {
                    Text(words(v)).type(14, .medium, most: 21).lineLimit(1).foregroundStyle(lit ? look.text : look.soft).animation(Theme.shared.fade, value: lit)
                        .background { if many { ChosenLine().scaleEffect(x: lit ? 1 : 0).opacity(lit ? 1 : 0).animation(Theme.shared.motion, value: lit) } }
                        .underlined(as: v)
                        .padding(.horizontal, 10)
                        .frame(maxWidth: .infinity, minHeight: 34)
                }
                .buttonStyle(Quiet())
                .accessibilityAddTraits(lit ? .isSelected : [])
            }
        }
        .travellingLine(under: many ? nil : all.first(where: on).map(AnyHashable.init))
    }

    /// The narrower ones widened to a common width; where they don't fit one line, a grid of equal columns.
    private struct Shared: Layout {
        /// What each side is eased by where there is room.
        let ease: CGFloat
        private var gap: CGFloat { 8 }

        func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
            let w = proposal.width ?? 320, (_, rows, h) = spread(subviews, w)
            return CGSize(width: w, height: CGFloat(rows) * h + CGFloat(max(0, rows - 1)) * gap)
        }

        func placeSubviews(in b: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
            let (widths, rows, h) = spread(subviews, b.width), columns = max(1, (subviews.count + rows - 1) / max(1, rows))
            var x = b.minX
            for (i, v) in subviews.enumerated() {
                if i % columns == 0 { x = b.minX }
                v.place(at: CGPoint(x: x, y: b.minY + CGFloat(i / columns) * (h + gap)), proposal: ProposedViewSize(width: widths[i], height: h))
                x += widths[i] + gap
            }
        }

        private func spread(_ views: Subviews, _ width: CGFloat) -> (widths: [CGFloat], rows: Int, height: CGFloat) {
            guard !views.isEmpty else { return ([], 0, 0) }
            let sizes = views.map { $0.sizeThatFits(.unspecified) }, n = views.count, h = sizes.map(\.height).max() ?? 34
            let natural = sizes.map(\.width), room = width - gap * CGFloat(n - 1)
            if let line = level(natural.map { $0 + ease }, room) ?? level(natural, room) { return (line, 1, h) }
            let widest = natural.max() ?? 0
            var columns = 1
            for rows in 2...max(2, n) {
                let c = (n + rows - 1) / rows
                let cell: CGFloat = (width - gap * CGFloat(c - 1)) / CGFloat(c)
                if widest <= cell { columns = c; break }
            }
            let cell = (width - gap * CGFloat(columns - 1)) / CGFloat(columns)
            return (Array(repeating: cell, count: n), (n + columns - 1) / columns, h)
        }

        /// The widths that fill `room` with none narrower than its words, the narrow ones raised to one width.
        private func level(_ natural: [CGFloat], _ room: CGFloat) -> [CGFloat]? {
            guard natural.reduce(0, +) <= room else { return nil }
            var left = room, raised = natural.count
            for w in natural.sorted(by: >) {
                if w * CGFloat(raised) <= left { break }
                left -= w
                raised -= 1
            }
            let level = left / CGFloat(max(1, raised))
            return natural.map { max($0, level) }
        }
    }
}

/// Tabs over a page's parts, running past the screen's sides: one line in the accent travels with the choice, and
/// a tab may say how much it holds.
struct Strip<Value: Hashable>: View {
    let all: [Value]
    let now: Value
    let words: (Value) -> String
    var count: (Value) -> String? = { _ in nil }
    let pick: (Value) -> Void
    @Environment(\.look) private var look
    @State private var at = ScrollPosition()
    /// Each tab's sides along the strip, and the part of the strip in sight.
    @State private var sides: [Value: ClosedRange<CGFloat>] = [:]
    @State private var sight: ClosedRange<CGFloat> = 0...0
    /// When it was first laid out: its measures settle over the next few passes.
    @State private var born: Date?

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 4) {
                ForEach(all, id: \.self) { v in
                    let lit = v == now
                    Button { pick(v) } label: {
                        HStack(spacing: 5) {
                            Text(words(v)).type(15, .semibold, most: 23).foregroundStyle(lit ? look.text : look.soft)
                            if let n = count(v) {
                                // A count that changes rolls to its new value.
                                Text(n).type(12, .medium, .digits, most: 18).foregroundStyle(lit ? look.lit : look.soft).contentTransition(Theme.shared.moves ? .numericText() : .opacity).animation(Theme.shared.motion, value: n)
                            }
                        }
                        .lineLimit(1)
                        .animation(Theme.shared.fade, value: lit)
                        .underlined(as: v)
                        .onGeometryChange(for: ClosedRange<CGFloat>.self) { let r = $0.frame(in: .named("strip")); return r.minX...r.maxX } action: { sides[v] = $0; show() }
                        .padding(.horizontal, 8)
                        .frame(minHeight: 40)
                    }
                    .buttonStyle(Quiet())
                    .accessibilityAddTraits(lit ? .isSelected : [])
                }
            }
            .padding(.horizontal, Space.gutter - 8)
            .travellingLine(under: now)
            .coordinateSpace(.named("strip"))
        }
        .scrollPosition($at)
        .onScrollGeometryChange(for: ClosedRange<CGFloat>.self) { let r = $0.visibleRect; return r.minX...max(r.minX, r.maxX) } action: { sight = $1; show() }
        .onChange(of: now) { show(moving: true) }
    }

    /// Brings the tab chosen into sight, no further than it takes; at first, before anything is seen of it.
    private func show(moving: Bool = false) {
        let wide = sight.upperBound - sight.lowerBound
        guard wide > 0, let tab = sides[now] else { return }
        if born == nil { born = Date() }
        let settling = Date().timeIntervalSince(born ?? Date()) < 0.4
        guard moving || settling else { return }
        let from = moving ? sight.lowerBound : 0
        let left = tab.lowerBound - Space.gutter, right = tab.upperBound + Space.gutter - wide, to = max(0, min(max(from, min(left, right)), left))
        guard abs(to - sight.lowerBound) > 0.5 else { return }
        withAnimation(moving ? Theme.shared.motion : nil) { at.scrollTo(x: to) }
    }
}

/// Something to do at the top of a list: its glyph and words on the page, no card.
struct ActionRow: View {
    let title: String
    let glyph: [GlyphPart]
    let action: () -> Void
    init(_ title: String, glyph: [GlyphPart], action: @escaping () -> Void) { (self.title, self.glyph, self.action) = (title, glyph, action) }

    var body: some View {
        VStack(spacing: 0) {
            Button(action: action) {
                HStack(spacing: 12) { Glyph(glyph, 20); Text(title).type(16); Spacer(minLength: 0) }.padding(.horizontal, Space.gutter).padding(.vertical, 13).contentShape(Rectangle())
            }
            .buttonStyle(Pressed())
            Hairline().padding(.leading, Space.gutter + 32).padding(.trailing, Space.gutter)
        }
    }
}

/// The dim line between rows, starting where their text does.
struct Hairline: View {
    @Environment(\.look) private var look
    var body: some View { Rectangle().fill(look.text.opacity(0.10)).frame(height: 1) }
}

/// A page's name.
struct PageTitle<End: View>: View {
    let text: String
    @ViewBuilder var end: End
    @Environment(\.look) private var look

    var body: some View {
        HStack(alignment: .center) {
            Text(text).type(31, .bold, .title, most: 48).tracking(-0.3).foregroundStyle(look.text).lineLimit(1).minimumScaleFactor(0.6).accessibilityAddTraits(.isHeader)
            Spacer(minLength: 8)
            end
        }
        .frame(minHeight: 48)
        .padding(.leading, Space.gutter)
        .padding(.trailing, Space.tight)
        .padding(.top, 4)
        .padding(.bottom, 2)
    }
}

extension PageTitle where End == EmptyView {
    init(_ text: String) { self.init(text: text) { EmptyView() } }
}

/// A section's name over its rows; with an arrow, it opens the section in full.
struct SectionTitle: View {
    let text: String
    /// The first under a page's title stands closer to it; a disc's name inside one list closer to its rows too.
    var first = false, compact = false
    var more: (() -> Void)?
    @Environment(\.look) private var look

    var body: some View {
        Button { more?() } label: {
            HStack {
                Text(text).type(19, .semibold, most: 32).tracking(-0.2).foregroundStyle(look.text).lineLimit(1)
                Spacer(minLength: 8)
                if more != nil { Glyph(Iconoir.navArrowRight, 20).foregroundStyle(look.soft) }
            }
            .padding(.horizontal, Space.gutter)
            .padding(.top, first || compact ? 12 : Space.section)
            .padding(.bottom, compact ? 2 : 10)
        }
        .buttonStyle(Pressed())
        .disabled(more == nil)
        .accessibilityAddTraits(.isHeader)
    }
}

/// The small capitals over a group.
struct GroupLabel: View {
    let text: String
    @Environment(\.look) private var look
    @Environment(\.inSheet) private var inSheet
    var body: some View {
        Text(text.uppercased()).type(11.5, .semibold, most: 17).kerning(0.7).foregroundStyle(look.soft).lineLimit(1)
            .padding(.horizontal, inSheet ? Space.gutter : 32).padding(.top, inSheet ? 16 : 22).padding(.bottom, inSheet ? 6 : 8)
            .frame(maxWidth: .infinity, alignment: .leading).accessibilityAddTraits(.isHeader)
    }
}

private struct InSheetKey: EnvironmentKey { static var defaultValue: Bool { false } }
private struct RowHoldsKey: EnvironmentKey { static var defaultValue: Holds? { nil } }

extension EnvironmentValues {
    /// Inside a sheet: its groups stand close to its sides.
    var inSheet: Bool { get { self[InSheetKey.self] } set { self[InSheetKey.self] = newValue } }
}

/// Rows on one raised plate, under a small heading; without one it stands a little off what is above.
struct Group<Content: View>: View {
    var title: String?
    var note: String?
    @ViewBuilder let content: Content
    @Environment(\.look) private var look
    @Environment(\.inSheet) private var inSheet

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let title, !title.isEmpty { GroupLabel(text: title) } else { Color.clear.frame(height: inSheet ? 6 : 10) }
            VStack(spacing: 0) {
                _VariadicView.Tree(Ruled()) { content }
            }
            .background(look.raised, in: RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
            .clipShape(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous).strokeBorder(look.line, lineWidth: 0.5))
            .padding(.horizontal, inSheet ? 6 : 16)
            if let note { Text(note).type(13).foregroundStyle(look.soft).padding(.horizontal, inSheet ? Space.gutter : 32).padding(.top, 8) }
        }
    }
}

/// A hairline between a group's rows.
private struct Ruled: _VariadicView_MultiViewRoot {
    @ViewBuilder func body(children: _VariadicView.Children) -> some View {
        ForEach(children) { child in
            child
            if child.id != children.last?.id { Hairline().padding(.leading, child[RowInset.self]).padding(.trailing, Space.groupInset) }
        }
    }
}

/// Where the line under a row starts: where its words do.
struct RowInset: _ViewTraitKey { static let defaultValue = Space.groupInset }

/// One row of a group: an icon, its words, a value and what stands at its end.
struct GroupRow<End: View>: View {
    let title: String
    var detail: String?
    var value: String?
    var glyph: [GlyphPart]?
    var arrow = false
    var destructive = false
    var indent = false
    var action: (() -> Void)?
    @ViewBuilder var end: End
    @Environment(\.look) private var look
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        let row = HStack(spacing: 0) {
            if let glyph { Glyph(glyph, 20).foregroundStyle(destructive ? .wrong : look.text).padding(.trailing, Space.groupInset) }
            VStack(alignment: .leading, spacing: 0) {
                Text(title).type(16).foregroundStyle(destructive ? .wrong : look.text).fixedSize(horizontal: false, vertical: true)
                if let detail, !detail.isEmpty { Text(detail).type(13).foregroundStyle(look.soft).fixedSize(horizontal: false, vertical: true) }
            }
            .frame(minWidth: 130, maxWidth: .infinity, alignment: .leading)
            if let value { Text(value).type(13.5, most: 20).foregroundStyle(look.soft).lineLimit(1).minimumScaleFactor(0.85).layoutPriority(1).padding(.leading, 10) }
            end
            if arrow { Glyph(Iconoir.navArrowRight, 20).foregroundStyle(look.soft).padding(.leading, 4) }
        }
        .padding(.leading, indent ? Space.groupInset + 20 : Space.groupInset)
        .padding(.trailing, Space.groupInset)
        .padding(.vertical, 8)
        .frame(minHeight: 52)
        .opacity(enabled ? 1 : 0.38)
        rowed(row)._trait(RowInset.self, glyph != nil ? Space.groupInset * 2 + 20 : indent ? Space.groupInset + 20 : Space.groupInset)
    }

    @ViewBuilder private func rowed(_ row: some View) -> some View {
        if let action { Button(action: action) { row.contentShape(Rectangle()) }.buttonStyle(Pressed()) } else { row }
    }
}

extension GroupRow where End == EmptyView {
    init(_ title: String, detail: String? = nil, value: String? = nil, glyph: [GlyphPart]? = nil, arrow: Bool = false, destructive: Bool = false,
         indent: Bool = false, action: (() -> Void)? = nil) {
        self.init(title: title, detail: detail, value: value, glyph: glyph, arrow: arrow, destructive: destructive, indent: indent, action: action) { EmptyView() }
    }
}

/// A switch: the track fills with the season's color for what is on as the thumb slides over.
struct NoriToggle: ToggleStyle {
    /// The switch alone: its words are said beside it already. With them, its row dims the whole.
    var bare = false
    @Environment(\.look) private var look
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        let on = configuration.isOn
        HStack(spacing: 10) {
            if !bare { configuration.label }
            Capsule().fill(on ? look.switched : look[.switchOff]).opacity(enabled || !bare ? 1 : 0.4)
                .frame(width: 51, height: 31)
                .overlay(alignment: on ? .trailing : .leading) {
                    // White, except over a near white track, where it would vanish.
                    Circle().fill(on && Look.light(look.on) > 0.85 ? look.paper : .white).shadow(color: .black.opacity(0.16), radius: 1, y: 1).frame(width: 27, height: 27).padding(2)
                }
                .contentShape(Rectangle())
                .onTapGesture { if enabled { Haptics.tap(); configuration.isOn.toggle() } }
                .animation(Theme.shared.settle(), value: on)
        }
    }
}

/// A row with a switch; a tap anywhere on it turns it.
struct SwitchRow: View {
    let title: String
    var detail: String?
    var glyph: [GlyphPart]?
    var indent = false
    let on: Bool
    let set: (Bool) -> Void
    @Environment(\.look) private var look
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        Toggle(isOn: Binding(get: { on }, set: set)) {
            HStack(spacing: Space.groupInset) {
                if let glyph { Glyph(glyph, 20).foregroundStyle(look.text) }
                VStack(alignment: .leading, spacing: 0) {
                    Text(title).type(16).foregroundStyle(look.text)
                    if let detail, !detail.isEmpty { Text(detail).type(13).foregroundStyle(look.soft) }
                }
            }
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .toggleStyle(NoriToggle())
        .padding(.leading, indent ? Space.groupInset + 20 : Space.groupInset)
        .padding(.trailing, Space.groupInset)
        .padding(.vertical, 8)
        .frame(minHeight: 52)
        .contentShape(Rectangle())
        .onTapGesture { if enabled { Haptics.tap(); set(!on) } }
        .opacity(enabled ? 1 : 0.38)
        ._trait(RowInset.self, indent ? Space.groupInset + 20 : Space.groupInset)
    }
}

/// A slider drawn as one line: a thin track, its fill in ink and a white knob. `centered` fills outwards from
/// zero, as a gain does.
struct NoriSlider: View {
    let value: Double
    let range: ClosedRange<Double>
    var step: Double = 0
    var centered = false
    var insetThumb = false
    let change: (Double) -> Void
    var ended: () -> Void = {}
    @State private var held = false
    @Environment(\.look) private var look
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        GeometryReader { g in
            let w = g.size.width, span = max(0.0001, range.upperBound - range.lowerBound)
            // The thumb and the drag must cover the same distance, including at the ends.
            let inset: CGFloat = insetThumb ? min(14, w / 2) : 0
            let travel = w - 2 * inset
            let place = { (v: Double) in inset + travel * CGFloat(min(1, max(0, (v - range.lowerBound) / span))) }
            let to = place(value), from = centered ? place(0) : 0
            ZStack(alignment: .leading) {
                Capsule().fill(look.text.opacity(enabled ? 0.16 : 0.07)).frame(height: 4)
                Capsule().fill(look.text.opacity(enabled ? 1 : 0.25)).frame(width: abs(to - from), height: 4).offset(x: min(from, to))
                Circle().fill(enabled ? .white : Color(white: 0.74)).shadow(color: .black.opacity(0.18), radius: 1.5, y: 1.5).frame(width: 28, height: 28).offset(x: min(w - 28, max(0, to - 14)))
            }
            .frame(height: 40)
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: held ? 0 : 3).onChanged { t in
                guard held || abs(t.translation.width) > abs(t.translation.height) else { return }
                held = true
                let v = range.lowerBound + Double(min(1, max(0, (t.location.x - inset) / max(1, travel)))) * span
                let snapped = step > 0 ? (v / step).rounded() * step : v
                if snapped != value { change(min(range.upperBound, max(range.lowerBound, snapped))) }
            }.onEnded { _ in held = false; ended() }, isEnabled: enabled)
        }
        .frame(height: 40)
        .accessibilityElement()
        .accessibilityValue(String(format: "%.1f", value))
        .accessibilityAdjustableAction { way in
            let by = step > 0 ? step : (range.upperBound - range.lowerBound) / 20
            change(min(range.upperBound, max(range.lowerBound, value + (way == .increment ? by : -by))))
            ended()
        }
    }
}

/// What stands where a page has nothing: quiet words under a mark in a soft disc, or why and a step to take.
struct Empty: View {
    let title: String
    var detail = ""
    var mark: [GlyphPart]?
    var step: String?
    var action: () -> Void = {}
    @Environment(\.look) private var look

    var body: some View {
        VStack(spacing: 0) {
            if let mark { Glyph(mark, 28).foregroundStyle(look.soft).frame(width: 64, height: 64).background(look[.veil6], in: Circle()).padding(.top, 24).padding(.bottom, 14) }
            Text(title).type(15, .medium).foregroundStyle(detail.isEmpty && step == nil ? look.soft : look.text).multilineTextAlignment(.center)
            if !detail.isEmpty { Text(detail).type(15).foregroundStyle(look.soft).multilineTextAlignment(.center).padding(.top, 6) }
            if let step { Pill(title: step, height: 42, action: action).padding(.top, 18) }
        }
        .padding(.horizontal, Space.gutter)
        .frame(maxWidth: .infinity)
        .padding(.vertical, 20)
    }
}

/// Join UIKit's own interactive transition, including its reversal on a canceled swipe.
/// Leave the presenter's transform to UIKit (it can move the entire card for tall detents).
private struct SheetDepth: UIViewControllerRepresentable {
    @Environment(\.accessibilityReduceMotion) private var reduced

    func makeUIViewController(context: Context) -> Observer { Observer() }
    func updateUIViewController(_ observer: Observer, context: Context) {
        observer.enabled = Theme.shared.moves && !reduced
    }
    static func dismantleUIViewController(_ observer: Observer, coordinator: ()) {
        observer.restore()
    }

    final class Observer: UIViewController {
        private weak var page: CALayer?
        private var original = CATransform3DIdentity
        private var visible = false
        var enabled = false {
            didSet { if enabled != oldValue && visible { apply() } }
        }

        override func viewIsAppearing(_ animated: Bool) {
            super.viewIsAppearing(animated)
            // UIKit sends appearance callbacks again during an interactive cancellation.
            if host.transitionCoordinator?.viewController(forKey: .from) === host { return }
            visible = true
            follow(opening: true)
        }

        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            guard host.isBeingDismissed else { return }
            visible = false
            follow(opening: false)
        }

        private var host: UIViewController {
            var owner: UIViewController = self
            while let parent = owner.parent { owner = parent }
            return owner
        }

        private func follow(opening: Bool) {
            guard let transition = host.transitionCoordinator,
                  transition.viewController(forKey: opening ? .to : .from) === host,
                  transition.animate(alongsideTransition: { [weak self] _ in
                      self?.apply()
                  }, completion: { [weak self] context in
                      guard let self else { return }
                      visible = opening != context.isCancelled
                      apply()
                  }) else { apply(); return }
        }

        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            if visible && host.transitionCoordinator == nil { apply() }
        }

        private func apply() {
            // Compact portrait sheets can have system margins. Test the presenting window's
            // size class, since a centered sheet on a wide window is itself compact.
            guard visible, enabled, let window = view.window,
                  window.traitCollection.horizontalSizeClass == .compact,
                  window.traitCollection.verticalSizeClass == .regular,
                  host.sheetPresentationController != nil,
                  let layer = host.presentingViewController?.view.layer else { restore(); return }
            if page !== layer {
                restore()
                page = layer
                original = layer.sublayerTransform
            }
            layer.sublayerTransform = CATransform3DScale(original, 0.98, 0.98, 1)
        }

        func restore() {
            page?.sublayerTransform = original
            page = nil
        }
    }
}

extension View {
    /// One stage, as tall as what it holds, and never over the clock.
    @ViewBuilder func sheetHeight(_ height: CGFloat?) -> some View {
        if let height {
            presentationDetents([.height(min(height, (UIApplication.shared.window.map { $0.bounds.height - $0.safeAreaInsets.top } ?? 800) - 8))])
        } else { self }
    }

    func sheetDepth(height: CGFloat? = nil) -> some View {
        background { SheetDepth().allowsHitTesting(false).accessibilityHidden(true) }
            .modifier(SheetToast(handle: true, height: height))
    }
}

/// A sheet: a quiet bar for a handle, its name, then what it holds, at its content's height where that fits. It
/// wears the season's own colors, whatever cover the page it was opened from wears.
struct SheetPage<Content: View>: View {
    var title = ""
    var detail = ""
    @ViewBuilder let content: Content
    @State private var height: CGFloat = 320

    var body: some View {
        let look = Theme.shared.look
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                if !title.isEmpty {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(title).type(19, .semibold, most: 28).tracking(-0.2).lineLimit(2).accessibilityAddTraits(.isHeader)
                        if !detail.isEmpty { Text(detail).type(13).foregroundStyle(look.soft) }
                    }
                    .padding(.horizontal, Space.gutter)
                    .padding(.top, 2)
                    .padding(.bottom, 10)
                }
                content
            }
            .padding(.top, 10).padding(.bottom, 12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
        }
        .scrollBounceBehavior(.basedOnSize)
        .background(look.raised.ignoresSafeArea())
        .presentationDragIndicator(.hidden)
        .sheetDepth(height: height)
        .presentationCornerRadius(Radius.sheet)
        .presentationBackground(look.raised)
        .environment(\.inSheet, true)
        .environment(\.colorScheme, look.dark ? .dark : .light)
        .wearing(look)
    }
}

/// One of a few things to do, in a sheet of them.
struct Choice {
    let title: String
    var detail = ""
    let glyph: [GlyphPart]
    let run: () -> Void
}

private struct ChoicesSheet: ViewModifier {
    let title: String
    @Binding var shown: Bool
    let all: () -> [Choice]
    @State private var picked: (() -> Void)?

    func body(content: Content) -> some View {
        // What was picked may bring up a sheet of its own, which waits for this one to go.
        content.sheet(isPresented: $shown, onDismiss: { picked?(); picked = nil }) {
            SheetPage(title: title) {
                Group {
                    let all = all()
                    ForEach(all.indices, id: \.self) { i in SheetRow(title: all[i].title, glyph: all[i].glyph, detail: all[i].detail.isEmpty ? nil : all[i].detail) { picked = all[i].run; shown = false } }
                }
            }
        }
    }
}

extension View {
    func choices(_ title: String, isPresented: Binding<Bool>, _ all: @escaping () -> [Choice]) -> some View { modifier(ChoicesSheet(title: title, shown: isPresented, all: all)) }
}

/// A row of a sheet's group: an icon and an action.
struct SheetRow: View {
    let title: String
    var glyph: [GlyphPart]?
    var detail: String?
    var checked = false
    var destructive = false
    let action: () -> Void
    @Environment(\.look) private var look
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        Button(action: action) {
            HStack(spacing: 0) {
                if let glyph { Glyph(glyph, 20).padding(.trailing, Space.groupInset) }
                VStack(alignment: .leading, spacing: 0) {
                    Text(title).type(16).multilineTextAlignment(.leading)
                    if let detail { Text(detail).type(13).foregroundStyle(look.soft).multilineTextAlignment(.leading) }
                }
                Spacer(minLength: 8)
                if checked { Glyph(Iconoir.check, 20).foregroundStyle(look.lit) }
            }
            .foregroundStyle(destructive ? .wrong : look.text)
            .padding(.horizontal, Space.groupInset)
            .padding(.vertical, 8)
            .frame(minHeight: 48)
            .opacity(enabled ? 1 : 0.38)
        }
        .buttonStyle(Pressed())
        .accessibilityAddTraits(checked ? .isSelected : [])
        ._trait(RowInset.self, glyph != nil ? Space.groupInset * 2 + 20 : Space.groupInset)
    }
}

/// A word that does something, beside a page's title.
struct WordButton: View {
    let title: String
    let action: () -> Void
    @Environment(\.look) private var look
    @Environment(\.isEnabled) private var enabled
    var body: some View {
        Button(action: action) { Text(title).type(15, .semibold, most: 21).lineLimit(1).fixedSize().foregroundStyle(look.text).padding(.horizontal, 12).frame(minHeight: 44).contentShape(Rectangle()) }
            .buttonStyle(Pressed()).opacity(enabled ? 1 : 0.38)
    }
}

/// A short message on a pill of its own, with a word that does something about it.
struct MessagePill: View {
    let words: String
    var action: String?
    /// Puts it away.
    var close: (() -> Void)?
    var run: () -> Void = {}
    @Environment(\.look) private var look

    var body: some View {
        HStack(spacing: 0) {
            Text(words).type(15, most: 21).lineLimit(3).padding(.vertical, 10)
            if let action { Button(action, action: run).type(14, .semibold, most: 20).buttonStyle(Pressed()).padding(.horizontal, 12).frame(minHeight: 44) }
            if let close { GlyphButton(glyph: Iconoir.xmark, label: Say.close, size: 18, side: 40, quiet: true, action: close) }
        }
        .foregroundStyle(look.text)
        .padding(.leading, 18)
        .padding(.trailing, action == nil && close == nil ? 18 : 4)
        .frame(minHeight: 48)
        .background(look.raised, in: RoundedRectangle(cornerRadius: 24, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 24, style: .continuous).strokeBorder(look.line, lineWidth: 0.5))
    }
}

/// A text field in a capsule, its edge in ink while typed in.
struct Field: View {
    let hint: String
    @Binding var text: String
    var secret = false
    var keyboard: UIKeyboardType = .default
    var glyph: [GlyphPart]?
    /// Its × stays while it holds words, typing or not; and a change of `wakes` brings the keyboard.
    var clears = false, wakes = 0
    var submit: SubmitLabel = .done
    var onSubmit: () -> Void = {}
    @FocusState private var focused: Bool
    @Environment(\.look) private var look

    var body: some View {
        HStack(spacing: 10) {
            if let glyph { Glyph(glyph, 19).foregroundStyle(look.soft) }
            SwiftUI.Group {
                if secret { SecureField("", text: $text, prompt: prompt) } else { TextField("", text: $text, prompt: prompt) }
            }
            .type(16, most: 26)
            .focused($focused)
            .keyboardType(keyboard)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .submitLabel(submit)
            .onSubmit(onSubmit)
            .accessibilityLabel(hint)
            if !text.isEmpty, clears || focused {
                Button { text = "" } label: { Glyph(Iconoir.xmark, 17).foregroundStyle(look.soft).frame(width: 30, height: 30) }
                    .buttonStyle(Pressed()).accessibilityLabel(Say.clear)
            }
        }
        .padding(.horizontal, 16)
        .frame(minHeight: 50)
        .background(look.raised, in: Capsule())
        .overlay(Capsule().strokeBorder(focused ? look.lit : look.line, lineWidth: focused ? 1 : 0.5))
        .onTapGesture { focused = true }
        .onChange(of: wakes) { focused = true }
    }

    private var prompt: Text { Text(hint).foregroundStyle(look.rest) }
}

/// A field in a group's card, under its name.
struct GroupField: View {
    let title: String
    @Binding var text: String
    var hint = "", detail = ""
    /// Something is wrong with it, said in place of `detail`.
    var wrong = ""
    var keyboard: UIKeyboardType = .default
    var capitals: TextInputAutocapitalization = .never
    var secret = false
    var content: UITextContentType?
    var submit: SubmitLabel = .done
    var done: () -> Void = {}
    @FocusState private var focused: Bool
    @Environment(\.look) private var look
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            if !title.isEmpty { Text(title).type(13).foregroundStyle(look.soft) }
            SwiftUI.Group { if secret { SecureField("", text: $text) } else { TextField("", text: $text, prompt: Text(hint).foregroundStyle(look.soft.opacity(0.6))) } }
                .type(16).focused($focused).keyboardType(keyboard).textContentType(content)
                .textInputAutocapitalization(capitals).autocorrectionDisabled().submitLabel(submit).onSubmit(done).accessibilityLabel(title.isEmpty ? hint : title).frame(minHeight: 24)
            if !wrong.isEmpty { Text(wrong).type(13).foregroundStyle(Color.wrong) } else if !detail.isEmpty { Text(detail).type(13).foregroundStyle(look.soft).fixedSize(horizontal: false, vertical: true) }
        }
        .padding(.horizontal, Space.groupInset)
        .padding(.vertical, 10)
        // Its name and what it says are part of it to a finger.
        .contentShape(Rectangle())
        .onTapGesture { focused = true }
        .opacity(enabled ? 1 : 0.38)
        ._trait(RowInset.self, Space.groupInset)
    }
}

/// Rows held to be moved: a held row lifts and follows the finger, the others make way, and it lands where it is let
/// go. A finger that only scrolls moves nothing.
struct HoldToMove<ID: Hashable, Row: View>: View {
    let ids: [ID]
    /// Rows move by the `RowGrip` on them, at a touch, in place of being held.
    var gripped = false
    /// Row `from` was let go at `to`.
    let move: (Int, Int) -> Void
    @ViewBuilder let row: (Int) -> Row
    /// The rows as they stand: a row let go is in its new place at once, before the page has read its list again.
    @State private var order: [ID] = []
    @State private var held: Int?
    @State private var shift: CGFloat = 0
    @State private var heights: [ID: CGFloat] = [:]
    @Environment(\.look) private var look

    var body: some View {
        let to = held.map(target), shown = Set(order) == Set(ids) && order.count == ids.count ? order : ids
        VStack(spacing: 0) {
            ForEach(Array(shown.enumerated()), id: \.element) { i, id in
                VStack(spacing: 0) {
                    row(ids.firstIndex(of: id) ?? i)
                    if i < ids.count - 1 { Hairline().padding(.horizontal, Space.groupInset).opacity(held == i || held == i + 1 ? 0 : 1) }
                }
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { heights[id] = $0 }
                .background { if held == i { look[.containerHigh] } }
                .offset(y: held == i ? shift : way(i, to))
                .zIndex(held == i ? 1 : 0)
                .animation(held == i ? nil : Theme.shared.settle(), value: to)
                .modifier(Taken(gripped: gripped, holds: { Holds(first: $0, began: { order = shown; held = i; shift = 0; Haptics.tap() }, moved: { shift = $0 }, ended: { land(i) }) }))
                .accessibilityAction(named: Say.moveUp) { if i > 0 { move(i, i - 1) } }
                .accessibilityAction(named: Say.moveDown) { if i < ids.count - 1 { move(i, i + 1) } }
            }
        }
        .onChange(of: ids) { if held == nil { order = ids } }
    }

    private func height(_ i: Int) -> CGFloat { order[safe: i].flatMap { heights[$0] } ?? 52 }

    /// Where the row held would land: past every row whose middle it has crossed.
    private func target(_ from: Int) -> Int {
        var at = from, left = abs(shift)
        while shift > 0, at + 1 < ids.count, left > height(at + 1) / 2 { left -= height(at + 1); at += 1 }
        while shift < 0, at > 0, left > height(at - 1) / 2 { left -= height(at - 1); at -= 1 }
        return at
    }

    private func way(_ i: Int, _ to: Int?) -> CGFloat {
        guard let held, let to, i != held else { return 0 }
        return i > held && i <= to ? -height(held) : i < held && i >= to ? height(held) : 0
    }

    private func land(_ from: Int) {
        let to = target(from), room = to > from ? (from + 1...to).reduce(0) { $0 + height($1) } : to < from ? -(to..<from).reduce(0) { $0 + height($1) } : 0
        withAnimation(Theme.shared.settle()) { shift = room } completion: {
            guard held == from else { return }
            // The list can have lost rows while the held one settled.
            let moves = to != from && order.indices.contains(from) && order.indices.contains(to)
            var still = Transaction()
            still.disablesAnimations = true
            withTransaction(still) {
                (held, shift) = (nil, 0)
                if moves { order.insert(order.remove(at: from), at: to) }
            }
            if moves { DispatchQueue.main.async { move(from, to) } }
        }
    }

    /// The whole row takes the finger, or only its grip.
    private struct Taken: ViewModifier {
        let gripped: Bool, holds: (TimeInterval) -> Holds
        func body(content: Content) -> some View {
            if gripped { content.environment(\.rowHolds, holds(0)) } else { content.gesture(holds(0.35)) }
        }
    }
}

/// UIKit's long press, which leaves a scroll to the page.
struct Holds: UIGestureRecognizerRepresentable {
    let first: TimeInterval
    let began: () -> Void, moved: (CGFloat) -> Void, ended: () -> Void
    final class From { var y: CGFloat = 0 }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> From { From() }

    func makeUIGestureRecognizer(context: Context) -> UILongPressGestureRecognizer {
        let g = UILongPressGestureRecognizer()
        g.minimumPressDuration = first
        return g
    }

    func handleUIGestureRecognizerAction(_ g: UILongPressGestureRecognizer, context: Context) {
        let y = g.location(in: g.view?.window).y
        switch g.state {
        case .began:
            context.coordinator.y = y
            began()
        case .changed: moved(y - context.coordinator.y)
        case .ended, .cancelled, .failed: ended()
        default: break
        }
    }
}

extension EnvironmentValues {
    /// What moves the row a `RowGrip` is on.
    var rowHolds: Holds? { get { self[RowHoldsKey.self] } set { self[RowHoldsKey.self] = newValue } }
}

/// Three lines that move their row of a `HoldToMove` at a touch.
struct RowGrip: View {
    @Environment(\.rowHolds) private var holds
    @Environment(\.look) private var look

    var body: some View {
        if let holds {
            GripLines().foregroundStyle(look.soft).frame(width: 40, height: 44).contentShape(Rectangle()).gesture(holds).accessibilityLabel(Say.reorder)
        }
    }
}

struct GripLines: View {
    var body: some View { VStack(spacing: 2.5) { ForEach(0..<3, id: \.self) { _ in Capsule().frame(width: 14, height: 1.5) } } }
}
