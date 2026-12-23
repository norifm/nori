import SwiftUI

// Temporary stand-in declarations for screens and subsystems added in later PRs of this stack.
// Each following PR removes its section; the final PR removes this file.

// MARK: - Downloads, plugins, jam and support (PR 9)

@Observable
final class Downloads {
    static let shared = Downloads()
    struct Mark: Equatable {
        enum Phase: Equatable { case downloading, waiting, failed, done }
        let phase: Phase, share: Double?
        var fill: DownloadRing.Fill { phase != .downloading ? .waiting : share.map { .share($0) } ?? .unknown }
    }
    var marks: [String: Mark] = [:]
    var read = false
    var turn = 0
    var active: Bool { false }
    func follow() async {}
    func forget() {}
}

struct DownloadRing: View {
    enum Fill: Equatable { case waiting, unknown, share(Double) }
    let fill: Fill
    var side: CGFloat = 24
    var body: some View { EmptyView() }
}

struct DownloadMark: View { let item: Item; var body: some View { EmptyView() } }
struct StopRing: View { let fill: DownloadRing.Fill; var stops = true; var side: CGFloat = 40; let stop: () -> Void; var body: some View { EmptyView() } }
struct WorkCard: View { let open: () -> Void; var body: some View { EmptyView() } }
struct DownloadQueuePage: View { var body: some View { EmptyView() } }

@Observable
final class HostedJam {
    static let shared = HostedJam()
    struct Person: Identifiable { let id: String, name: String, role: String }
    struct Asked: Identifiable {
        let id = UUID()
        let request: UInt64
    }
    var on = false
    var joined = 0
    var call: String? = nil
    var line = ""
    var start = ""
    var knocking: [Person] = []
    var asks: [Asked] = []
    func read() async {}
    func does(_ ask: Ask) {}
    func admit(_ id: String, _ yes: Bool) {}
}

struct Avatar: View { let name: String; let side: CGFloat; var body: some View { EmptyView() } }
struct JamKnocks: View {
    init(_ who: [(id: String, name: String)], side: CGFloat = 40) {}
    var body: some View { EmptyView() }
}
struct PersonRow<End: View>: View {
    let name: String; var said: String? = nil; var line: String? = nil; var side: CGFloat = 40
    @ViewBuilder let end: () -> End
    var body: some View { EmptyView() }
}
struct JamPeople: View { let open: (JamSheet.Way) -> Void; var body: some View { EmptyView() } }
struct JamRequests: View { var body: some View { EmptyView() } }
struct JamSheet: View {
    enum Way: Identifiable { case start, invite, settings, join; var id: Self { self } }
    let way: Way
    var body: some View { EmptyView() }
}

struct PluginItems: View {
    let of: [String: Any], done: () -> Void
    static func song(_ pick: SongPick) -> [String: Any] { [:] }
    static func collection(_ item: Item) -> [String: Any]? { nil }
    var body: some View { EmptyView() }
}

struct PluginInfo: View { let pick: SongPick; var body: some View { EmptyView() } }
struct PluginDevices: View { var body: some View { EmptyView() } }
struct PluginStatus: View { let song: String; var body: some View { EmptyView() } }
struct Plugin: Identifiable {
    let id: String
    static func read() async -> ([Plugin], Bool) { ([], false) }
}
struct Preview: Identifiable {
    struct Card { let id: String }
    let id = UUID()
    let card = Card(id: "")
    static func of(_ d: [String: Any]) async -> Preview? { nil }
}
struct InstallSheet: View {
    let preview: Preview
    var installed: () -> Void = {}
    var body: some View { EmptyView() }
}
struct PluginMark: View {
    let id: String, name: String
    var side: CGFloat = 34, glyph: [GlyphPart]? = nil
    var body: some View { EmptyView() }
}
struct PluginsPage: View { var body: some View { EmptyView() } }
struct PluginPage: View { let id: String, sub: String?; var body: some View { EmptyView() } }
struct GetPluginsPage: View { var body: some View { EmptyView() } }
struct PluginReposPage: View { var body: some View { EmptyView() } }
enum PluginFiles { static func open(_ url: URL) {} }

struct SupportPage: View { var body: some View { EmptyView() } }
struct ThanksOverlay: View { var body: some View { EmptyView() } }

// MARK: - Widgets and Glance (PR 10)

final class Glance {
    static let shared = Glance()
    func show(_ now: Now) {}
    func lyricsCame(_ song: String) {}
    func countWidgets() {}
    func shelves(others: Bool = false) {}
    func settingChanged() {}
}
