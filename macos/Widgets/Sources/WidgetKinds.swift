import AppKit
import Foundation

enum WidgetKind {
    static let nowPlaying = "dev.nori.desktop.widgets.now-playing"
    static let upNext = "dev.nori.desktop.widgets.up-next"
    static let listeningJournal = "dev.nori.desktop.widgets.listening-journal"
}

struct WidgetSnapshot: Decodable, Sendable {
    let theme: LookSnapshot
    let nowPlaying: NowPlayingSnapshot?
    let queue: QueueSnapshot
    let journal: JournalSnapshot
}

struct LookSnapshot: Decodable, Sendable {
    let page: UInt32
    let ink: UInt32
    let quiet: UInt32
    let accent: UInt32
    let hairline: UInt32
    let veil13: UInt32
    let veil6: UInt32
}

struct NowPlayingSnapshot: Decodable, Sendable {
    let title: String
    let artist: String
    let album: String
    let albumId: String?
    let source: String?
    let coverFile: String?
    let playing: Bool
    /// Whether the position moves. A jam can keep playing while a guest's own listening is paused.
    let clockRunning: Bool
    let durationMs: Int64
    let positionMs: Int64
    let positionAtMs: Int64
    let speed: Float
    let favorite: Bool
    let remoteDevice: String?
    let coverLook: LookSnapshot?

    // Anchor the bar to the playback clock so copies refreshed at different times agree.
    var progressInterval: ClosedRange<Date>? {
        guard clockRunning, durationMs > 0, speed > 0 else { return nil }
        let at = Date(timeIntervalSince1970: Double(positionAtMs) / 1000)
        let msPerSecond = 1000 * Double(speed)
        let position = min(max(positionMs, 0), durationMs)
        let start = at.addingTimeInterval(-Double(position) / msPerSecond)
        let end = start.addingTimeInterval(Double(durationMs) / msPerSecond)
        guard start < end else { return nil }
        return start...end
    }

    var progressFraction: Double {
        guard durationMs > 0 else { return 0 }
        let raw = Double(positionMs) / Double(durationMs)
        return min(max(raw, 0), 1)
    }
}

struct QueueSnapshot: Decodable, Sendable {
    let revision: String
    let shuffle: Bool
    enum RepeatMode: String, Decodable, Sendable { case off, all, one }
    let repeatMode: RepeatMode
    let from: String?
    let upcoming: [QueueRowSnapshot]
}

struct QueueRowSnapshot: Decodable, Sendable, Identifiable {
    let index: Int
    let title: String
    let artist: String
    let durationMs: Int64
    let coverFile: String?

    var id: Int { index }
}

struct JournalSnapshot: Decodable, Sendable {
    let totalMs: Int64
    let plays: UInt32
    let activeDays: UInt32
    let days: [JournalDaySnapshot]
    let topAlbums: [TopAlbumSnapshot]
    let recentPlays: [RecentPlaySnapshot]
}

struct JournalDaySnapshot: Decodable, Sendable, Identifiable {
    let label: String
    let weekday: UInt8
    let ms: Int64
    let isToday: Bool

    var id: Int { Int(weekday) * 10 + (isToday ? 1 : 0) }
}

struct TopAlbumSnapshot: Decodable, Sendable, Identifiable {
    let id: String
    let source: String?
    let title: String
    let artist: String
    let plays: UInt32
    let coverFile: String?
}

struct RecentPlaySnapshot: Decodable, Sendable, Identifiable {
    let title: String
    let artist: String
    let playedAtMs: Int64
    let coverFile: String?

    var id: String { "\(playedAtMs)-\(title)" }
}

/// Reads widget snapshots and cached cover files from the extension's sandbox container
/// (shared with the unsandboxed nori desktop app).
enum WidgetStore {
    static var baseDirectory: URL {
        if let custom = ProcessInfo.processInfo.environment["NORI_WIDGET_DIR"], !custom.isEmpty {
            return URL(fileURLWithPath: custom, isDirectory: true)
        }
        let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser
                .appendingPathComponent("Library/Application Support", isDirectory: true)
        return appSupport.appendingPathComponent("nori-widgets", isDirectory: true)
    }

    static func loadSnapshot() -> WidgetSnapshot? {
        let url = baseDirectory.appendingPathComponent("snapshot.plist")
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? PropertyListDecoder().decode(WidgetSnapshot.self, from: data)
    }

