import AppKit
import CoreText
import SwiftUI
import WidgetKit

// MARK: - Color helpers

extension Color {
    /// Creates a SwiftUI Color from Nori's packed ARGB `0xAARRGGBB` integer.
    init(argb: UInt32) {
        let a = Double((argb >> 24) & 0xFF) / 255.0
        let r = Double((argb >> 16) & 0xFF) / 255.0
        let g = Double((argb >> 8) & 0xFF) / 255.0
        let b = Double(argb & 0xFF) / 255.0
        self.init(.sRGB, red: r, green: g, blue: b, opacity: a)
    }
}

// MARK: - Typography (Literata for display titles, Inter for body & metadata)

enum NoriFonts {
    private static let registered: (literata: String?, inter: String?) = {
        let literata = registerFont(named: "literata")
        let inter = registerFont(named: "inter")
        return (literata, inter)
    }()

    private static func registerFont(named stem: String) -> String? {
        var urls: [URL] = []
        if let u = Bundle.main.url(forResource: stem, withExtension: "ttf", subdirectory: "Fonts") {
            urls.append(u)
        }
        if let u = Bundle.main.url(forResource: stem, withExtension: "ttf") {
            urls.append(u)
        }
        if let customDir = ProcessInfo.processInfo.environment["NORI_FONT_DIR"] {
            urls.append(URL(fileURLWithPath: customDir).appendingPathComponent("\(stem).ttf"))
        }
        for url in urls where FileManager.default.fileExists(atPath: url.path) {
            CTFontManagerRegisterFontsForURL(url as CFURL, .process, nil)
            if let descriptors = CTFontManagerCreateFontDescriptorsFromURL(url as CFURL) as? [CTFontDescriptor],
               let first = descriptors.first,
               let name = CTFontDescriptorCopyAttribute(first, kCTFontNameAttribute) as? String {
                return name
            }
        }
        return nil
    }

    /// Literata display face for track titles, weekly headline, and section headings.
    static func display(_ size: CGFloat, weight: Font.Weight = .semibold) -> Font {
        if let name = registered.literata {
            return .custom(name, size: size).weight(weight)
        }
        return .system(size: size, weight: weight, design: .serif)
    }

    /// Inter UI face for artists, albums, queue rows, and labels.
    static func body(_ size: CGFloat, weight: Font.Weight = .regular) -> Font {
        if let name = registered.inter {
            return .custom(name, size: size).weight(weight)
        }
        return .system(size: size, weight: weight, design: .default)
    }

    /// Tabular figures for durations, counts, and timestamps that align cleanly.
    static func digits(_ size: CGFloat, weight: Font.Weight = .medium) -> Font {
        body(size, weight: weight).monospacedDigit()
    }
}

// MARK: - Unified macOS Appearance & Transparency Policy

enum WidgetSpacing {
    static let inset: CGFloat = 16
    static let gap: CGFloat = 12
    static let compact: CGFloat = 8
}

struct NoriAppearance {
    let look: LookSnapshot
    let renderingMode: WidgetRenderingMode
    let showsBackground: Bool

    var isFullColor: Bool { renderingMode == .fullColor && showsBackground }
    var isVibrant: Bool { renderingMode == .vibrant }
    var isGlass: Bool { !isFullColor }

    var primaryInk: Color {
        isFullColor ? Color(argb: look.ink) : .primary
    }

    var secondaryInk: Color {
        isFullColor ? Color(argb: look.quiet) : .secondary
    }

    var tertiaryInk: Color {
        isFullColor ? Color(argb: look.ink).opacity(0.45) : .primary.opacity(0.45)
    }

    var accentInk: Color {
        isFullColor ? Color(argb: look.accent) : .primary
    }

    var hairline: Color {
        isFullColor ? Color(argb: look.hairline) : .primary.opacity(0.18)
    }

    var paperColor: Color {
        Color(argb: look.page)
    }

    /// Container background that yields cleanly to macOS Liquid Glass / Monochrome vibrancy.
    @ViewBuilder
    var containerBackdrop: some View {
        if isFullColor {
            paperColor
        } else {
            Color.clear
        }
    }
}

// MARK: - Album Cover View (macOS Full Color / Monochrome / Clear Glass safe)

