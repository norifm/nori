import AppKit
import Foundation

enum WidgetKind {
    static let nowPlaying = "dev.nori.desktop.widgets.now-playing"
    static let upNext = "dev.nori.desktop.widgets.up-next"
    static let listeningJournal = "dev.nori.desktop.widgets.listening-journal"
}

struct WidgetSnapshot: Codable, Sendable {
    let schemaVersion: Int
    let updatedAtMs: Int64
    let appRunning: Bool
    let theme: LookSnapshot
    let nowPlaying: NowPlayingSnapshot?
    let queue: QueueSnapshot
    let journal: JournalSnapshot
}

struct LookSnapshot: Codable, Sendable {
    let dark: Bool
    let midnight: Bool
    let coversTint: Bool
    let page: UInt32
    let surface: UInt32
    let ink: UInt32
    let quiet: UInt32
    let accent: UInt32
    let onAccent: UInt32
    let pill: UInt32
    let pillInk: UInt32
    let hairline: UInt32
    let veil13: UInt32
    let veil6: UInt32
}

struct NowPlayingSnapshot: Codable, Sendable {
    let songId: String
    let title: String
    let artist: String
    let album: String
    let albumId: String?
    let source: String?
    let coverFile: String?
    let playing: Bool
    let buffering: Bool
    let durationMs: Int64
    let positionMs: Int64
    let positionAtMs: Int64
    let speed: Float
    let favorite: Bool
    let remoteDevice: String?
    let coverLook: LookSnapshot?

    /// Returns a live playback date range for native SwiftUI `ProgressView(timerInterval:)`
    /// without any timeline polling.
    func progressInterval(now: Date = Date()) -> ClosedRange<Date>? {
        guard playing, durationMs > 0, speed > 0 else { return nil }
        let at = Date(timeIntervalSince1970: Double(positionAtMs) / 1000.0)
        let elapsed = max(0, Double(positionMs) / 1000.0 + now.timeIntervalSince(at) * Double(speed))
        let total = Double(durationMs) / 1000.0
        guard elapsed < total else { return nil }
        let start = now.addingTimeInterval(-elapsed / Double(speed))
        let end = start.addingTimeInterval(total / Double(speed))
        guard start < end else { return nil }
        return start...end
    }

    var progressFraction: Double {
        guard durationMs > 0 else { return 0 }
        let raw = Double(positionMs) / Double(durationMs)
        return min(max(raw, 0), 1)
    }
}

struct QueueSnapshot: Codable, Sendable {
    let revision: String
    let shuffle: Bool
    let repeatMode: String
    let from: String?
    let total: Int
    let upcoming: [QueueRowSnapshot]

    enum CodingKeys: String, CodingKey {
        case revision, shuffle, from, total, upcoming
        case repeatMode = "repeat"
    }
}

struct QueueRowSnapshot: Codable, Sendable, Identifiable {
    let index: Int
    let orderPos: Int
    let title: String
    let artist: String
    let durationMs: Int64
    let coverFile: String?

    var id: String { "\(orderPos)-\(index)" }
}

struct JournalSnapshot: Codable, Sendable {
    let totalMs: Int64
    let plays: UInt32
    let activeDays: UInt32
    let days: [JournalDaySnapshot]
    let topAlbums: [TopAlbumSnapshot]
    let recentPlays: [RecentPlaySnapshot]
}

struct JournalDaySnapshot: Codable, Sendable, Identifiable {
    let label: String
    let weekday: UInt8
    let ms: Int64
    let plays: UInt32
    let isToday: Bool

    var id: Int { Int(weekday) * 10 + (isToday ? 1 : 0) }
}

struct TopAlbumSnapshot: Codable, Sendable, Identifiable {
    let id: String
    let source: String?
    let title: String
    let artist: String
    let plays: UInt32
    let listenedMs: Int64
    let coverFile: String?
}

struct RecentPlaySnapshot: Codable, Sendable, Identifiable {
    let title: String
    let artist: String
    let albumId: String?
    let source: String?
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

