import SwiftUI

/// The equalizer: its curve to drag, graphic or parametric, presets, and the chosen band's kind and width.
/// While it shows, the output runs its short buffer so a change is heard at once.
struct EqualizerPage: View {
    @State private var eq: [String: Any] = [:]
    @State private var chosen = -1
    @State private var held = -1
    /// Where the held point stood from the finger that took it, across as it was, and whether it has moved since.
    @State private var grabbed = (by: CGSize.zero, at: CGPoint.zero, x: 0.0, moved: false)
    @State private var profiles = false
    @State private var pasting = false
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    @State private var finding = false
    private var on: Bool { eq["on"] as? Bool ?? false }
    private var graphic: Bool { eq["graphic"] as? Bool ?? true }
    private var bands: [[String: Any]] { eq["bands"] as? [[String: Any]] ?? [] }
    private var points: [[String: Any]] { eq["points"] as? [[String: Any]] ?? [] }
    /// How far the curve is drawn, and how far a band goes.
    private var reach: Double { (eq["reach"] as? NSNumber)?.doubleValue ?? 15 }
    private var gains: ClosedRange<Double> { span("gains", -12...12) }
    private func span(_ name: String, _ usual: ClosedRange<Double>) -> ClosedRange<Double> {
        let v = (eq[name] as? [NSNumber] ?? []).map(\.doubleValue)
        return v.count == 2 && v[0] < v[1] ? v[0]...v[1] : usual
    }

