import SwiftUI

/// A seal paid for, or the next one's place.
struct SupportSeal: Equatable {
    let season: Int, tilt: Double, accent: UInt32
    init(_ d: [String: Any]) {
        season = d["season"] as? Int ?? 0
        tilt = (d["tilt"] as? NSNumber)?.doubleValue ?? 0
        accent = (d["accent"] as? NSNumber)?.uint32Value ?? 0
    }
}

/// A seal: a chop's body in its season's accent with a thin border and the season's kanji cut out of it, or
/// (`accent` nil) its empty place, uncolored.
struct SealFace: View {
    let season: Int
    var accent: UInt32?
    let side: CGFloat
    @Environment(\.look) private var look

    static func kanji(_ season: Int) -> [GlyphPart] { [Iconoir.spring, Iconoir.summer, Iconoir.autumn, Iconoir.winter][safe: season] ?? Iconoir.spring }

    var body: some View {
        let glyph = SealFace.kanji(season), u = side / 24
        Canvas { c, size in
            let square = { (inset: CGFloat, round: CGFloat) in Path(roundedRect: CGRect(origin: .zero, size: size).insetBy(dx: inset * u, dy: inset * u), cornerRadius: round * u) }
            if let accent {
                c.drawLayer { l in
                    l.fill(square(2, 3.5), with: .color(Color(argb: accent)))
                    l.blendMode = .destinationOut
                    l.stroke(square(4.05, 1.85), with: .color(.black), lineWidth: 0.6 * u)
                    l.draw(Image(uiImage: Glyph.image(glyph, side * 0.62)), in: CGRect(x: side * 0.19, y: side * 0.19, width: side * 0.62, height: side * 0.62))
                }
            } else {
                c.stroke(square(3, 3.5), with: .color(look.soft), lineWidth: 1.5 * u)
            }
        }
        .overlay { if accent == nil { Glyph(glyph, side * 0.56).foregroundStyle(look.soft.opacity(0.85)) } }
        .frame(width: side, height: side)
        .accessibilityHidden(true)
    }
}

/// A seal that came while the page was open, thanked for over the whole app and then carried to its place.
@MainActor @Observable final class SupportThanks {
    static let shared = SupportThanks()
    fileprivate(set) var seal: SupportSeal?
    /// Where its empty place in the book is, on the screen.
    @ObservationIgnored fileprivate var slot = CGRect.zero
}

/// Supporting nori: the book of seals, one for each payment, over what to give, which stands at the foot where the
/// thumb is.
struct SupportPage: View {
    @State private var page: [String: Any] = [:]
    @State private var choice: [String: Any] = [:]
    @State private var other = ""
    @State private var picking = false
    @State private var seeing = false
    /// The payment page, or the monthly payment's change, is on its way; and the months a stopped one paid for.
    @State private var starting = false
    @State private var asking = false
    @State private var thanked: Int?
    @FocusState private var typing: Bool
    @Environment(\.scenePhase) private var phase
    @Environment(\.look) private var look

    private var seals: [SupportSeal] { (page["seals"] as? [[String: Any]] ?? []).map(SupportSeal.init) }
    private var monthly: Bool { choice["monthly"] as? Bool ?? false }
    private var pick: Int { choice["pick"] as? Int ?? 0 }
    private var code: String { choice["currency"] as? String ?? "" }
    private var ends: Date? { (page["ends"] as? NSNumber).map { Date(timeIntervalSince1970: $0.doubleValue) } }

