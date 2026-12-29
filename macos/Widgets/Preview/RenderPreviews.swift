import AppKit
import SwiftUI
import WidgetKit

// MARK: - macOS Widget Size Spec (exact macOS WidgetKit point dimensions)

enum WidgetDimensions {
    static let small = CGSize(width: 170, height: 170)
    static let medium = CGSize(width: 360, height: 170)
    static let large = CGSize(width: 360, height: 376)
    static let cornerRadius: CGFloat = 24
}

// MARK: - Preview Backdrop & Mode Simulator

enum PreviewMode: CaseIterable {
    case fullColorDark
    case fullColorLight
    case fullColorMidnight
    case clearGlass
    case monochrome
    case tintedGlass

    var renderingMode: WidgetRenderingMode {
        switch self {
        case .fullColorDark, .fullColorLight, .fullColorMidnight: return .fullColor
        case .clearGlass, .tintedGlass: return .accented
        case .monochrome: return .vibrant
        }
    }

    var colorScheme: ColorScheme {
        switch self {
        case .fullColorLight: return .light
        default: return .dark
        }
    }

    var isGlass: Bool { renderingMode != .fullColor }
}

/// Renders an exact production widget view inside a macOS widget container matching
/// Full Color paper, Clear Liquid Glass, Tinted Glass, or Monochrome desktop surfaces.
struct WidgetFrame<Content: View>: View {
    let family: WidgetFamily
    let mode: PreviewMode
    let paper: Color
    @ViewBuilder let content: () -> Content