    /// Loads a cached cover image from `covers/<file>`, downsampling via ImageIO so WidgetKit
    /// memory limits are strictly respected.
    static func loadCover(_ file: String?, maxPixelSize: CGFloat = 320) -> NSImage? {
        guard let file, !file.isEmpty else { return nil }
        let url = file.hasPrefix("/")
            ? URL(fileURLWithPath: file)
            : baseDirectory.appendingPathComponent("covers", isDirectory: true).appendingPathComponent(file)
        guard let src = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        let opts: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
        ]
        guard let cg = CGImageSourceCreateThumbnailAtIndex(src, 0, opts as CFDictionary) else {
            return NSImage(contentsOf: url)
        }
        return NSImage(cgImage: cg, size: NSSize(width: cg.width, height: cg.height))
    }

    /// Fallback preview / gallery snapshot so widgets look genuinely crafted in the macOS Widget Gallery
    /// even before the user opens nori for the first time.
    static func placeholderSnapshot(dark: Bool = true) -> WidgetSnapshot {
        let theme = LookSnapshot(
            page: dark ? 0xFF0C_0C0C : 0xFFF1_EFF3,
            ink: dark ? 0xFFEB_EBEB : 0xFF24_1F27,
            quiet: dark ? 0xFFA2_9EA8 : 0xFF6B_6470,
            accent: dark ? 0xFFD8_D0E8 : 0xFF46_4050,
            hairline: dark ? 0x24EB_EBEB : 0x2424_1F27,
            veil13: dark ? 0x21EB_EBEB : 0x2124_1F27,
            veil6: dark ? 0x0FEB_EBEB : 0x0F24_1F27
        )
        let coverLook = LookSnapshot(
            page: dark ? 0xFF18_1C28 : 0xFFE9_ECF4,
            ink: dark ? 0xFFF0_F2F8 : 0xFF1A_1F2E,
            quiet: dark ? 0xFFA8_B2C8 : 0xFF56_6078,
            accent: dark ? 0xFFD8_D0E8 : 0xFF3E_62AD,
            hairline: dark ? 0x26F0_F2F8 : 0x261A_1F2E,
            veil13: dark ? 0x22F0_F2F8 : 0x221A_1F2E,
            veil6: dark ? 0x10F0_F2F8 : 0x101A_1F2E
        )
        let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
        return WidgetSnapshot(
            theme: theme,
            nowPlaying: NowPlayingSnapshot(
                title: "Midnight Pretenders",
                artist: "Tomoko Aran",
                album: "Fuyu Kukan",
                albumId: "alb-1",
                source: nil,
                coverFile: nil,
                playing: true,
                clockRunning: true,
                durationMs: 344_000,
                positionMs: 132_000,
                positionAtMs: nowMs,
                speed: 1,
                favorite: true,
                remoteDevice: nil,
                coverLook: coverLook
            ),
            queue: QueueSnapshot(
                revision: "sample",
                shuffle: false,
                repeatMode: .off,
                from: "Fuyu Kukan",
                upcoming: [
                    QueueRowSnapshot(index: 1, title: "I'm In Love", artist: "Tomoko Aran", durationMs: 288_000, coverFile: nil),
                    QueueRowSnapshot(index: 2, title: "Body to Body", artist: "Tomoko Aran", durationMs: 262_000, coverFile: nil),
                    QueueRowSnapshot(index: 3, title: "Lonely Night", artist: "Tomoko Aran", durationMs: 311_000, coverFile: nil),
                    QueueRowSnapshot(index: 4, title: "Slow Nights", artist: "Tomoko Aran", durationMs: 245_000, coverFile: nil),
                    QueueRowSnapshot(index: 5, title: "Hoshikuzu", artist: "Tomoko Aran", durationMs: 274_000, coverFile: nil),
                ]
            ),
            journal: JournalSnapshot(
                totalMs: 24_120_000,
                plays: 84,
                activeDays: 7,
                days: [
                    JournalDaySnapshot(label: "T", weekday: 1, ms: 2_800_000, isToday: false),
                    JournalDaySnapshot(label: "W", weekday: 2, ms: 4_200_000, isToday: false),
                    JournalDaySnapshot(label: "T", weekday: 3, ms: 1_900_000, isToday: false),
                    JournalDaySnapshot(label: "F", weekday: 4, ms: 5_100_000, isToday: false),
                    JournalDaySnapshot(label: "S", weekday: 5, ms: 3_600_000, isToday: false),
                    JournalDaySnapshot(label: "S", weekday: 6, ms: 2_400_000, isToday: false),
                    JournalDaySnapshot(label: "M", weekday: 0, ms: 4_120_000, isToday: true),
                ],
                topAlbums: [
                    TopAlbumSnapshot(id: "a1", source: nil, title: "Fuyu Kukan", artist: "Tomoko Aran", plays: 24, coverFile: nil),
                    TopAlbumSnapshot(id: "a2", source: nil, title: "Mint Jams", artist: "Casiopea", plays: 18, coverFile: nil),
                    TopAlbumSnapshot(id: "a3", source: nil, title: "Scenery", artist: "Ryo Fukui", plays: 12, coverFile: nil),
                ],
                recentPlays: [
                    RecentPlaySnapshot(title: "Midnight Pretenders", artist: "Tomoko Aran", playedAtMs: nowMs - 180_000, coverFile: nil),
                    RecentPlaySnapshot(title: "Domino Line", artist: "Casiopea", playedAtMs: nowMs - 900_000, coverFile: nil),
                    RecentPlaySnapshot(title: "Early Summer", artist: "Ryo Fukui", playedAtMs: nowMs - 2_400_000, coverFile: nil),
                ]
            )
        )
    }
}