    var body: some View {
        let nori = Nori.shared, amount = choice["amount"] as? String
        VStack(alignment: .leading, spacing: 0) {
            PushedTitle(Say.supportTitle)
            Text(L("nori is and always will be free. Tips are optional and don't unlock anything.")).type(15).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.vertical, 4)
            ScrollViewReader { reader in
                ScrollView { book.padding(.top, 24).padding(.bottom, Space.section) }
                    .scrollBounceBehavior(.basedOnSize)
                    .mask { VStack(spacing: 0) { LinearGradient(colors: [.clear, .black], startPoint: .top, endPoint: .bottom).frame(height: 18); Color.black; LinearGradient(colors: [.black, .clear], startPoint: .top, endPoint: .bottom).frame(height: 24) } }
                    .onChange(of: seals.count) { withAnimation(Theme.shared.motion) { reader.scrollTo(seals.count - 1, anchor: .center) } }
            }
            .frame(maxHeight: .infinity)
            if page["running"] as? Bool == true || ends != nil {
                Group { GroupRow(Say.supportMonthly, value: ends.map { Say.supportEnds($0.formatted(.dateTime.day().month(.abbreviated))) } ?? L("On"), glyph: Iconoir.calendar, arrow: true) { typing = false; seeing = true } }
            }
            Group {
                amounts
                SwitchRow(title: Say.supportEveryMonth, on: monthly) { choose(monthly: $0) }
                GroupRow(Say.supportCurrency, value: currencies.first { $0["code"] == code }.map { $0["name"] ?? code } ?? code, arrow: true) { typing = false; picking = true }
            }
            Pill(title: amount.map { Say.supportGive($0, monthly: monthly) } ?? L("Choose an amount"), wide: true) {
                (typing, starting) = (false, true)
                let zone = TimeZone.current
                nori_ios_support_give(code, monthly ? 1 : 0, Int32(pick), other, Int64(Date().timeIntervalSince1970), Int32(zone.secondsFromGMT() / 60), zone.identifier)
            }
            .disabled(amount == nil || starting).padding(.horizontal, 16).padding(.vertical, 12)
        }
        .background(look.paper.ignoresSafeArea().onTapGesture { typing = false })
        .toolbar(.hidden, for: .navigationBar)
        .onAppear { read(); nori_ios_support_refresh() }
        .onDisappear { nori_ios_support_left() }
        .onChange(of: phase) { if phase == .active { nori_ios_support_refresh() } else if phase == .background { nori_ios_support_left() } }
        .onChange(of: other) { choose() }
        .onChange(of: nori.support.count) {
            (starting, asking) = (false, false)
            switch nori.support.flag {
            case NORI_SUPPORT_GIVEN, NORI_SUPPORT_PAGE: if let u = URL(string: nori.support.text) { UIApplication.shared.open(u) }
            case NORI_SUPPORT_REFRESHED: read()
            case NORI_SUPPORT_MONTHLY:
                withAnimation(Theme.shared.motion) { thanked = nori.support.index > 0 ? nori.support.index : nil }
                read()
            default: nori.say(nori.support.index == 1 ? L("Your monthly support is in another currency") : nori.support.text.isEmpty ? L("The support service didn't answer") : nori.support.text)
            }
        }
        .sheet(isPresented: $picking) { currencySheet.environment(\.look, look) }
        .sheet(isPresented: $seeing) { monthlySheet.environment(\.look, look) }
    }

    /// The seals, oldest first, five to a row, and after them the next one's place.
    private var book: some View {
        let seals = seals, coming = SupportThanks.shared.seal != nil
        return LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 14), count: 5), spacing: 14) {
            ForEach(0..<(seals.count + (coming ? 0 : 1)), id: \.self) { i in
                GeometryReader { g in
                    // While it is thanked for, a seal still has its empty place, which it is carried to.
                    if let s = seals[safe: i], !(coming && i == seals.count - 1) { SealFace(season: s.season, accent: s.accent, side: g.size.width).rotationEffect(.degrees(s.tilt)) } else {
                        SealFace(season: seals[safe: i]?.season ?? page["next"] as? Int ?? 0, side: g.size.width)
                            .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { SupportThanks.shared.slot = $0 }
                    }
                }
                .aspectRatio(1, contentMode: .fit)
                .id(i)
            }
        }
        .padding(.horizontal, Space.gutter)
    }

    /// The amounts offered and Other as one row; Other opens what is typed under them, with the limit beside it.
    private var amounts: some View {
        let offered = choice["offered"] as? [String] ?? [], least = choice["least"] as? String ?? "", most = choice["most"] as? String ?? ""
        return VStack(alignment: .leading, spacing: 0) {
            Text(Say.supportAmount).type(16).padding(.bottom, 10)
            Choices(all: Array(offered.indices) + [-1], words: { $0 < 0 ? L("Other") : offered[safe: $0] ?? "" }, on: { $0 == pick }) { i in choose(pick: i); typing = i < 0 }
            if pick == -1 {
                Hairline().padding(.top, 12)
                HStack(spacing: 12) {
                    TextField("", text: $other, prompt: Text("0").foregroundStyle(look.soft.opacity(0.5))).type(28, .semibold).keyboardType(.decimalPad).focused($typing).accessibilityLabel(Say.supportAmount)
                    if !least.isEmpty || !most.isEmpty { Text(least.isEmpty ? Say.supportMost(most) : Say.supportLeast(least)).type(13).foregroundStyle(look.soft).lineLimit(1).transition(.opacity) }
                }
                .frame(minHeight: 60)
            }
        }
        .foregroundStyle(look.text)
        .padding(.horizontal, Space.groupInset).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
        .animation(Theme.shared.motion, value: pick)
    }

    private var currencies: [[String: String]] { page["currencies"] as? [[String: String]] ?? [] }

    private var currencySheet: some View {
        SheetPage(title: Say.supportCurrency) {
            Group { ForEach(currencies.indices, id: \.self) { i in
                let c = currencies[i], own = c["code"] ?? ""
                GroupRow(title: c["name"] ?? own, value: own, action: { choose(currency: own); picking = false }) { if own == code { Glyph(Iconoir.check, 18).foregroundStyle(look.soft).padding(.leading, 10) } }
            } }
        }
    }

    /// The monthly payment: what it is doing, its card and receipts, and stopping it or keeping it going.
    private var monthlySheet: some View {
        SheetPage {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 12) {
                    Glyph(Iconoir.calendar, 22).frame(width: 44, height: 44).background(look[.pillPlate], in: RoundedRectangle(cornerRadius: 18, style: .continuous))
                    VStack(alignment: .leading, spacing: 0) {
                        Text(Say.supportMonthly).type(16, .semibold)
                        Text(ends.map { Say.supportEnds($0.formatted(.dateTime.day().month(.wide))) } ?? Say.supportEveryMonth).type(15).foregroundStyle(look.soft)
                    }
                }
                .padding(.horizontal, 4).padding(.bottom, 8)
                if let thanked, ends != nil { Text(Say.supportThanksMonths(thanked)).type(16).padding(.horizontal, 4).padding(.bottom, 6) }
                Pill(title: L("Card and receipts"), glyph: Iconoir.creditCard, filled: false, wide: true) { nori_ios_support_manage() }
                if ends == nil {
                    Button { asking = true; nori_ios_support_monthly(1) } label: {
                        let rose = Color(argb: (page["stop"] as? NSNumber)?.uint32Value ?? 0xFFCC4466)
                        HStack(spacing: 8) { Glyph(Iconoir.prohibition, 18); Text(L("Stop")).type(16, .semibold, most: 24) }.foregroundStyle(rose).frame(maxWidth: .infinity, minHeight: 46).background(rose.opacity(0.12), in: Capsule())
                    }
                    .buttonStyle(Pressed()).disabled(asking).opacity(asking ? 0.38 : 1)
                } else { Pill(title: L("Keep going"), glyph: Iconoir.refresh, filled: false, wide: true) { asking = true; nori_ios_support_monthly(0) }.disabled(asking) }
            }
            .foregroundStyle(look.text)
            .padding(.horizontal, 16)
        }
    }

    private func read() {
        let zone = TimeZone.current, had = page["seals"] == nil ? nil : seals.count
        page = takenValue(nori_ios_support(Int64(Date().timeIntervalSince1970), Int32(zone.secondsFromGMT() / 60), zone.identifier, Theme.shared.dark ? 1 : 0, Locale.current.region?.identifier ?? "")) as? [String: Any] ?? [:]
        if choice.isEmpty { choice = page["first"] as? [String: Any] ?? [:] }
        // The newest, when several come at once.
        if let had, seals.count > had { SupportThanks.shared.seal = seals.last }
    }

    private func choose(currency: String? = nil, monthly: Bool? = nil, pick: Int? = nil) {
        choice = takenValue(nori_ios_support_choice(currency ?? code, monthly ?? self.monthly ? 1 : 0, Int32(pick ?? self.pick), other)) as? [String: Any] ?? choice
    }
}

