import Observation
import SwiftUI

enum Radius {
    static let cover: CGFloat = 8
    static let card: CGFloat = 12
    static let tile: CGFloat = 18
    static let sheet: CGFloat = 26
}

enum Space {
    /// The side margin every screen shares: text, rows and section titles start here.
    static let gutter: CGFloat = 20
    static let tight: CGFloat = 8
    static let row: CGFloat = 12
    static let section: CGFloat = 20
    /// How far the title block of the player and the headed pages rises into the cover's melt.
    static let titleRise: CGFloat = 34
    static let groupInset: CGFloat = 14
}

/// The cover blurred and dyed as its page is, drawn behind the sleeve so the picture runs out into it.
final class Wash {
    /// The whole, and its first and last rows, which carry on above and below the sleeve.
    let whole: Image, top: Image, foot: Image
    /// The whole again, for a file.
    let picture: CGImage

    init?(_ d: [String: Any]?) {
        guard let d, let side = d["side"] as? Int, let pixels = (d["rgba"] as? String).flatMap({ Data(base64Encoded: $0) }), pixels.count == side * side * 4,
              let provider = CGDataProvider(data: pixels as CFData),
              let cg = CGImage(width: side, height: side, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: side * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                               bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue), provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent),
              let first = cg.cropping(to: CGRect(x: 0, y: 0, width: side, height: 1)), let last = cg.cropping(to: CGRect(x: 0, y: side - 1, width: side, height: 1)) else { return nil }
        picture = cg
        (whole, top, foot) = (Image(decorative: cg, scale: 1), Image(decorative: first, scale: 1), Image(decorative: last, scale: 1))
    }
}

/// The colors a page wears: the season's, or its paper dyed with a cover. Every client lays them out as the
/// same table (crates/look/src/dress.rs).
struct Look: Equatable {
    /// Places in the table.
    enum Role: Int {
        case edge = 0, background, on, onVariant, accent
        case surfaceVariant = 7, container, containerHigh
        case outlineVariant = 11
        case pill = 13, pillInk, pillPlate, tintInk, field, form, switchOff, veil13, veil6, veil10, on60, on45, on55, on22, on85, on35, on80
        case chromeContent = 32, chromePage
        case idleIcon = 35
        case heroEdge = 43, heroMid
        case floor0 = 45, floor22, floor75, chromeOutline, sketch, sketchSheen
    }

    let table: [UInt32]
    /// The color of what is switched on.
    let on: UInt32
    let wash: Wash?
    /// Tints the sleeve's blurred foot, on a white, cream or black page.
    let band: [Float]?

    private static let length = Int(nori_ios_dress_len())

    private init(table: [UInt32], on: UInt32, wash: Wash?) {
        (self.table, self.on, self.wash) = (table, on, wash)
        var m = [Float](repeating: 0, count: 20)
        band = nori_ios_band_matrix(table, &m) != 0 ? m : nil
    }

    init(_ palette: NoriPalette) {
        var p = palette, t = [UInt32](repeating: 0, count: Look.length)
        nori_ios_dress(&p, &t)
        self.init(table: t, on: p.on, wash: nil)
    }

    /// A cover's page as the core measured it (`nori_ios_cover_look`), under a season whose switches wear `on`.
    init?(_ d: [String: Any], on: UInt32) {
        guard let t = (d["table"] as? [NSNumber])?.map(\.uint32Value), t.count == Look.length else { return nil }
        self.init(table: t, on: on, wash: Wash(d["wash"] as? [String: Any]))
    }

    static func == (a: Look, b: Look) -> Bool { a.table == b.table && a.on == b.on && a.wash === b.wash }

    subscript(role: Role) -> Color { Color(argb: table[role.rawValue]) }

    var page: UInt32 { table[Role.background.rawValue] }
    var ink: UInt32 { table[Role.on.rawValue] }
    var quiet: UInt32 { table[Role.onVariant.rawValue] }
    var accent: UInt32 { table[Role.accent.rawValue] }
    var paper: Color { self[.background] }
    var raised: Color { self[.container] }
    var text: Color { self[.on] }
    var soft: Color { self[.onVariant] }
    var rest: Color { self[.idleIcon] }
    var lit: Color { self[.accent] }
    var line: Color { self[.outlineVariant] }
    var switched: Color { Color(argb: on) }
    /// The ink over the page at `share`: the grays of the page.
    func veil(_ share: Double) -> Color { Color(argb: Look.mixed(page, ink, share)) }
    /// Whether the page is dark, for the status bar and the keyboard over it.
    var dark: Bool { Look.light(page) < 0.5 }