struct NoriCoverView: View {
    let image: NSImage?
    let appearance: NoriAppearance
    let cornerRadius: CGFloat
    var showBorder: Bool = true

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
        Color.clear.overlay {
            if let image {
                coverImage(image)
            } else {
                placeholder
            }
        }
        .clipShape(shape)
        .overlay {
            if showBorder {
                shape.strokeBorder(
                    appearance.isGlass ? Color.primary.opacity(0.18) : Color(argb: appearance.look.ink).opacity(0.10),
                    lineWidth: 0.5
                )
            }
        }
    }

    @ViewBuilder
    private func coverImage(_ nsImage: NSImage) -> some View {
        let base = Image(nsImage: nsImage)
            .resizable()
            .interpolation(.high)
            .antialiased(true)
        // Always opt photographic album sleeves into `.fullColor` accented rendering so macOS
        // Liquid Glass / Tinted compositors never turn opaque covers into flat or inverted
        // luminance-alpha masks. In `.vibrant` (Monochrome / B&W) mode, desaturate cleanly while
        // preserving full photographic opacity and tonal range.
        if #available(macOS 15.0, *) {
            base
                .widgetAccentedRenderingMode(.fullColor)
                .aspectRatio(contentMode: .fill)
                .saturation(appearance.isVibrant ? 0.0 : 1.0)
        } else {
            base
                .aspectRatio(contentMode: .fill)
                .saturation(appearance.isVibrant ? 0.0 : 1.0)
        }
    }

    private var placeholder: some View {
        ZStack {
            if appearance.isFullColor {
                LinearGradient(
                    colors: [Color(argb: appearance.look.veil13), Color(argb: appearance.look.veil6)],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
            } else {
                Color.primary.opacity(0.08)
            }
            NoriGlyph(Iconoir.musicNote, size: 18)
                .foregroundStyle(appearance.tertiaryInk)
        }
    }
}

/// The same 24-point paths as the iPod player, generated by tools/glyphs.py.
struct NoriGlyph: View {
    private let parts: [GlyphPart]
    private let size: CGFloat

    init(_ parts: [GlyphPart], size: CGFloat) {
        self.parts = parts
        self.size = size
    }

    var body: some View {
        let scale = size / 24
        ZStack {
            ForEach(parts.indices, id: \.self) { index in
                let part = parts[index]
                let path = Self.path(part.d).applying(CGAffineTransform(scaleX: scale, y: scale))
                if part.fill {
                    path.fill(style: FillStyle(eoFill: part.evenOdd)).opacity(part.alpha)
                }
                if part.stroke {
                    path.stroke(style: StrokeStyle(
                        lineWidth: part.width * scale,
                        lineCap: part.round ? .round : .butt,
                        lineJoin: part.round ? .round : .miter
                    )).opacity(part.alpha)
                }
            }
        }
        .frame(width: size, height: size)
    }

    // Iconoir.swift contains only absolute moves, lines, cubic curves and closes.
    private static func path(_ data: String) -> Path {
        let scanner = Scanner(string: data)
        scanner.locale = Locale(identifier: "en_US_POSIX")
        func point() -> CGPoint? {
            guard let x = scanner.scanDouble(), let y = scanner.scanDouble() else { return nil }
            return CGPoint(x: x, y: y)
        }
        var path = Path()
        while let command = scanner.scanCharacter() {
            switch command {
            case "M":
                guard let p = point() else { return path }
                path.move(to: p)
            case "L":
                guard let p = point() else { return path }
                path.addLine(to: p)
            case "C":
                guard let a = point(), let b = point(), let end = point() else { return path }
                path.addCurve(to: end, control1: a, control2: b)
            case "Z": path.closeSubpath()
            default: return path
            }
        }
        return path
    }
}

struct PlaybackButton: View {
    let playing: Bool
    let appearance: NoriAppearance
    let size: CGFloat

    var body: some View {
        widgetButton(intent: TogglePlaybackIntent()) {
            NoriGlyph(playing ? Iconoir.pauseSolid : Iconoir.playSolid, size: size)
                .foregroundStyle(appearance.primaryInk)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(playing ? "Pause" : "Play")
    }
}

struct FavoriteButton: View {
    let filled: Bool
    let appearance: NoriAppearance

    var body: some View {
        widgetButton(intent: ToggleFavoriteIntent()) {
            NoriGlyph(filled ? Iconoir.seal : Iconoir.sealOutline, size: 25)
                .foregroundStyle(filled ? appearance.accentInk : appearance.primaryInk)
                .widgetAccentable(filled)
                .frame(width: 32, height: 32)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(filled ? "Remove from Favorites" : "Add to Favorites")
    }
}

// MARK: - Time Formatting

enum NoriTime {
    static func track(_ ms: Int64) -> String {
        let total = max(0, Int(ms / 1000))
        let mins = total / 60
        let secs = total % 60
        return String(format: "%d:%02d", mins, secs)
    }

    static func duration(_ ms: Int64) -> String {
        let totalMins = max(0, Int(ms / 60_000))
        let hours = totalMins / 60
        let mins = totalMins % 60
        if hours > 0 {
            return mins > 0 ? "\(hours)h \(mins)m" : "\(hours)h"
        }
        return "\(mins)m"
    }

    static func relative(_ playedAtMs: Int64, now: Date = Date()) -> String {
        let diff = max(0, Int(now.timeIntervalSince1970) - Int(playedAtMs / 1000))
        if diff < 60 { return "now" }
        if diff < 3600 { return "\(diff / 60)m" }
        if diff < 86_400 { return "\(diff / 3600)h" }
        return "\(diff / 86_400)d"
    }
}