    var body: some View {
        SettingsScroll {
            PushedTitle(text: Say.equalizer) { Toggle(Say.equalizer, isOn: Binding(get: { on }, set: { Setting.set("eq", $0 ? "true" : "false"); read() })).toggleStyle(NoriToggle(bare: true)).padding(.trailing, Space.gutter - Space.tight) }
            Group { GroupRow(L("Profiles"), glyph: Iconoir.musicNote, arrow: true) { profiles = true } }.padding(.top, -6).padding(.bottom, 8)
            if eq["bypassed"] as? Bool == true {
                Text(L("No processing on this output, so nothing here changes the sound. Give the device another sound under Devices below, or turn it off in Settings, under Sound."))
                    .type(15).foregroundStyle(Color.wrong).padding(12).frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color.wrong.opacity(0.12), in: RoundedRectangle(cornerRadius: Radius.card, style: .continuous)).padding(.horizontal, Space.gutter).padding(.bottom, 8)
            }
            HStack(spacing: 0) {
                Strip(all: [true, false], now: graphic, words: { $0 ? Say.graphic : Say.parametric }) { mode($0 ? "GRAPHIC" : "PARAMETRIC") }.frame(maxWidth: .infinity, alignment: .leading)
                Button(L("Reset"), action: reset).type(14, .semibold, most: 21).foregroundStyle(look.text).buttonStyle(Pressed()).padding(.trailing, Space.gutter)
            }
            // In line with what stands in the cards.
            .padding(.horizontal, 9)
            if graphic {
                HStack(spacing: 0) {
                    ForEach(layouts, id: \.self) { n in
                        Chip(title: LF("%1$d bands", n), on: n == eq["layout"] as? Int, side: 0) { Setting.set("eqLayout", "\(n)"); chosen = -1; read() }
                        if n != layouts.last { Spacer(minLength: 4) }
                    }
                }
                .padding(.horizontal, Space.gutter + 10)
            }
            HStack(spacing: 6) {
                Menu {
                    ForEach(Array(presets.enumerated()), id: \.offset) { i, code in
                        Button { _ = nori_ios_preset(UInt32(i)); chosen = -1; read() } label: { if i == eq["preset"] as? Int { Label(Say.preset(code), systemImage: "checkmark") } else { Text(Say.preset(code)) } }
                    }
                } label: {
                    HStack(spacing: 6) {
                        Text(Say.presets).type(15, most: 20).foregroundStyle(look.soft)
                        Spacer(minLength: 0)
                        Text((eq["preset"] as? Int).flatMap { presets[safe: $0] }.map(Say.preset) ?? L("Custom")).type(14, .semibold, most: 20).lineLimit(1).foregroundStyle(look.text)
                        Glyph(Iconoir.navArrowDown, 18).foregroundStyle(look.text)
                    }
                    .padding(.horizontal, 12).frame(minHeight: 44).background(look.raised, in: RoundedRectangle(cornerRadius: Radius.card, style: .continuous))
                }
                Button { finding = true } label: { Glyph(Iconoir.headset, 22).foregroundStyle(look.text).frame(width: 44, height: 44).background(look.raised, in: RoundedRectangle(cornerRadius: Radius.card, style: .continuous)) }
                    .buttonStyle(Pressed()).accessibilityLabel(Say.headphonePresets)
                Button { pasting = true } label: { Glyph(Iconoir.copy, 22).foregroundStyle(look.text).frame(width: 44, height: 44).background(look.raised, in: RoundedRectangle(cornerRadius: Radius.card, style: .continuous)) }
                    .buttonStyle(Pressed()).accessibilityLabel(L("Paste a preset"))
            }
            .padding(.horizontal, 16).padding(.top, 6)
            // The editor on one plate: the curve, and the chosen band's controls or a hint under it.
            Group {
                curve
                if let b = bands[safe: chosen] { if graphic { slider(b).frame(minHeight: 100) } else { band(b).id(chosen) } } else {
                    HStack(spacing: 0) {
                        Text(graphic ? L("Drag a band, or tap it to set it exactly") : bands.isEmpty ? L("Tap the curve to add a band") : L("Tap a band to edit it, or the curve to add one")).type(13).foregroundStyle(look.soft)
                            .frame(maxWidth: .infinity, alignment: .leading).padding(.leading, Space.groupInset).padding(.vertical, 8)
                        // For VoiceOver and keyboards, which can't tap the curve.
                        if !graphic { WordButton(title: L("Add band"), action: add).disabled(!on) }
                    }
                    .frame(minHeight: graphic ? 100 : 0)
                }
            }
            if let far = (eq["follow"] as? NSNumber)?.doubleValue {
                Text(LF(far <= 1.5 ? "Follows the headphone's correction within %1$@ dB." : bands.count < 31 ? "Follows the headphone's correction within %1$@ dB. Parametric or 31 bands follow it more closely." : "Follows the headphone's correction within %1$@ dB. Parametric follows it more closely.", String(format: "%.1f", far)))
                    .type(13).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.top, 8)
            }
            Group(title: Say.output) {
                let auto = eq["autoPreamp"] as? Bool ?? true, now = level("preamp")
                VStack(spacing: 0) {
                    GroupRow(title: L("Auto pre-amp"), value: LF("%1$@ dB", String(format: "%+.1f", (now.at * 10).rounded() / 10 + 0)), action: { automatic(!auto) }) { Toggle("", isOn: Binding(get: { auto }, set: automatic)).toggleStyle(NoriToggle(bare: true)).padding(.leading, 12).accessibilityLabel(L("Auto pre-amp")) }
                    if !auto { NoriSlider(value: now.at, range: now.range) { put("eqPreampDb", $0) }.padding(.horizontal, Space.groupInset).padding(.bottom, 6).disabled(!on) }
                }
            }
            Group {
                let side = level("balance"), ceiling = level("ceiling"), limits = eq["limiter"] as? Bool ?? false
                VStack(spacing: 0) {
                    GroupRow(L("Balance"), value: abs(side.at) < 0.005 ? L("center") : LF(side.at < 0 ? "L %1$@%%" : "R %1$@%%", String(format: "%.0f", abs(side.at) * 100)))
                    NoriSlider(value: side.at, range: side.range, centered: true) { put("balance", abs($0) < 0.03 ? 0 : $0) }.padding(.horizontal, Space.groupInset).padding(.bottom, 6)
                }
                SwitchRow(title: L("Mono"), detail: L("Both channels summed, for one-earbud listening"), on: eq["mono"] as? Bool ?? false) { Setting.set("mono", $0 ? "true" : "false"); read() }
                SwitchRow(title: L("Limiter"), detail: L("Prevents clipping. Adds 5 ms of delay."), on: limits) { Setting.set("limiter", $0 ? "true" : "false"); withAnimation(Theme.shared.motion) { read() } }
                if limits {
                    VStack(spacing: 0) {
                        GroupRow(title: LF("Ceiling %1$@ dB", String(format: "%.1f", ceiling.at)), indent: true) {
                            Metered(compressor: false) { db in Text(db > 0.05 ? LF("−%1$@ dB", String(format: "%.1f", db)) : L("not clipping")).type(12, .medium, .digits).foregroundStyle(db > 0.05 ? look.text : look.soft) }
                        }
                        NoriSlider(value: ceiling.at, range: ceiling.range) { put("limiterThresholdDb", $0) }.padding(.horizontal, Space.groupInset).padding(.leading, 8).padding(.bottom, 6)
                    }
                }
            }
            SoundDevices()
        }
        .sheet(isPresented: $profiles) { SoundProfiles(applied: { chosen = -1; read() }) }
        .sheet(isPresented: $pasting) { PastePreset { chosen = -1; read() } }
        .sheet(isPresented: $finding, onDismiss: { chosen = -1; read() }) { HeadphonePresets() }
        .onAppear { nori_ios_sound_page(0, 1); read() }
        .onDisappear { nori_ios_sound_page(0, 0) }
        .onChange(of: Nori.shared.changes.settings) { read() }
    }

    private var presets: [Int] { takenJSON(nori_ios_presets()) as? [Int] ?? [] }
    private var layouts: [Int] { eq["layouts"] as? [Int] ?? [] }

    private func level(_ name: String) -> (at: Double, range: ClosedRange<Double>) {
        let v = (eq[name] as? [NSNumber] ?? []).map(\.doubleValue)
        return v.count == 3 && v[1] < v[2] ? (v[0], v[1]...v[2]) : (0, 0...1)
    }

    private func put(_ name: String, _ v: Double) {
        _ = nori_ios_set(name, String(format: "%.3f", v))
        read()
    }

    private func automatic(_ on: Bool) {
        _ = Ask.eqAutoPreamp(on).send()
        withAnimation(Theme.shared.motion) { read() }
    }

    /// Asked first when it would throw away bands or a pre-amp set by hand.
    private func reset() {
        let shaped = eq["autoPreamp"] as? Bool == false || (graphic ? bands.contains { ($0["gain"] as? NSNumber)?.doubleValue ?? 0 != 0 } : !bands.isEmpty)
        let go = { _ = Ask.eqReset.send(); chosen = -1; withAnimation(Theme.shared.motion) { read() } }
        guard shaped else { return go() }
        Nori.shared.question = Question(title: graphic ? L("Reset the graphic equalizer?") : L("Reset the parametric equalizer?"),
                                        text: graphic ? L("Every band goes back to 0 dB, and the pre-amp to automatic.") : L("Every band is removed, and the pre-amp goes back to automatic."),
                                        yes: L("Reset"), no: Say.cancel, destructive: true, accepted: go)
    }

    /// The chosen graphic band, by half a dB or along a slider, with the ones beside it an arrow away.
    private func slider(_ b: [String: Any]) -> some View {
        let gain = (b["gain"] as? NSNumber)?.doubleValue ?? 0, x = (points[safe: chosen]?["x"] as? NSNumber)?.doubleValue ?? 0
        return VStack(spacing: 0) {
            header(named(b)) { EmptyView() }
            HStack(spacing: 0) {
                GlyphButton(glyph: Iconoir.minusCircle, label: L("Lower by half a dB"), size: 22) { set(chosen, x: x, db: gain - 0.5) }.disabled(gain <= gains.lowerBound).opacity(gain <= gains.lowerBound ? 0.38 : 1)
                NoriSlider(value: gain, range: gains, step: 0.5, centered: true) { set(chosen, x: x, db: $0) }
                GlyphButton(glyph: Iconoir.plusCircle, label: L("Raise by half a dB"), size: 22) { set(chosen, x: x, db: gain + 0.5) }.disabled(gain >= gains.upperBound).opacity(gain >= gains.upperBound ? 0.38 : 1)
                number(L("Gain"), b["value"] as? String ?? "", "dB", "gain").id(chosen)
            }
            .padding(.leading, 4).padding(.trailing, Space.groupInset).padding(.bottom, 6)
        }
        .disabled(!on)
    }

    /// A band's name between steps to the one before and after: those too close to tell apart are reached this way.
    private func header(_ name: String, @ViewBuilder _ end: () -> some View) -> some View {
        HStack(spacing: 0) {
            GlyphButton(glyph: Iconoir.navArrowLeft, label: Say.previous, size: 20) { chosen -= 1 }.disabled(chosen <= 0).opacity(chosen <= 0 ? 0.3 : 1)
            Text(name).type(16, .semibold, most: 22).frame(minWidth: 44)
            GlyphButton(glyph: Iconoir.navArrowRight, label: Say.next, size: 20) { chosen += 1 }.disabled(chosen >= bands.count - 1).opacity(chosen >= bands.count - 1 ? 0.3 : 1)
            Spacer()
            end()
        }
        .padding(.leading, 4).padding(.trailing, 4)
    }

    /// A band's name: its frequency, and a mark for the side or the kind it is.
    private func named(_ b: [String: Any]) -> String {
        let hz = LF("%1$@ Hz", b["title"] as? String ?? "")
        switch b["mark"] as? Int ?? 0 {
        case 1: return LF("%1$@ L", hz)
        case 2: return LF("%1$@ R", hz)
        case 3: return hz + " ↙"
        case 4: return hz + " ↗"
        case 5: return hz + " ∿"
        default: return hz
        }
    }

    /// A number to type, read by the core; words it can't read leave the value as it was.
    private func number(_ name: String, _ shown: String, _ unit: String, _ field: String) -> some View {
        let i = chosen
        return NumberField(name: name, shown: shown, unit: unit) { _ = Ask.eqTyped(i, field, $0).send(); read() }
    }

    /// A flat band at 1 kHz, chosen at once.
    private func add() {
        let x = (eq["marks"] as? [[String: Any]] ?? [])[safe: 1].flatMap { ($0["x"] as? NSNumber)?.floatValue } ?? 0.566
        if nori_ios_eq_band(0, x, 0) == 1 { read(); chosen = points.count - 1 }
    }

    private func read() { eq = takenJSON(nori_ios_equalizer()) as? [String: Any] ?? [:] }

    private func mode(_ m: String) {
        Setting.set("eqMode", m)
        chosen = -1
        read()
    }

    private var curve: some View {
        GeometryReader { g in
            // The frequencies stand under the plot.
            let plot = CGRect(x: 14, y: 12, width: g.size.width - 28, height: g.size.height - 40)
            Canvas { ctx, _ in draw(ctx, plot) }
                .contentShape(Rectangle())
                // Away from every point: a still tap there is a new band, a drag is the page's scroll.
                .gesture(SpatialTapGesture().onEnded { t in
                    guard !graphic, t.location.y < plot.maxY else { return }
                    let (x, db) = level(at: t.location, plot)
                    if nori_ios_eq_band(0, Float(x), Float(db)) == 1 { Haptics.tap(); read(); chosen = points.count - 1 }
                }, isEnabled: on)
                .gesture(PointHold(near: { on && nearest($0, plot) != nil }, moved: { held(at: $0, plot) }, ended: { tapped in
                    if tapped { if graphic, chosen == held { chosen = -1 } else { chosen = held } }
                    held = -1
                }, slid: { grabbed.moved }))
        }
        .frame(height: 216)
        .accessibilityElement(children: .contain)
        .accessibilityChildren {
            // Each band as a slider for VoiceOver, the curve being drawn.
            ForEach(bands.indices, id: \.self) { i in
                Slider(value: Binding(get: { (bands[safe: i]?["gain"] as? NSNumber)?.doubleValue ?? 0 }, set: { set(i, x: points[safe: i]?["x"] as? Double ?? 0, db: $0) }), in: gains, step: 1).accessibilityLabel(named(bands[i]))
            }
        }
    }

    private func y(_ db: Double, _ plot: CGRect) -> CGFloat { plot.midY - CGFloat(min(max(db, -reach), reach) / reach) * plot.height / 2 }

    private func trace(_ samples: [Double], _ plot: CGRect, closed: Bool) -> Path {
        Path { p in
            guard samples.count > 1 else { return }
            p.addLines(samples.enumerated().map { CGPoint(x: plot.minX + CGFloat($0) / CGFloat(samples.count - 1) * plot.width, y: y($1, plot)) })
            if closed { p.addLine(to: CGPoint(x: plot.maxX, y: plot.midY)); p.addLine(to: CGPoint(x: plot.minX, y: plot.midY)); p.closeSubpath() }
        }
    }

    private func draw(_ ctx: GraphicsContext, _ plot: CGRect) {
        let ink = on ? look.text : look.soft, grid = ink.opacity(0.08), at = held >= 0 ? held : chosen
        let line = { (from: CGPoint, to: CGPoint) in Path { $0.move(to: from); $0.addLine(to: to) } }
        for db in [-12.0, -6, 6, 12] { ctx.stroke(line(CGPoint(x: plot.minX, y: y(db, plot)), CGPoint(x: plot.maxX, y: y(db, plot))), with: .color(grid), lineWidth: 0.5) }
        ctx.stroke(line(CGPoint(x: plot.minX, y: plot.midY), CGPoint(x: plot.maxX, y: plot.midY)), with: .color(ink.opacity(0.2)), lineWidth: 0.5)
        let small = { (words: String) in Text(words).font(Font(Fonts.digits(10))).foregroundStyle(look.soft) }
        for m in eq["marks"] as? [[String: Any]] ?? [] {
            let x = plot.minX + CGFloat((m["x"] as? NSNumber)?.doubleValue ?? 0) * plot.width
            ctx.stroke(line(CGPoint(x: x, y: plot.minY), CGPoint(x: x, y: plot.maxY)), with: .color(grid), lineWidth: 0.5)
            ctx.draw(small(m["label"] as? String ?? ""), at: CGPoint(x: x, y: plot.maxY + 16), anchor: .bottom)
        }
        for db in [12.0, -12] { ctx.draw(small(String(format: "%+.0f", db)), at: CGPoint(x: plot.minX + 1, y: y(db, plot) - 1), anchor: .bottomLeading) }
        let each = on ? (eq["each"] as? [[NSNumber]] ?? []).map { $0.map(\.doubleValue) } : []
        for (i, shape) in each.enumerated() where i != at { ctx.stroke(trace(shape, plot, closed: false), with: .color(ink.opacity(0.22)), style: StrokeStyle(lineWidth: 1, lineCap: .round, lineJoin: .round)) }
        if let own = each[safe: at] { ctx.fill(trace(own, plot, closed: true), with: .color(look.lit.opacity(0.2))) }
        let faint = (eq["faint"] as? [NSNumber] ?? []).map(\.doubleValue)
        ctx.stroke(trace(faint, plot, closed: false), with: .color(ink.opacity(0.35)), style: StrokeStyle(lineWidth: 1.5, lineCap: .round, lineJoin: .round))
        let all = (eq["curve"] as? [NSNumber] ?? []).map(\.doubleValue)
        ctx.fill(trace(all, plot, closed: true), with: .color(ink.opacity(0.07)))
        ctx.stroke(trace(all, plot, closed: false), with: .color(ink), style: StrokeStyle(lineWidth: 2, lineCap: .round, lineJoin: .round))
        let dot = { (c: CGPoint, r: CGFloat, color: Color) in ctx.fill(Path(ellipseIn: CGRect(x: c.x - r, y: c.y - r, width: r * 2, height: r * 2)), with: .color(color)) }
        let place = { (p: [String: Any]) in CGPoint(x: plot.minX + CGFloat((p["x"] as? NSNumber)?.doubleValue ?? 0) * plot.width, y: y((p["db"] as? NSNumber)?.doubleValue ?? 0, plot)) }
        let r: CGFloat = points.count > 16 ? 3.5 : 5
        for (i, p) in points.enumerated() where i != held {
            dot(place(p), r + 1.5, look.raised)
            dot(place(p), r, on && i == chosen ? look.lit : ink)
        }
        // The band under the finger, with what it is and how far it is moved over it.
        guard let p = points[safe: held], let b = bands[safe: held] else { return }
        let c = place(p)
        ctx.stroke(line(CGPoint(x: c.x, y: plot.minY), CGPoint(x: c.x, y: plot.maxY)), with: .color(look.lit.opacity(0.5)), lineWidth: 1)
        dot(c, 9, look.raised)
        dot(c, 7.5, look.lit)
        let words = ctx.resolve(Text("\(named(b))  \(b["value"] as? String ?? "") dB").font(Font(Fonts.digits(12, .semibold))).foregroundStyle(look.raised))
        let s = words.measure(in: plot.size), w = s.width + 16, bubble = CGRect(x: min(max(c.x - w / 2, plot.minX), plot.maxX - w), y: plot.minY - 8, width: w, height: s.height + 8)
        ctx.fill(Path(roundedRect: bubble, cornerRadius: bubble.height / 2), with: .color(look.lit))
        ctx.draw(words, at: CGPoint(x: bubble.midX, y: bubble.midY), anchor: .center)
    }

    /// The point a finger takes: the nearest across for the graphic bands, which stand closer than a finger, but only
    /// near its height, so a swipe elsewhere on the curve still scrolls the page.
    private func nearest(_ at: CGPoint, _ plot: CGRect) -> Int? {
        let off = points.map { p in CGSize(width: plot.minX + CGFloat((p["x"] as? NSNumber)?.doubleValue ?? 0) * plot.width - at.x, height: y((p["db"] as? NSNumber)?.doubleValue ?? 0, plot) - at.y) }
        guard let i = off.indices.min(by: { graphic ? abs(off[$0].width) < abs(off[$1].width) : hypot(off[$0].width, off[$0].height) < hypot(off[$1].width, off[$1].height) }) else { return nil }
        return (graphic ? abs(off[i].height) : hypot(off[i].width, off[i].height)) < 40 ? i : nil
    }

    private func level(at p: CGPoint, _ plot: CGRect) -> (x: Double, db: Double) {
        let db = Double((plot.midY - p.y) / (plot.height / 2)) * reach
        return (Double(min(max((p.x - plot.minX) / plot.width, 0), 1)), min(max((db * 2).rounded() / 2, gains.lowerBound), gains.upperBound))
    }

    private func held(at p: CGPoint, _ plot: CGRect) {
        if held < 0 {
            guard let i = nearest(p, plot) else { return }
            let x = (points[i]["x"] as? NSNumber)?.doubleValue ?? 0, db = (points[i]["db"] as? NSNumber)?.doubleValue ?? 0
            grabbed = (CGSize(width: plot.minX + CGFloat(x) * plot.width - p.x, height: y(db, plot) - p.y), p, x, false)
            held = i
            if chosen != i { Haptics.tap() }
            return
        }
        let slop: CGFloat = 8
        if !grabbed.moved { grabbed.moved = hypot(p.x - grabbed.at.x, p.y - grabbed.at.y) > slop }
        guard grabbed.moved else { return }
        chosen = held
        let (x, db) = level(at: CGPoint(x: p.x + grabbed.by.width, y: p.y + grabbed.by.height), plot)
        // A finger moving up or down wavers sideways: under the slop the band keeps its frequency.
        set(held, x: graphic || abs(p.x - grabbed.at.x) < slop ? grabbed.x : x, db: db)
    }

    private func set(_ i: Int, x: Double, db: Double, q: Double? = nil, kind: Int? = nil, side: Int? = nil) {
        let b = bands[safe: i] ?? [:]
        if nori_ios_eq_point(UInt32(i), Float(x), Float(db), Float(q ?? (b["q"] as? NSNumber)?.doubleValue ?? 1), Int32(kind ?? b["kind"] as? Int ?? 0), Int32(side ?? b["channel"] as? Int ?? 0)) == 1 { read() }
    }

    private func change(q: Double? = nil, kind: Int? = nil, side: Int? = nil) {
        set(chosen, x: (points[safe: chosen]?["x"] as? NSNumber)?.doubleValue ?? 0, db: (bands[safe: chosen]?["gain"] as? NSNumber)?.doubleValue ?? 0, q: q, kind: kind, side: side)
    }

    private func band(_ b: [String: Any]) -> some View {
        let kind = b["kind"] as? Int ?? 0, side = b["channel"] as? Int ?? 0, q = (b["q"] as? NSNumber)?.doubleValue ?? 1
        let x = (points[safe: chosen]?["x"] as? NSNumber)?.doubleValue ?? 0, gain = (b["gain"] as? NSNumber)?.doubleValue ?? 0
        return VStack(spacing: 0) {
            header(named(b)) {
                GlyphButton(glyph: Iconoir.plus, label: L("Add band"), size: 20, quiet: true, action: add)
                GlyphButton(glyph: Iconoir.trash, label: Say.removeBand, size: 20, quiet: true) { _ = nori_ios_eq_band(UInt32(chosen), -1, 0); chosen = -1; read() }
            }
            Menu { ForEach(0..<10, id: \.self) { k in Button { change(kind: k) } label: { if k == kind { Label(Say.bandKind(k), systemImage: "checkmark") } else { Text(Say.bandKind(k)) } } } } label: { GroupRow(Say.bandFilter, value: Say.bandKind(kind), arrow: true) }
            Hairline().padding(.horizontal, Space.groupInset)
            Menu { ForEach(0..<3, id: \.self) { c in Button { change(side: c) } label: { if c == side { Label(Say.bandSide(c), systemImage: "checkmark") } else { Text(Say.bandSide(c)) } } } } label: { GroupRow(Say.bandChannel, value: Say.bandSide(side), arrow: true) }
            Hairline().padding(.horizontal, Space.groupInset).padding(.bottom, 6)
            row(number(L("Frequency"), "\(b["hz"] as? Int ?? 0)", "Hz", "frequency"), L("Frequency")) { NoriSlider(value: x, range: 0...1) { set(chosen, x: $0, db: gain) } }
            if b["usesGain"] as? Bool ?? true {
                row(number(L("Gain"), b["value"] as? String ?? "", "dB", "gain"), L("Gain")) { NoriSlider(value: gain, range: gains, step: 0.5, centered: true) { set(chosen, x: x, db: $0) } }
            }
            let width = b["slope"] as? Bool == true ? L("Slope") : "Q"
            row(number(width, b["width"] as? String ?? "", "", "q"), width) { NoriSlider(value: q, range: span("widths", 0.2...8), step: 0.01) { change(q: $0) } }
        }
        .padding(.bottom, 8)
        .disabled(!on)
    }

    /// A value's name and its number over the slider for a coarse move.
    private func row(_ number: some View, _ name: String, @ViewBuilder _ slider: () -> some View) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                Text(name).type(15, most: 22).frame(maxWidth: .infinity, alignment: .leading)
                number
            }
            slider().accessibilityLabel(name)
        }
        .padding(.horizontal, Space.groupInset).padding(.vertical, 2)
    }
}

