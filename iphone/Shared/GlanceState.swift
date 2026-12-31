import Foundation
import SwiftUI

/// What the widgets and the Live Activity show, written by the app as it changes and read by the extension.
struct GlanceState: Codable, Hashable {
    struct Colors: Codable, Hashable {
        var page: UInt32 = 0xFFF1EFF4, ink: UInt32 = 0xFF1C1A20, quiet: UInt32 = 0xFF6B6870, accent: UInt32 = 0xFFC2476B, next: UInt32 = 0xFF928F96
        /// Where a cover dissolves into the page, the Play over it, and a missing cover's plate and note.
        var edge: UInt32 = 0x8CF1EFF4, mid: UInt32 = 0xD9F1EFF4, pill: UInt32 = 0xFF1C1A20, pillInk: UInt32 = 0xFFF1EFF4, plate: UInt32 = 0xFFD5D3D9, plateEnd: UInt32 = 0xFFE4E2E8, note: UInt32 = 0xFFC2C0C6
    }
    /// A line of the lyrics and when it is sung, in seconds; before 0 for lyrics without times.
    struct Line: Codable, Hashable { var at = 0.0, text = "" }
    struct Song: Codable, Hashable { var title = "", artist = "", cover = "" }

    var title = ""
    var artist = ""
    var album = ""
    /// The cover's file in the shared folder.
    var cover = ""
    /// The same, small: the Dynamic Island leaves out a picture larger than its place there.
    var thumb = ""
    var playing = false
    var favorite = false
    var live = false
    var seconds = 0
    /// Where the song would have started, for a bar that runs by itself.
    var started = Date.distantPast
    var elapsed = 0.0
    var next: [Song] = []
    var lines: [Line] = []
    /// Said in the lyrics' place: that there are none, or a note while they are looked for.
    var sung = ""
    /// The blurred cover behind the lyrics.
    var wash = ""
    var colors = Colors()
    var words: [String: String] = [:]

    var empty: Bool { title.isEmpty }
    var span: ClosedRange<Date>? {
        guard playing, !live, seconds > 0 else { return nil }
        let end = started.addingTimeInterval(Double(seconds))
        return end > started ? started...end : nil
    }
}

/// What the shelves show, written as the app is left.
struct GlanceShelves: Codable, Hashable {
    /// What a tap plays, by its page's kind and id, and what it is drawn with.
    struct Tile: Codable, Hashable {
        var kind: Int32 = 0, id = "", name = "", covers: [String] = [], colors: [UInt32] = [], favorites = false
    }
    var profile = ""
    var mixes: [Tile] = []
    var albums: [Tile] = []
    var colors = GlanceState.Colors()
    var words: [String: String] = [:]
}

/// The folder the app and its extension share. AltStore signs the app into a group of the listener's own team,
/// under another name than the one built in, so the name is looked for where it can stand.
enum GlanceStore {
    static let folder: URL? = names.lazy.compactMap { FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: $0) }.first

    /// The names the group can have: as built, as AltStore writes it in Info.plist, and as the profile the
    /// bundle was signed with grants it (SideStore writes it only there).
    static var names: [String] {
        let built = Bundle.main.object(forInfoDictionaryKey: "NoriAppGroup") as? String
        let alt = Bundle.main.object(forInfoDictionaryKey: "ALTAppGroups") as? [String] ?? []
        let ours = (alt + granted).filter { name in built.map { name.hasPrefix($0) } ?? false }
        return (ours.isEmpty ? alt + granted : ours) + [built].compactMap { $0 }
    }

    private static var granted: [String] {
        guard let url = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision"), let data = try? Data(contentsOf: url) else { return [] }
        return groups(in: data)
    }

    /// The app groups a provisioning profile grants.
    static func groups(in profile: Data) -> [String] {
        guard let from = profile.range(of: Data("<?xml".utf8)), let to = profile.range(of: Data("</plist>".utf8), in: from.lowerBound..<profile.endIndex),
              let plist = try? PropertyListSerialization.propertyList(from: profile[from.lowerBound..<to.upperBound], format: nil) as? [String: Any] else { return [] }
        return (plist["Entitlements"] as? [String: Any])?["com.apple.security.application-groups"] as? [String] ?? []
    }

    /// The kinds of widget that stand somewhere: a file the extension adds to as one is first drawn, so the app
    /// writes nothing for widgets nobody added.
    static var shown: Set<String> {
        get { Set((folder.flatMap { try? String(contentsOf: $0.appendingPathComponent("widgets"), encoding: .utf8) } ?? "").split(separator: "\n").map(String.init)) }
        set {
            guard newValue != shown, let mark = folder?.appendingPathComponent("widgets") else { return }
            if newValue.isEmpty { try? FileManager.default.removeItem(at: mark) } else { try? newValue.sorted().joined(separator: "\n").write(to: mark, atomically: true, encoding: .utf8) }
        }
    }
    static var widgets: Bool { !shown.isEmpty }

    private static let glanceFile = snapshot("glance", GlanceState.self)
    private static let shelvesFile = snapshot("shelves", GlanceShelves.self)

    // The extension can run before the first launch after an update. Never replace a newer snapshot.
    private static func snapshot<T: Codable>(_ name: String, _ type: T.Type) -> URL? {
        guard let folder else { return nil }
        let file = folder.appendingPathComponent(name + ".plist")
        let old = folder.appendingPathComponent(name + ".json")
        guard let data = try? Data(contentsOf: old) else { return file }
        if let value = try? JSONDecoder().decode(type, from: data) {
            write(value, to: file, options: .withoutOverwriting)
        }
        if FileManager.default.fileExists(atPath: file.path) { try? FileManager.default.removeItem(at: old) }
        return file
    }

    static func read() -> GlanceState { read(glanceFile) ?? GlanceState() }
    static func write(_ state: GlanceState) { write(state, to: glanceFile) }
    static func shelves() -> GlanceShelves { read(shelvesFile) ?? GlanceShelves() }
    static func write(_ shelves: GlanceShelves) { write(shelves, to: shelvesFile) }

    private static func read<T: Decodable>(_ file: URL?) -> T? {
        guard let file, let data = try? Data(contentsOf: file) else { return nil }
        return try? PropertyListDecoder().decode(T.self, from: data)
    }

    private static func write<T: Encodable>(_ value: T, to file: URL?, options: Data.WritingOptions = .atomic) {
        guard let file else { return }
        let encoder = PropertyListEncoder()
        encoder.outputFormat = .binary
        guard let data = try? encoder.encode(value) else { return }
        try? data.write(to: file, options: options)
    }

    static func cover(_ name: String) -> UIImage? {
        guard !name.isEmpty, let folder else { return nil }
        return UIImage(contentsOfFile: folder.appendingPathComponent(name).path)
    }
}