    /// How light a color is to the eye, 0..1.
    static func light(_ c: UInt32) -> Double {
        let p = [16, 8, 0].map { Double((c >> $0) & 0xFF) / 255 }
        return 0.299 * p[0] + 0.587 * p[1] + 0.114 * p[2]
    }

    static func mixed(_ a: UInt32, _ b: UInt32, _ share: Double) -> UInt32 {
        var out: UInt32 = 0xFF00_0000
        for shift in [16, 8, 0] as [UInt32] {
            let x = Double((a >> shift) & 0xFF), y = Double((b >> shift) & 0xFF)
            out |= UInt32((x + (y - x) * share).rounded()) << shift
        }
        return out
    }
}

/// What every client is staged with (`nori_core::stage`): how things move, and how a cover gives way to its page.
struct Stage {
    static let shared = Stage(takenValue(nori_ios_stage()) as? [String: Any] ?? [:])

    let moveMs, fadeMs, fadeOutMs, pageMs, colorFadeMs, sheenMs, readingMs, riseMinMs, settleMs, heldMs, glowFadeMs, spinnerMs, quickMs, holdMs: Double
    let settle, pageShift, fadeMelt, softFrom, softTo, acrossMelt, shade, shadeTo, unsung: CGFloat
    /// A page between its cover and the whole screen (`ZoomTurn`).
    let zoomStiffness, zoomShrink, zoomUnder, zoomCorner, zoomMeltFrom, zoomMeltTo: CGFloat
    let moveEase, pageEase: [Double]
    let floor: [CGFloat]
    /// How much of the sleeve is kept down its fading foot, how much of it is the blurred copy, and how much of
    /// the lyrics shows from their top to their foot.
    let keep, soft, acrossRubOut, acrossSoft, lyricsMask: [Gradient.Stop]

    private init(_ d: [String: Any]) {
        func n(_ k: String) -> Double { (d[k] as? NSNumber)?.doubleValue ?? 0 }
        func list(_ k: String) -> [Double] { (d[k] as? [NSNumber] ?? []).map(\.doubleValue) }
        func stops(_ k: String) -> [Gradient.Stop] {
            (d[k] as? [[NSNumber]] ?? []).map { Gradient.Stop(color: Color.black.opacity($0[1].doubleValue), location: CGFloat($0[0].doubleValue)) }
        }
        (moveMs, fadeMs, fadeOutMs, pageMs, colorFadeMs, sheenMs) = (n("moveMs"), n("fadeMs"), n("fadeOutMs"), n("pageMs"), n("colorFadeMs"), n("sheenMs"))
        (readingMs, riseMinMs, settleMs, heldMs, glowFadeMs, spinnerMs, quickMs, holdMs) = (n("readingMs"), n("riseMinMs"), n("settleMs"), n("heldMs"), n("glowFadeMs"), n("spinnerMs"), n("quickMs"), n("holdMs"))
        (settle, pageShift, fadeMelt, softFrom, softTo) = (n("settle"), n("pageShift"), n("fadeMelt"), n("softFrom"), n("softTo"))
        (acrossMelt, shade, shadeTo, unsung) = (n("acrossMelt"), n("shade"), n("shadeTo"), n("unsung"))
        let zoom = d["zoom"] as? [String: NSNumber] ?? [:]
        func z(_ k: String) -> CGFloat { CGFloat(zoom[k]?.doubleValue ?? 0) }
        (zoomStiffness, zoomShrink, zoomUnder, zoomCorner, zoomMeltFrom, zoomMeltTo) = (z("stiffness"), z("shrink"), z("under"), z("corner"), z("meltFrom"), z("meltTo"))
        (moveEase, pageEase, floor) = (list("moveEase"), list("pageEase"), list("floor").map { CGFloat($0) })
        (keep, soft, acrossRubOut, acrossSoft, lyricsMask) = (stops("keep"), stops("soft"), stops("acrossRubOut"), stops("acrossSoft"), stops("lyricsMask"))
    }
}

/// `stops` as they are where the ink shows and gone where it does: what is under a gradient, kept out of its way.
extension [Gradient.Stop] {
    var inverted: [Gradient.Stop] { map { Gradient.Stop(color: .black.opacity(1 - (UIColor($0.color).cgColor.alpha)), location: $0.location) } }
}