/// A band's point held from the moment it is touched, so it moves with the first pixel; anywhere else the page scrolls.
private struct PointHold: UIGestureRecognizerRepresentable {
    let near: (CGPoint) -> Bool
    let moved: (CGPoint) -> Void
    let ended: (_ tapped: Bool) -> Void
    let slid: () -> Bool

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        let space: CoordinateSpaceConverter
        var near: (CGPoint) -> Bool = { _ in false }
        init(_ space: CoordinateSpaceConverter) { self.space = space }
        func gestureRecognizer(_ g: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool { near(space.convert(globalPoint: touch.location(in: nil))) }
    }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator(converter) }

    func makeUIGestureRecognizer(context: Context) -> UILongPressGestureRecognizer {
        let g = UILongPressGestureRecognizer()
        g.minimumPressDuration = 0
        g.delegate = context.coordinator
        context.coordinator.near = near
        return g
    }

    func updateUIGestureRecognizer(_ g: UILongPressGestureRecognizer, context: Context) { context.coordinator.near = near }

    func handleUIGestureRecognizerAction(_ g: UILongPressGestureRecognizer, context: Context) {
        switch g.state {
        case .began, .changed: moved(context.converter.localLocation)
        case .ended: ended(!slid())
        case .cancelled, .failed: ended(false)
        default: break
        }
    }
}