    private var size: CGSize {
        switch family {
        case .systemSmall: WidgetDimensions.small
        case .systemLarge: WidgetDimensions.large
        default: WidgetDimensions.medium
        }
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: WidgetDimensions.cornerRadius, style: .continuous)
        ZStack {
            if mode.isGlass {
                glassPlate(shape: shape)
            } else {
                shape.fill(paper)
            }

            content()
                .environment(\.widgetRenderingMode, mode.renderingMode)
                .environment(\.colorScheme, mode.colorScheme)
                .frame(width: size.width, height: size.height)
                .clipShape(shape)
        }
        .frame(width: size.width, height: size.height)
        .overlay {
            if mode.isGlass {
                shape.strokeBorder(
                    LinearGradient(
                        colors: [
                            Color.white.opacity(0.45),
                            Color.white.opacity(0.14),
                            Color.white.opacity(0.28),
                        ],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    ),
                    lineWidth: 1.0
                )
            } else {
                shape.strokeBorder(
                    mode == .fullColorLight ? Color.black.opacity(0.09) : Color.white.opacity(0.10),
                    lineWidth: 0.75
                )
            }
        }
        .compositingGroup()
        .shadow(color: Color.black.opacity(0.16), radius: 8, y: 4)
    }

    @ViewBuilder
    private func glassPlate(shape: RoundedRectangle) -> some View {
        switch mode {
        case .clearGlass:
            shape.fill(
                LinearGradient(
                    colors: [
                        Color.white.opacity(0.16),
                        Color.black.opacity(0.22),
                    ],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
            )
        case .monochrome:
            shape.fill(
                LinearGradient(
                    colors: [
                        Color.white.opacity(0.14),
                        Color.black.opacity(0.32),
                    ],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
            )
        case .tintedGlass:
            shape.fill(
                LinearGradient(
                    colors: [
                        Color(red: 0.28, green: 0.44, blue: 0.64).opacity(0.42),
                        Color(red: 0.12, green: 0.22, blue: 0.36).opacity(0.46),
                    ],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
            )
        default:
            shape.fill(paper)
        }
    }
}

/// Atmospheric macOS desktop wallpaper backdrop for showcasing transparent Liquid Glass & Monochrome modes.
struct WallpaperCanvas<Content: View>: View {
    let style: Style
    @ViewBuilder let content: () -> Content

    enum Style {
        case duskGradient
        case warmPaper
        case deepLake
    }

    var body: some View {
        ZStack {
            switch style {
            case .duskGradient:
                ZStack {
                    LinearGradient(
                        colors: [
                            Color(red: 0.07, green: 0.09, blue: 0.16),
                            Color(red: 0.14, green: 0.17, blue: 0.28),
                            Color(red: 0.24, green: 0.16, blue: 0.24),
                            Color(red: 0.10, green: 0.12, blue: 0.18),
                        ],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                    RadialGradient(
                        colors: [Color(red: 0.78, green: 0.36, blue: 0.28).opacity(0.38), .clear],
                        center: UnitPoint(x: 0.82, y: 0.18),
                        startRadius: 20,
                        endRadius: 520
                    )
                    RadialGradient(
                        colors: [Color(red: 0.28, green: 0.56, blue: 0.72).opacity(0.35), .clear],
                        center: UnitPoint(x: 0.18, y: 0.78),
                        startRadius: 20,
                        endRadius: 540
                    )
                }
            case .warmPaper:
                LinearGradient(
                    colors: [
                        Color(red: 0.90, green: 0.88, blue: 0.84),
                        Color(red: 0.84, green: 0.82, blue: 0.79),
                    ],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
            case .deepLake:
                ZStack {
                    LinearGradient(
                        colors: [
                            Color(red: 0.11, green: 0.22, blue: 0.34),
                            Color(red: 0.26, green: 0.36, blue: 0.44),
                            Color(red: 0.44, green: 0.32, blue: 0.28),
                            Color(red: 0.14, green: 0.18, blue: 0.24),
                        ],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                    RadialGradient(
                        colors: [Color(red: 0.92, green: 0.54, blue: 0.32).opacity(0.42), .clear],
                        center: UnitPoint(x: 0.25, y: 0.25),
                        startRadius: 10,
                        endRadius: 480
                    )
                    RadialGradient(
                        colors: [Color(red: 0.30, green: 0.68, blue: 0.66).opacity(0.38), .clear],
                        center: UnitPoint(x: 0.78, y: 0.75),
                        startRadius: 10,
                        endRadius: 520
                    )
                }
            }
            content()
        }
    }
}

// MARK: - Sample Snapshot Builder with Real Album Art from .dev/music

func makeSnapshot(covers: [String], mode: PreviewMode, playing: Bool = true, favorite: Bool = true) -> WidgetSnapshot {
    func cover(_ i: Int) -> String? {
        guard !covers.isEmpty else { return nil }
        return covers[i % covers.count]
    }

    let isLight = mode == .fullColorLight
    let isMidnight = mode == .fullColorMidnight

    // Exact Nori Seasons palettes (crates/look/src/theme.rs):
    // Autumn Day for Light, Winter Night for Dark, Midnight black for Midnight.
    let theme: LookSnapshot
    let coverLook: LookSnapshot?

    if isLight {
        theme = LookSnapshot(
            dark: false, midnight: false, coversTint: true,
            page: 0xFFF6_F2E6, surface: 0xFFFD_FBF6, ink: 0xFF24_2119, quiet: 0xFF6B_6456,
            accent: 0xFFBD_4A1D, onAccent: 0xFFFF_FFFF, pill: 0xFF24_2119, pillInk: 0xFFF6_F2E6,
            hairline: 0x2424_2119, veil13: 0x2124_2119, veil6: 0x0F24_2119
        )
        coverLook = LookSnapshot(
            dark: false, midnight: false, coversTint: true,
            page: 0xFFF1_E7DE, surface: 0xFFFA_F4EE, ink: 0xFF28_1E1A, quiet: 0xFF6B_5850,
            accent: 0xFFBD_4A1D, onAccent: 0xFFFF_FFFF, pill: 0xFF28_1E1A, pillInk: 0xFFF1_E7DE,
            hairline: 0x2428_1E1A, veil13: 0x2128_1E1A, veil6: 0x0F28_1E1A
        )
    } else if isMidnight {
        theme = LookSnapshot(
            dark: true, midnight: true, coversTint: false,
            page: 0xFF00_0000, surface: 0xFF0F_0F13, ink: 0xFFEB_EBEB, quiet: 0xFF9C_9CA4,
            accent: 0xFFD8_D0E8, onAccent: 0xFF14_1210, pill: 0xFFEB_EBEB, pillInk: 0xFF00_0000,
            hairline: 0x26EB_EBEB, veil13: 0x21EB_EBEB, veil6: 0x0FEB_EBEB
        )
        coverLook = nil // Midnight disables cover colors per Nori Seasons design
    } else {
        theme = LookSnapshot(
            dark: true, midnight: false, coversTint: true,
            page: 0xFF0C_0C0C, surface: 0xFF17_171D, ink: 0xFFEB_EBEB, quiet: 0xFFA2_9EA8,
            accent: 0xFFD8_D0E8, onAccent: 0xFF14_1210, pill: 0xFFEB_EBEB, pillInk: 0xFF0C_0C0C,
            hairline: 0x24EB_EBEB, veil13: 0x21EB_EBEB, veil6: 0x0FEB_EBEB
        )
        coverLook = LookSnapshot(
            dark: true, midnight: false, coversTint: true,
            page: 0xFF1B_1524, surface: 0xFF26_1E33, ink: 0xFFF3_EEF8, quiet: 0xFFB8_ADC6,
            accent: 0xFFE8_9A6B, onAccent: 0xFF1B_120D, pill: 0xFFF3_EEF8, pillInk: 0xFF1B_1524,
            hairline: 0x26F3_EEF8, veil13: 0x22F3_EEF8, veil6: 0x10F3_EEF8
        )
    }

    let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
    return WidgetSnapshot(
        schemaVersion: 1,
        updatedAtMs: nowMs,
        appRunning: true,
        theme: theme,
        nowPlaying: NowPlayingSnapshot(
            songId: "s1",
            title: "Rich Flex",
            artist: "Drake & 21 Savage",
            album: "Her Loss",
            albumId: "a1",
            source: nil,
            coverFile: cover(0),
            playing: playing,
            buffering: false,
            durationMs: 239_000,
            positionMs: 142_000,
            positionAtMs: nowMs,
            speed: 1.0,
            favorite: favorite,
            remoteDevice: nil,
            coverLook: coverLook
        ),
        queue: QueueSnapshot(
            revision: "preview-rev",
            shuffle: false,
            repeatMode: "all",
            from: "Her Loss",
            total: 13,
            upcoming: [
                QueueRowSnapshot(index: 1, orderPos: 1, title: "Major Distribution", artist: "Drake & 21 Savage", durationMs: 288_000, coverFile: cover(0)),
                QueueRowSnapshot(index: 2, orderPos: 2, title: "Still D.R.E.", artist: "Dr. Dre", durationMs: 270_000, coverFile: cover(1)),
                QueueRowSnapshot(index: 3, orderPos: 3, title: "Midnight Pretenders", artist: "Tomoko Aran", durationMs: 344_000, coverFile: cover(2)),
                QueueRowSnapshot(index: 4, orderPos: 4, title: "Domino Line", artist: "Casiopea", durationMs: 254_000, coverFile: cover(4)),
                QueueRowSnapshot(index: 5, orderPos: 5, title: "Early Summer", artist: "Ryo Fukui", durationMs: 296_000, coverFile: cover(7)),
            ]
        ),
        journal: JournalSnapshot(
            totalMs: 24_120_000,
            plays: 84,
            activeDays: 7,
            days: [
                JournalDaySnapshot(label: "T", weekday: 1, ms: 2_800_000, plays: 10, isToday: false),
                JournalDaySnapshot(label: "W", weekday: 2, ms: 4_300_000, plays: 15, isToday: false),
                JournalDaySnapshot(label: "T", weekday: 3, ms: 1_900_000, plays: 7, isToday: false),
                JournalDaySnapshot(label: "F", weekday: 4, ms: 5_200_000, plays: 18, isToday: false),
                JournalDaySnapshot(label: "S", weekday: 5, ms: 3_600_000, plays: 12, isToday: false),
                JournalDaySnapshot(label: "S", weekday: 6, ms: 2_200_000, plays: 8, isToday: false),
                JournalDaySnapshot(label: "M", weekday: 0, ms: 4_120_000, plays: 14, isToday: true),
            ],
            topAlbums: [
                TopAlbumSnapshot(id: "a1", source: nil, title: "Her Loss", artist: "Drake & 21 Savage", plays: 24, listenedMs: 6_800_000, coverFile: cover(0)),
                TopAlbumSnapshot(id: "a2", source: nil, title: "2001", artist: "Dr. Dre", plays: 18, listenedMs: 5_100_000, coverFile: cover(1)),
                TopAlbumSnapshot(id: "a3", source: nil, title: "Fuyu Kukan", artist: "Tomoko Aran", plays: 12, listenedMs: 3_400_000, coverFile: cover(2)),
            ],
            recentPlays: [
                RecentPlaySnapshot(title: "Rich Flex", artist: "Drake & 21 Savage", albumId: "a1", source: nil, playedAtMs: nowMs - 180_000, coverFile: cover(0)),
                RecentPlaySnapshot(title: "Still D.R.E.", artist: "Dr. Dre", albumId: "a2", source: nil, playedAtMs: nowMs - 1_200_000, coverFile: cover(1)),
                RecentPlaySnapshot(title: "Midnight Pretenders", artist: "Tomoko Aran", albumId: "a3", source: nil, playedAtMs: nowMs - 3_600_000, coverFile: cover(2)),
            ]
        )
    )
}

// MARK: - Sheet Layouts

@MainActor
func renderPNG<V: View>(_ view: V, to url: URL, scale: CGFloat = 2.0) {
    // ImageRenderer replaces AppKit-backed views such as the live progress bar with a warning.
    let host = NSHostingView(rootView: view)
    let size = host.fittingSize
    host.setFrameSize(size)
    host.layoutSubtreeIfNeeded()
    guard let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width * scale),
                                     pixelsHigh: Int(size.height * scale), bitsPerSample: 8,
                                     samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                                     colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else { return }
    rep.size = size
    host.cacheDisplay(in: host.bounds, to: rep)
    guard let png = rep.representation(using: .png, properties: [:]) else {
        fputs("Failed to render \(url.lastPathComponent)\n", stderr)
        return
    }
    try? png.write(to: url)
    print("Wrote \(url.path) (\(rep.pixelsWide)x\(rep.pixelsHigh))")
}

@MainActor
func sheet(_ snap: WidgetSnapshot, mode: PreviewMode, large: Bool) -> some View {
    let paper = Color(argb: snap.theme.page)
    let player = Color(argb: snap.nowPlaying?.coverLook?.page ?? snap.theme.page)
    return WallpaperCanvas(style: mode.isGlass ? .deepLake : (mode == .fullColorLight ? .warmPaper : .duskGradient)) {
        if large {
            HStack(spacing: 20) {
                WidgetFrame(family: .systemLarge, mode: mode, paper: paper) {
                    UpNextWidgetView(snapshot: snap, overrideFamily: .systemLarge)
                }
                WidgetFrame(family: .systemLarge, mode: mode, paper: paper) {
                    ListeningJournalWidgetView(snapshot: snap, overrideFamily: .systemLarge)
                }
            }
            .padding(24)
        } else {
            HStack(spacing: 20) {
                ForEach([WidgetFamily.systemSmall, .systemMedium], id: \.self) { family in
                    VStack(spacing: 20) {
                        WidgetFrame(family: family, mode: mode, paper: player) {
                            NowPlayingWidgetView(snapshot: snap, overrideFamily: family)
                        }
                        WidgetFrame(family: family, mode: mode, paper: paper) {
                            UpNextWidgetView(snapshot: snap, overrideFamily: family)
                        }
                        WidgetFrame(family: family, mode: mode, paper: paper) {
                            ListeningJournalWidgetView(snapshot: snap, overrideFamily: family)
                        }
                    }
                }
            }
            .padding(24)
        }
    }
    .fixedSize()
}

@MainActor
func playerStates(covers: [String]) -> some View {
    WallpaperCanvas(style: .deepLake) {
        VStack(spacing: 20) {
            ForEach([PreviewMode.fullColorDark, .fullColorLight, .monochrome], id: \.self) { mode in
                let snap = makeSnapshot(covers: covers, mode: mode,
                                        playing: mode != .fullColorLight, favorite: mode != .fullColorLight)
                let paper = Color(argb: snap.nowPlaying?.coverLook?.page ?? snap.theme.page)
                HStack(spacing: 20) {
                    ForEach([WidgetFamily.systemSmall, .systemMedium], id: \.self) { family in
                        WidgetFrame(family: family, mode: mode, paper: paper) {
                            NowPlayingWidgetView(snapshot: snap, overrideFamily: family)
                        }
                    }
                }
            }
        }
        .padding(24)
    }
    .fixedSize()
}

@main
struct RenderPreviewsMain {
    @MainActor
    static func main() throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        let args = CommandLine.arguments
        let out = URL(fileURLWithPath: args.count > 1 ? args[1] : "/tmp/nori-widget-previews", isDirectory: true)
        try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        let covers = Array(args.dropFirst(2))
        renderPNG(playerStates(covers: covers), to: out.appendingPathComponent("player-states.png"))
        for mode in PreviewMode.allCases {
            let snap = makeSnapshot(covers: covers, mode: mode)
            for large in [true, false] {
                let name = "\(mode)-\(large ? "large" : "compact").png"
                renderPNG(sheet(snap, mode: mode, large: large), to: out.appendingPathComponent(name))
            }
        }
    }
}