extension Color {
    init(argb: UInt32) {
        self.init(.sRGB, red: Double((argb >> 16) & 0xFF) / 255, green: Double((argb >> 8) & 0xFF) / 255, blue: Double(argb & 0xFF) / 255, opacity: Double(argb >> 24) / 255)
    }
}

/// The season and appearance the app wears, from the settings and the date (crates/look).
@MainActor @Observable
final class Theme {
    static let shared = Theme()
    static let modes = ["SYSTEM", "LIGHT", "DARK", "MIDNIGHT"]
    static let seasons = ["SPRING", "SUMMER", "AUTUMN", "WINTER"]

    private(set) var mode = UserDefaults.standard.string(forKey: "nori.mode") ?? "SYSTEM"
    private(set) var season = UserDefaults.standard.string(forKey: "nori.season") ?? "FOLLOW"
    private(set) var worn: NoriLook
    private(set) var look: Look
    /// The `motion` setting: FULL, REDUCED or EINK. The system's Reduce Motion counts as REDUCED.
    private(set) var motionKind = "FULL"
    private var systemDark = UITraitCollection.current.userInterfaceStyle == .dark
    @ObservationIgnored private var measured: [String: Look] = [:]

    init() {
        let w = Theme.wear(UserDefaults.standard.string(forKey: "nori.season") ?? "FOLLOW", UserDefaults.standard.string(forKey: "nori.mode") ?? "SYSTEM",
                           dark: UITraitCollection.current.userInterfaceStyle == .dark)
        worn = w
        look = Look(w.worn)
    }

    private static func wear(_ season: String, _ mode: String, dark: Bool) -> NoriLook {
        var out = NoriLook()
        let zone = TimeZone.current
        nori_ios_look(season, mode, dark ? 1 : 0, Int64(Date().timeIntervalSince1970), Int32(zone.secondsFromGMT() / 60), zone.identifier, &out)
        return out
    }

    /// Takes the settings as they are now, and today's date.
    func read() {
        mode = Setting.value("theme") ?? mode
        season = Setting.value("season") ?? season
        motionKind = UIAccessibility.isReduceMotionEnabled ? "REDUCED" : Setting.value("motion") ?? motionKind
        UserDefaults.standard.set(mode, forKey: "nori.mode")
        UserDefaults.standard.set(season, forKey: "nori.season")
        settle()
    }

    func system(dark: Bool) {
        guard dark != systemDark else { return }
        systemDark = dark
        settle()
    }

    private func settle() {
        let w = Theme.wear(season, mode, dark: systemDark)
        let l = Look(w.worn)
        guard l != look || w.covers != worn.covers || w.dark_theme != worn.dark_theme else { return }
        worn = w
        measured = [:]
        withAnimation(fade) { look = l }
    }

    var dark: Bool { worn.dark_theme != 0 }
    /// Pages wear their covers' colors (not in Midnight).
    var coversTint: Bool { worn.covers != 0 }
    /// The window's scheme: what the season wears, or the system's to follow.
    var scheme: ColorScheme? { mode == "SYSTEM" ? nil : dark ? .dark : .light }

    /// The palette each season's tile shows, spring first.
    var tiles: [NoriPalette] { Theme.seasons.map { Theme.wear($0, dark ? "DARK" : "LIGHT", dark: systemDark).worn } }

    var calendar: NoriSeasonNow {
        var out = NoriSeasonNow()
        let zone = TimeZone.current
        nori_ios_season_now(Int64(Date().timeIntervalSince1970), Int32(zone.secondsFromGMT() / 60), zone.identifier, &out)
        return out
    }

    // MARK: motion

    // Every animation is one of these, with the lengths and curves every client shares (`Stage`).