/// A value as a number at the end of its row: a tap makes it typed, and Done or leaving it hands the words over.
private struct NumberField: View {
    let name: String, shown: String, unit: String
    let typed: (String) -> Void
    @State private var editing = false
    @State private var text = ""
    @State private var picked: TextSelection?
    @FocusState private var focused: Bool
    @ScaledMetric(relativeTo: .body) private var room: CGFloat = 76
    @Environment(\.look) private var look
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        HStack(spacing: 4) {
            SwiftUI.Group {
                if editing {
                    TextField("", text: $text, selection: $picked).keyboardType(.numbersAndPunctuation).submitLabel(.done).autocorrectionDisabled().textInputAutocapitalization(.never)
                        .focused($focused).onSubmit(done).multilineTextAlignment(.trailing)
                        .onAppear { focused = true }
                        .onChange(of: focused) { _, on in if on { picked = TextSelection(range: text.startIndex..<text.endIndex) } else { done() } }
                } else { Text(shown).lineLimit(1) }
            }
            .type(14, .regular, .digits, most: 20).foregroundStyle(enabled ? look.text : look.soft).frame(maxWidth: .infinity, alignment: .trailing)
            if !unit.isEmpty { Text(unit).type(13, most: 18).foregroundStyle(look.soft) }
        }
        .padding(.horizontal, 10).padding(.vertical, 8)
        .frame(width: 22 + room)
        .background(look.paper, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(editing ? look.lit : look.line, lineWidth: 1))
        .contentShape(Rectangle())
        .onTapGesture { if enabled, !editing { text = shown; editing = true } }
        .accessibilityElement(children: editing ? .contain : .ignore).accessibilityLabel(name).accessibilityValue(shown + " " + unit).accessibilityAddTraits(.isButton)
    }

    private func done() {
        guard editing else { return }
        editing = false
        typed(text)
    }
}