/// The thanks for a seal, over the whole app: the page under a veil of its paper, the seal pressed down in the middle
/// as a stamp is, "Thank you" under it, then the seal carried to its empty place in the book and pressed there. A
/// touch ends it at once; with less motion it is the thanks alone, still.
struct ThanksOverlay: View {
    var body: some View { if let seal = SupportThanks.shared.seal { Thanks(seal: seal).id(seal.tilt) } }

    private struct Thanks: View {
        let seal: SupportSeal
        @State private var veil = 0.0
        @State private var words = 0.0
        @State private var dropped = false
        @State private var pressed = false
        @State private var carried = CGSize.zero
        @State private var turn = 0.0
        @State private var size = 1.0
        @State private var landed = false

        private static let side: CGFloat = 168

        var body: some View {
            let look = Theme.shared.look
            GeometryReader { g in
                ZStack {
                    look.paper.opacity(0.92 * veil)
                    VStack(spacing: 0) {
                        SealFace(season: seal.season, accent: seal.accent, side: Thanks.side)
                            .background { RoundedRectangle(cornerRadius: 3.5 / 24 * Thanks.side, style: .circular).fill(look.paper).padding(Thanks.side / 12) }
                            // Pressed, it is a little wider and flatter for a moment.
                            .scaleEffect(x: pressed ? 1.05 : 1, y: pressed ? 0.95 : 1)
                            .scaleEffect(dropped ? size : 1.6).offset(y: dropped ? 0 : -32).opacity(dropped ? 1 : 0)
                            .rotationEffect(.degrees(turn)).offset(carried)
                        Text(Say.supportThanks).type(31, .bold, .title, most: 44, leading: 1.16).tracking(-0.3).foregroundStyle(look.text).opacity(words).offset(y: (1 - words) * 10)
                    }
                    .offset(y: Thanks.side / 8)
                }
                .contentShape(Rectangle())
                .onTapGesture { end() }
                .task { await play(CGPoint(x: g.size.width / 2, y: g.size.height / 2)) }
            }
            .ignoresSafeArea()
            .accessibilityElement().accessibilityLabel(Say.supportThanks)
        }