    var moves: Bool { motionKind == "FULL" }
    var still: Bool { motionKind == "EINK" }
    /// Something moving to its place from rest; direct with less motion.
    var motion: Animation? { move() }
    func move(_ share: Double = 1, curve: [Double] = Stage.shared.moveEase) -> Animation? {
        moves && curve.count == 4 ? .timingCurve(curve[0], curve[1], curve[2], curve[3], duration: Stage.shared.moveMs / 1000 * share) : nil
    }
    /// A change of page.
    var turn: Animation? {
        let e = Stage.shared.pageEase
        return moves && e.count == 4 ? .timingCurve(e[0], e[1], e[2], e[3], duration: Stage.shared.pageMs / 1000) : fade
    }
    /// Something a finger let go of, carrying on at `speed` in its own lengths a second: a spring without a bounce.
    func settle(speed: Double = 0, stiffer: Double = 1) -> Animation? {
        let k = Stage.shared.settle * stiffer
        return moves ? .interpolatingSpring(mass: 1, stiffness: k, damping: 2 * k.squareRoot(), initialVelocity: speed) : nil
    }
    /// Something appearing where nothing moves, and going, quicker than it came.
    var fade: Animation? { still ? nil : .timingCurve(0, 0, 0.2, 1, duration: Stage.shared.fadeMs / 1000) }
    var fadeOut: Animation? { still ? nil : .timingCurve(0.4, 0, 1, 1, duration: Stage.shared.fadeOutMs / 1000) }
    /// A page's colors changing with its song.
    var recolor: Animation? { still ? nil : .easeInOut(duration: Stage.shared.colorFadeMs / 1000) }

    // MARK: covers' colors

    /// Cover `id`'s page colors on the season's paper, measured once per look.
    func dyed(_ id: String) async -> Look? {
        guard coversTint, !id.isEmpty else { return nil }
        if let kept = measured[id] { return kept }
        var (light, dark) = (worn.light, worn.dark)
        let wears = worn.dark_theme, on = worn.worn.on
        let found: Look? = await withCheckedContinuation { done in
            Nori.shared.once({ nori_ios_cover_look($0, id, &light, &dark, wears) }) { done.resume(returning: Look($0.raw, on: on)) }
        }
        if let found, wears == worn.dark_theme { measured[id] = found }
        return found
    }

    func kept(_ id: String) -> Look? { coversTint ? measured[id] : nil }

    /// A mix card's colors: the season's paper dyed with the mix's.
    func mixCard(_ id: String) -> Look {
        var (light, dark) = (worn.light, worn.dark)
        var out = NoriPalette()
        nori_ios_mix_card(id, &light, &dark, worn.dark_theme, &out)
        return Look(out)
    }
}

private struct LookKey: EnvironmentKey { static var defaultValue: Look { MainActor.assumeIsolated { Theme.shared.look } } }

extension EnvironmentValues {
    /// The colors the page around a view wears.
    var look: Look { get { self[LookKey.self] } set { self[LookKey.self] = newValue } }
}

// MARK: type

enum Face { case inter, digits, title }

/// Inter for everything, Literata for what a page is called, scaled with Dynamic Type.
private struct Typed: ViewModifier {
    let size: CGFloat
    let weight: UIFont.Weight
    let face: Face
    /// The largest it grows to, for words in a fixed place (the player, the chrome).
    let most: CGFloat?
    /// From one line's foot to the next, in the type's size.
    let leading: CGFloat?
    @Environment(\.dynamicTypeSize) private var dynamic

    @ViewBuilder func body(content: Content) -> some View {
        if let leading {
            // A tighter line takes its room from over the letters, the first line's too: given back, a name of
            // one line stands where it did and no accent is cut.
            content.font(Font(font)).environment(\._lineHeightMultiple, leading / Fonts.titleLine)
                .padding(.top, font.pointSize * (Fonts.titleLine - leading))
        } else { content.font(Font(font)) }
    }

    private var font: UIFont {
        _ = dynamic
        let base: UIFont
        switch face {
        case .inter: base = Fonts.font(size, weight)
        case .digits: base = UIFontMetrics.default.scaledFont(for: Fonts.digits(size, weight))
        case .title: base = Fonts.title(size, weight: weight == .regular ? .semibold : weight)
        }
        guard let most, base.pointSize > most else { return base }
        return base.withSize(most)
    }
}

extension Color {
    /// What went wrong, and what can't be taken back.
    static let wrong = Color(uiColor: UIColor { $0.userInterfaceStyle == .dark ? UIColor(red: 0.949, green: 0.722, blue: 0.71, alpha: 1) : UIColor(red: 0.702, green: 0.149, blue: 0.118, alpha: 1) })
}

extension View {
    func type(_ size: CGFloat, _ weight: UIFont.Weight = .regular, _ face: Face = .inter, most: CGFloat? = nil, leading: CGFloat? = nil) -> some View {
        modifier(Typed(size: size, weight: weight, face: face, most: most, leading: leading))
    }

    /// Wears `look`: its page behind, its ink and accent in everything drawn over it.
    func wearing(_ look: Look) -> some View {
        environment(\.look, look).foregroundStyle(look.text).tint(look.text)
    }
}