/// The outputs under the equalizer: the one playing, then the others, each with the sound it gets.
private struct SoundDevices: View {
    @State private var rows: [OutputInfo] = []
    @State private var opened: String?
    @Environment(\.look) private var look

    var body: some View {
        let now = rows.first(where: \.current), others = rows.filter { !$0.current }
        VStack(alignment: .leading, spacing: 0) {
            if let now {
                Group(title: L("Playing on")) {
                    GroupRow(now.called, detail: [Say.outputKind(port: now.port), Say.deviceSound(choice: now.choice, profile: now.profile)].compactMap { $0 }.joined(separator: " · "), glyph: now.glyph, arrow: true) { opened = now.key }
                }
            }
            Group(title: now != nil && !others.isEmpty ? L("Other devices") : Say.devices) {
                ForEach(others, id: \.key) { o in GroupRow(o.called, detail: Say.outputKind(port: o.port), value: Say.deviceSound(choice: o.choice, profile: o.profile), arrow: true) { opened = o.key } }
                SwitchRow(title: L("Apply AutoEQ automatically"), detail: L("Headphones with a known AutoEQ curve get it as soon as they connect, instead of being asked."), on: Setting.value("autoEqAuto") == "true") { Setting.set("autoEqAuto", $0 ? "true" : "false") }
            }
            if Setting.value("profilePerOutput") == "false" {
                Text(L("Devices keep their sound only while Settings, then Sound, then Remember sound per device is on.")).type(13).foregroundStyle(Color.wrong).padding(.horizontal, Space.gutter).padding(.vertical, 6)
            }
        }
        .sheet(isPresented: Binding(get: { opened != nil }, set: { if !$0 { opened = nil } }), onDismiss: { rows = OutputInfo.all() }) { if let opened { OutputSheet(output: opened) } }
        .onAppear { rows = OutputInfo.all() }
        .onChange(of: Nori.shared.changes) { withAnimation(Theme.shared.motion) { rows = OutputInfo.all() } }
    }
}