    static var socketPath: String {
        if let custom = ProcessInfo.processInfo.environment["NORI_WIDGET_DIR"], !custom.isEmpty {
            return URL(fileURLWithPath: custom, isDirectory: true).appendingPathComponent("w.sock").path
        }
        let tmp = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("tmp/w.sock")
        return tmp.path
    }

    static func loadSnapshot() -> WidgetSnapshot? {
        let url = baseDirectory.appendingPathComponent("snapshot.json")
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(WidgetSnapshot.self, from: data)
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

    /// Sends a single JSON line command to the running nori desktop app over the container socket.
    @discardableResult
    static func sendCommand(_ payload: [String: Any]) -> Bool {
        guard let data = try? JSONSerialization.data(withJSONObject: payload),
              var line = String(data: data, encoding: .utf8)
        else { return false }
        line.append("\n")

        let path = socketPath
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { close(fd) }

        var timeout = timeval(tv_sec: 2, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let bytes = path.utf8CString
        let maxLen = MemoryLayout.size(ofValue: addr.sun_path)
        guard bytes.count <= maxLen else { return false }
        withUnsafeMutablePointer(to: &addr.sun_path) { ptr in
            ptr.withMemoryRebound(to: CChar.self, capacity: maxLen) { dst in
                for i in 0..<bytes.count { dst[i] = bytes[i] }
            }
        }

        let len = socklen_t(MemoryLayout<sockaddr_un>.size)
        let connected = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                connect(fd, sa, len)
            }
        }
        guard connected == 0 else { return false }

        let sendBytes = Array(line.utf8)
        let written = sendBytes.withUnsafeBytes { buf in
            Darwin.send(fd, buf.baseAddress, buf.count, 0)
        }
        guard written == sendBytes.count else { return false }

        var reply = [UInt8](repeating: 0, count: 512)
        let readCount = Darwin.recv(fd, &reply, reply.count, 0)
        return readCount > 0
    }