        private func end() { SupportThanks.shared.seal = nil }

        private func rest(_ ms: Int) async { try? await Task.sleep(for: .milliseconds(ms)) }

        private func play(_ middle: CGPoint) async {
            guard Theme.shared.moves else {
                (veil, dropped, words) = (1, true, 1)
                Haptics.done()
                await rest(1800)
                return end()
            }
            withAnimation(.timingCurve(0, 0, 0.2, 1, duration: 0.32)) { veil = 1 }
            withAnimation(.timingCurve(0.55, 0, 0.9, 0.45, duration: 0.44).delay(0.12)) { dropped = true }
            await rest(560)
            Haptics.done()
            withAnimation(.linear(duration: 0.08)) { pressed = true } completion: { withAnimation(.linear(duration: 0.14)) { pressed = false } }
            withAnimation(.timingCurve(0, 0, 0.2, 1, duration: 0.42).delay(0.14)) { words = 1 }
            await rest(1860)
            let slot = SupportThanks.shared.slot
            guard slot.width > 0, !Task.isCancelled else { return end() }
            // The seal stands half the words' height over the middle.
            let from = CGPoint(x: middle.x, y: middle.y - 6), to = CGSize(width: slot.midX - from.x, height: slot.midY - from.y), small = slot.width / Thanks.side
            withAnimation(.timingCurve(0.4, 0, 1, 1, duration: 0.22)) { words = 0 }
            withAnimation(.timingCurve(0.4, 0, 0.2, 1, duration: 0.64).delay(0.18)) { veil = 0 }
            withAnimation(.timingCurve(0.45, 0, 0.55, 1, duration: 0.41)) { (carried, turn, size) = (CGSize(width: to.width * 0.35, height: to.height * 0.35 - 36), seal.tilt / 2, (1 + small) / 2 + 0.06) }
            await rest(410)
            withAnimation(.timingCurve(0.45, 0, 0.25, 1, duration: 0.37)) { (carried, turn, size) = (to, seal.tilt, small) }
            await rest(374)
            Haptics.tap()
            withAnimation(.linear(duration: 0.09)) { pressed = true } completion: { withAnimation(.linear(duration: 0.1)) { pressed = false } }
            await rest(230)
            end()
        }
    }
}