/// The sounds saved under a name: a tap makes one the sound now.
private struct SoundProfiles: View {
    let applied: () -> Void
    @State private var all: [String] = []
    @State private var naming = false
    @State private var name = ""
    @State private var failed = false
    @State private var replacing: String?
    @State private var deleting: String?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let rows = OutputInfo.all()
        SheetPage(title: L("Profiles")) {
            Group {
                if all.isEmpty { GroupRow(L("No saved profiles")) }
                ForEach(all, id: \.self) { p in
                    let used = devices(p, rows)
                    GroupRow(title: p, detail: used.isEmpty ? nil : LF("Used for %1$@", used), action: { apply(p) }) {
                        GlyphButton(glyph: Iconoir.trash, label: Say.deleteNamed(p), size: 22, quiet: true) { deleting = p }.padding(.trailing, -10)
                    }
                }
                GroupRow(L("Save current settings as a profile"), glyph: Iconoir.plus) { (name, failed) = ("", false); naming = true }
            }
        }
        .onAppear(perform: read)
        .alert(L("Save these settings"), isPresented: $naming) {
            TextField(Say.name, text: $name)
            Button(Say.cancel, role: .cancel) {}
            Button(Say.save) { all.contains(typed) ? replacing = typed : save(typed) }.disabled(typed.isEmpty)
        } message: { if failed { Text(L("Couldn’t save the sound profile.")) } }
        .alert(LF("Replace “%1$@”?", replacing ?? ""), isPresented: Binding(get: { replacing != nil }, set: { if !$0 { replacing = nil } }), presenting: replacing) { p in
            Button(Say.cancel, role: .cancel) {}
            Button(L("Replace")) { save(p) }
        } message: { p in Text(devices(p, rows).isEmpty ? "" : LF("Used for %1$@", devices(p, rows))) }
        .alert(LF("Delete “%1$@”?", deleting ?? ""), isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }), presenting: deleting) { p in
            Button(Say.cancel, role: .cancel) {}
            Button(L("Delete"), role: .destructive) { _ = Ask.soundProfileDelete(p).send(); Nori.shared.settingsChanged(); read() }
        } message: { p in Text(devices(p, rows).isEmpty ? L("This can’t be undone.") : LF("%1$@ will go back to Automatic.", devices(p, rows))) }
    }

    private var typed: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private func devices(_ p: String, _ rows: [OutputInfo]) -> String { rows.filter { $0.choice == 3 && $0.profile == p }.map(\.called).formatted(.list(type: .and).locale(Locale(identifier: Say.lang))) }
    private func read() { let now = (try? Ask.soundProfiles.send().get()) as? [String] ?? []; withAnimation(all.isEmpty ? nil : Theme.shared.motion) { all = now } }

    private func save(_ p: String) {
        // The name stays typed when it can't be kept.
        failed = false
        if case .failure = Ask.soundProfileSave(p).send() { failed = true; Task { naming = true } }
        read()
    }

    private func apply(_ p: String) {
        _ = Ask.soundProfileApply(p).send()
        Nori.shared.settingsChanged()
        applied()
        dismiss()
    }
}