    /// Fallback preview / gallery snapshot so widgets look genuinely crafted in the macOS Widget Gallery
    /// even before the user opens nori for the first time.
    static func placeholderSnapshot(dark: Bool = true) -> WidgetSnapshot {
        let theme = LookSnapshot(
            dark: dark,
            midnight: false,
            coversTint: true,
            page: dark ? 0xFF0C_0C0C : 0xFFF1_EFF3,
            surface: dark ? 0xFF17_171D : 0xFFF8_F6FA,
            ink: dark ? 0xFFEB_EBEB : 0xFF24_1F27,
            quiet: dark ? 0xFFA2_9EA8 : 0xFF6B_6470,
            accent: dark ? 0xFFD8_D0E8 : 0xFF46_4050,
            onAccent: dark ? 0xFF14_1210 : 0xFFFF_FFFF,
            pill: dark ? 0xFFEB_EBEB : 0xFF24_1F27,
            pillInk: dark ? 0xFF0C_0C0C : 0xFFF1_EFF3,
            hairline: dark ? 0x24EB_EBEB : 0x2424_1F27,
            veil13: dark ? 0x21EB_EBEB : 0x2124_1F27,
            veil6: dark ? 0x0FEB_EBEB : 0x0F24_1F27
        )
        let coverLook = LookSnapshot(
            dark: dark,
            midnight: false,
            coversTint: true,
            page: dark ? 0xFF18_1C28 : 0xFFE9_ECF4,
            surface: dark ? 0xFF22_2838 : 0xFFF4_F6FA,
            ink: dark ? 0xFFF0_F2F8 : 0xFF1A_1F2E,
            quiet: dark ? 0xFFA8_B2C8 : 0xFF56_6078,
            accent: dark ? 0xFFD8_D0E8 : 0xFF3E_62AD,
            onAccent: dark ? 0xFF14_1210 : 0xFFFF_FFFF,
            pill: dark ? 0xFFF0_F2F8 : 0xFF1A_1F2E,
            pillInk: dark ? 0xFF18_1C28 : 0xFFE9_ECF4,
            hairline: dark ? 0x26F0_F2F8 : 0x261A_1F2E,
            veil13: dark ? 0x22F0_F2F8 : 0x221A_1F2E,
            veil6: dark ? 0x10F0_F2F8 : 0x101A_1F2E
        )
        let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
        return WidgetSnapshot(
            schemaVersion: 1,
            updatedAtMs: nowMs,
            appRunning: true,
            theme: theme,
            nowPlaying: NowPlayingSnapshot(
                songId: "sample-1",
                title: "Midnight Pretenders",
                artist: "Tomoko Aran",
                album: "Fuyu Kukan",
                albumId: "alb-1",
                source: nil,
                coverFile: nil,
                playing: true,
                buffering: false,
                durationMs: 344_000,
                positionMs: 132_000,
                positionAtMs: nowMs,
                speed: 1.0,
                favorite: true,
                remoteDevice: nil,
                coverLook: coverLook
            ),
            queue: QueueSnapshot(
                revision: "sample",
                shuffle: false,
                repeatMode: "off",
                from: "Fuyu Kukan",
                total: 9,
                upcoming: [
                    QueueRowSnapshot(index: 1, orderPos: 1, title: "I'm In Love", artist: "Tomoko Aran", durationMs: 288_000, coverFile: nil),
                    QueueRowSnapshot(index: 2, orderPos: 2, title: "Body to Body", artist: "Tomoko Aran", durationMs: 262_000, coverFile: nil),
                    QueueRowSnapshot(index: 3, orderPos: 3, title: "Lonely Night", artist: "Tomoko Aran", durationMs: 311_000, coverFile: nil),
                    QueueRowSnapshot(index: 4, orderPos: 4, title: "Slow Nights", artist: "Tomoko Aran", durationMs: 245_000, coverFile: nil),
                    QueueRowSnapshot(index: 5, orderPos: 5, title: "Hoshikuzu", artist: "Tomoko Aran", durationMs: 274_000, coverFile: nil),
                ]
            ),
            journal: JournalSnapshot(
                totalMs: 24_120_000,
                plays: 84,
                activeDays: 7,
                days: [
                    JournalDaySnapshot(label: "T", weekday: 1, ms: 2_800_000, plays: 10, isToday: false),
                    JournalDaySnapshot(label: "W", weekday: 2, ms: 4_200_000, plays: 15, isToday: false),
                    JournalDaySnapshot(label: "T", weekday: 3, ms: 1_900_000, plays: 7, isToday: false),
                    JournalDaySnapshot(label: "F", weekday: 4, ms: 5_100_000, plays: 18, isToday: false),
                    JournalDaySnapshot(label: "S", weekday: 5, ms: 3_600_000, plays: 12, isToday: false),
                    JournalDaySnapshot(label: "S", weekday: 6, ms: 2_400_000, plays: 8, isToday: false),
                    JournalDaySnapshot(label: "M", weekday: 0, ms: 4_120_000, plays: 14, isToday: true),
                ],
                topAlbums: [
                    TopAlbumSnapshot(id: "a1", source: nil, title: "Fuyu Kukan", artist: "Tomoko Aran", plays: 24, listenedMs: 6_800_000, coverFile: nil),
                    TopAlbumSnapshot(id: "a2", source: nil, title: "Mint Jams", artist: "Casiopea", plays: 18, listenedMs: 5_100_000, coverFile: nil),
                    TopAlbumSnapshot(id: "a3", source: nil, title: "Scenery", artist: "Ryo Fukui", plays: 12, listenedMs: 3_400_000, coverFile: nil),
                ],
                recentPlays: [
                    RecentPlaySnapshot(title: "Midnight Pretenders", artist: "Tomoko Aran", albumId: "a1", source: nil, playedAtMs: nowMs - 180_000, coverFile: nil),
                    RecentPlaySnapshot(title: "Domino Line", artist: "Casiopea", albumId: "a2", source: nil, playedAtMs: nowMs - 900_000, coverFile: nil),
                    RecentPlaySnapshot(title: "Early Summer", artist: "Ryo Fukui", albumId: "a3", source: nil, playedAtMs: nowMs - 2_400_000, coverFile: nil),
                ]
            )
        )
    }
}