/// A preset pasted as text, AutoEQ's or Equalizer APO's.
private struct PastePreset: View {
    let done: () -> Void
    @State private var text = ""
    @State private var none = false
    @FocusState private var typing: Bool
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        SheetPage(title: L("Import preset"), detail: L("Paste an AutoEQ ParametricEQ.txt or GraphicEQ.txt, or an Equalizer APO config.")) {
            VStack(alignment: .leading, spacing: 12) {
                TextField("", text: $text, prompt: Text(L("Preamp: -6.2 dB\nFilter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70")).foregroundStyle(look.soft), axis: .vertical)
                    .type(16, most: 24).lineLimit(5...10).autocorrectionDisabled().textInputAutocapitalization(.never).focused($typing).padding(Space.groupInset)
                    .contentShape(Rectangle()).onTapGesture { typing = true }
                    .background(RoundedRectangle(cornerRadius: Radius.card, style: .continuous).strokeBorder(look.line, lineWidth: 0.5))
                    .accessibilityLabel(L("Import preset"))
                if none { Text(L("No filters found in that text")).type(13).foregroundStyle(Color.wrong) }
                Pill(title: Say.importIt, wide: true) {
                    guard (try? Ask.eqImport(text).send().get()) as? Bool == true else { return none = true }
                    Nori.shared.settingsChanged()
                    done()
                    dismiss()
                }
                .disabled(text.isEmpty)
            }
            .padding(.horizontal, Space.gutter)
        }
        .onChange(of: text) { none = false }
    }
}

struct OutputInfo {
    let key: String, port: Int, name: String?, current: Bool, choice: Int, profile: String?
    init(_ d: [String: Any]) {
        (key, port, name) = (d["output"] as? String ?? "", d["port"] as? Int ?? 4, d["name"] as? String)
        (current, choice, profile) = (d["current"] as? Bool ?? false, d["choice"] as? Int ?? 0, d["profile"] as? String)
    }
    static func all() -> [OutputInfo] { ((takenJSON(nori_ios_devices()) as? [String: Any])?["rows"] as? [[String: Any]] ?? []).map(OutputInfo.init) }
    /// The device's own name, or what kind of output it is.
    var called: String { Say.outputName(port: port, name: name) }
    var glyph: [GlyphPart] { port == 0 ? Iconoir.smartphoneDevice : port == 3 ? Iconoir.bluetooth : port == 1 || port == 2 ? Iconoir.headset : Iconoir.airplay }
}

/// One output's sound: automatic, flat, untouched, a saved profile, or an AutoEQ curve, looked up here.
private struct OutputSheet: View {
    let output: String
    @State private var sheet: [String: Any] = [:]
    @State private var info: OutputInfo?
    @State private var query = ""
    @State private var found: [String: Any] = [:]
    @State private var busy = false
    @State private var failure = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let searched = !query.isEmpty && found["short"] as? Bool != true
        let curves = ((searched ? found["hits"] : sheet["curves"]) as? [[String: Any]] ?? []).map(Curve.init), count = found["count"] as? Int ?? 0
        SheetPage(title: info.map { Say.outputLabel(port: $0.port, name: $0.name) } ?? "", detail: Say.deviceIntro(kind: info.flatMap { Say.outputKind(port: $0.port) })) {
            Group {
                choice(0, Say.automatic); choice(2, Say.flat); choice(4, Say.noProcessing); choice(1, Say.leaveAsIs)
                ForEach(sheet["profiles"] as? [String] ?? [], id: \.self) { p in row(p, Say.savedProfile, on: info?.choice == 3 && info?.profile == p) { nori_ios_device_assign(output, 3, p) == 1 } }
            }
            Text(Say.autoeqCurves.uppercased()).type(11, .semibold).tracking(0.8).foregroundStyle(look.soft).padding(.horizontal, Space.gutter + 10).padding(.top, 14).padding(.bottom, 4)
            if count == 0 {
                Pill(title: Say.downloadTheList, glyph: Iconoir.download, action: update).frame(maxWidth: .infinity).padding(.vertical, 8)
            } else {
                Field(hint: Say.autoeqSearch(count), text: $query, glyph: Iconoir.search).padding(.horizontal, Space.gutter).padding(.vertical, 6)
            }
            if !curves.isEmpty { Group { ForEach(curves.indices, id: \.self) { i in GroupRow(curves[i].name, detail: Say.autoeqCaption(curves[i])) { adopt(curves[i]) } } } }
            else if searched { Text(Say.nothingMatches).type(15).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.vertical, 8) }
            if busy { LoadingDots().frame(maxWidth: .infinity).padding(12) }
            if !failure.isEmpty { Text(failure).type(13).foregroundStyle(Color.wrong).padding(.horizontal, Space.gutter).padding(.vertical, 8) }
            if sheet["forget"] as? Bool == true { Group { GroupRow(Say.forgetDevice, glyph: Iconoir.trash) { nori_ios_device_forget(output); dismiss() } } }
        }
        .disabled(busy)
        .onAppear { read(); browse() }
        .onChange(of: query) { failure = ""; browse() }
    }

    private func browse() { found = takenJSON(nori_ios_autoeq_browse(query)) as? [String: Any] ?? [:] }

    private func read() {
        info = OutputInfo.all().first { $0.key == output }
        let key = output
        off({ takenJSON(nori_ios_device_sheet(key)) as? [String: Any] ?? [:] }) { sheet = $0 }
    }

    private func choice(_ code: Int, _ title: String) -> some View {
        row(title, Say.choiceDetail(code: code, autoApply: Setting.value("autoEqAuto") == "true"), on: info?.choice == code) { nori_ios_device_assign(output, Int32(code), "") == 1 }
    }

    private func row(_ title: String, _ detail: String, on: Bool, _ set: @escaping () -> Bool) -> some View {
        GroupRow(title: title, detail: detail, action: { if set() { Haptics.tap(); dismiss() } else { read() } }) { if on { Glyph(Iconoir.check, 20) } }.accessibilityAddTraits(on ? .isSelected : [])
    }

    private func update() {
        (busy, failure) = (true, "")
        off({ takeAction(nori_ios_autoeq_update()) }) { (r: Result<Int, BridgeFailure>) in
            busy = false
            if case .failure(let e) = r { failure = Say.failure(e, during: Say.couldNotUpdateAutoEQ) }
            read()
            browse()
        }
    }

    private func adopt(_ c: Curve) {
        UIApplication.shared.window?.endEditing(true)
        (busy, failure) = (true, "")
        let key = output
        off({ c.withC { f in takeAction(nori_ios_device_adopt(key, f[0], f[1], f[2], f[3], f[4])) } }) { (r: Result<Bool, BridgeFailure>) in
            busy = false
            switch r {
            case .success(let took): if took { dismiss() } else { failure = Say.autoeqNoCurve }
            case .failure(let e): failure = Say.failure(e, during: Say.couldNotApplyCurve)
            }
        }
    }
}

/// The AutoEQ list over the page it was asked from, searched on this phone; a tap makes a curve the sound now. The
/// sheet stands still as results come and go, its field in reach.
struct HeadphonePresets: View {
    @State private var query = ""
    @State private var found: [String: Any] = [:]
    @State private var busy = false
    @State private var applied = ""
    @State private var failure = ""

    var body: some View {
        let look = Theme.shared.look, hits = (found["hits"] as? [[String: Any]] ?? []).map(Curve.init), count = found["count"] as? Int ?? 0
        SwiftUI.Group {
            if found.isEmpty || count == 0 {
                SheetPage(title: Say.headphonePresets) {
                    if !failure.isEmpty { Text(failure).type(15).foregroundStyle(Color.wrong).padding(.horizontal, Space.gutter).padding(.vertical, 8) }
                    Pill(title: Say.downloadTheList, glyph: Iconoir.download, action: update).disabled(busy).frame(maxWidth: .infinity).padding(.vertical, 8)
                    if busy { ProgressView().frame(maxWidth: .infinity) }
                }
            } else {
                VStack(alignment: .leading, spacing: 0) {
                    Capsule().fill(look.line).frame(width: 36, height: 4).padding(.vertical, 10).frame(maxWidth: .infinity)
                    Text(Say.headphonePresets).type(19, .semibold, most: 28).tracking(-0.2).foregroundStyle(look.text).padding(.horizontal, Space.gutter).padding(.top, 2).padding(.bottom, 10).accessibilityAddTraits(.isHeader)
                    HStack(spacing: 0) {
                        Field(hint: Say.autoeqSearch(count), text: $query, glyph: Iconoir.search)
                        if busy { ProgressView().frame(width: 48, height: 48) } else { GlyphButton(glyph: Iconoir.refresh, label: Say.refreshList, size: 22, side: 48, action: update) }
                    }
                    .padding(.leading, Space.gutter).padding(.trailing, Space.tight).padding(.bottom, 8)
                    ScrollView {
                        VStack(alignment: .leading, spacing: 0) {
                            if !failure.isEmpty { Text(failure).type(15).foregroundStyle(Color.wrong).padding(Space.gutter) }
                            if !applied.isEmpty { Text(applied).type(16).foregroundStyle(look.text).padding(Space.gutter) }
                            if !hits.isEmpty { Group { ForEach(hits.indices, id: \.self) { i in GroupRow(hits[i].name, detail: Say.autoeqCaption(hits[i])) { apply(hits[i]) } } }.disabled(busy) } else if found["short"] as? Bool != true {
                                Text(Say.nothingMatches).type(16).foregroundStyle(look.soft).padding(Space.gutter)
                            }
                            Text(Setting.value("eqMode") == "GRAPHIC" ? L("Curves by the AutoEQ project (jaakkopasanen/AutoEq). Tapping one sets the graphic equalizer's sliders to follow it.") : L("Curves by the AutoEQ project (jaakkopasanen/AutoEq). Tapping one replaces the equalizer's bands."))
                                .type(13).foregroundStyle(look.soft).padding(Space.gutter)
                        }
                    }
                    .scrollDismissesKeyboard(.immediately)
                }
                .presentationDetents([.fraction(0.76)])
                .presentationDragIndicator(.hidden)
                .sheetDepth()
                .presentationCornerRadius(Radius.sheet)
                .presentationBackground(look.raised)
                .environment(\.inSheet, true)
                .environment(\.colorScheme, look.dark ? .dark : .light)
                .wearing(look)
            }
        }
        .onAppear { nori_ios_sound_page(1, 1); browse() }
        .onDisappear { nori_ios_sound_page(1, 0) }
        .onChange(of: query) { applied = ""; browse() }
    }

    private func browse() { found = takenJSON(nori_ios_autoeq_browse(query)) as? [String: Any] ?? [:] }

    private func update() {
        (busy, failure) = (true, "")
        off({ takeAction(nori_ios_autoeq_update()) }) { (r: Result<Int, BridgeFailure>) in
            busy = false
            if case .failure(let e) = r { failure = Say.failure(e, during: Say.couldNotUpdateAutoEQ) }
            browse()
        }
    }

    private func apply(_ c: Curve) {
        UIApplication.shared.window?.endEditing(true)
        (busy, failure) = (true, "")
        off({ c.withC { f in takeAction(nori_ios_autoeq_apply(f[0], f[1], f[2], f[3], f[4])) } }) { (r: Result<Bool, BridgeFailure>) in
            busy = false
            switch r {
            case .success(let took): if took { withAnimation(Theme.shared.fade) { applied = Say.autoeqApplied(c.name) } } else { failure = Say.autoeqNoCurve }
            case .failure(let e): failure = Say.failure(e, during: Say.couldNotFetchCurve)
            }
            browse()
        }
    }
}
