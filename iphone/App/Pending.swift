import SwiftUI

// Temporary stand-in declarations for screens and subsystems added in later PRs of this stack.
// Each following PR removes its section; the final PR removes this file.

// MARK: - Player (next PR)

@MainActor
@Observable
final class PlayerSheet {
    static let shared = PlayerSheet()
    let progress = Mover(0)
    var miniCover = CGRect.zero
    var miniTop: CGFloat = 0
    var screen = CGSize(width: 390, height: 844)
    var isOpen = false
    var stands: Bool { isOpen }
    var shown: Bool { isOpen }
    var coverInFlight: Bool { false }
    func open() { isOpen = true }
    func close() { isOpen = false }
    func drag(_ d: CGFloat) {}
    func release(_ velocity: CGFloat) {}
}

struct PlayerLayer: View {
    let push: (Route) -> Void
    var body: some View { EmptyView() }
}

enum Player { enum Panel { case art, lyrics, queue } }

@Observable
final class PanelAsked {
    static let shared = PanelAsked()
    var panel: Player.Panel?
}

struct SleevePlace: Equatable {
    static let rise = Space.titleRise + 98
    var rect: CGRect
    var across = false
    var side: CGFloat { max(rect.width, rect.height) }
}

final class SleevePicture {
    static let px = 1200
    let cover: String
    let sharp: Image
    init(_ cover: String, _ image: UIImage) { (self.cover, self.sharp) = (cover, Image(uiImage: image)) }
    func soft(_ band: [Float]?) -> Image { sharp }
}

struct SoftSleeve<Content: View>: View {
    let place: SleevePlace
    var blur: CGFloat = 1
    @ViewBuilder let content: (Bool) -> Content
    var body: some View { content(false) }
}

struct SleeveShade: View { var body: some View { EmptyView() } }

@Observable
final class SleeveDeck {
    static let shared = SleeveDeck()
    var look: Look?
    func follow(_ now: Now, _ beside: (before: Item?, after: Item?, restarts: Bool)) {}
    func dress(_ key: String, in url: String) {}
    func dyed() {}
}

final class SleeveLoop {
    static let shared = SleeveLoop()
    var present = false
    var touching = false
}

struct LoadingDots: View { var dot: CGFloat = 6; var body: some View { EmptyView() } }

struct LyricWords {
    let synced = false, byWord = false, offset = 0, timing = "", origin = ""
    let plugin: String? = nil
    static func shown(_ song: String) -> LyricWords? { nil }
}

@Observable
final class Casts {
    static let shared = Casts()
    func read() async {}
}

struct JamButton: View {
    var size: CGFloat = 24
    var body: some View { EmptyView() }
}

extension View {
    func dragsSheet(_ on: Bool = true, across: ((DragGesture.Value, Bool) -> Void)? = nil) -> some View { self }
}

struct JamAudioButton: View {
    let audio: Int, size: CGFloat, side: CGFloat
    var speaker = false
    var body: some View { EmptyView() }
}

// MARK: - Settings, profiles, sync and sound (PR 8)

struct SettingsRoot: View { var body: some View { EmptyView() } }

struct SettingsGroupPage: View {
    let page: String
    var body: some View { EmptyView() }
}

enum SettingWords {
    static func page(_ key: String) -> (name: String, detail: String) { (key, "") }
    static func title(_ key: String) -> String { key }
}

struct SettingsScroll<Content: View>: View {
    @ViewBuilder let content: () -> Content
    var body: some View { ScrollView { VStack(alignment: .leading, spacing: 18) { content() }.padding(.horizontal, Space.gutter) } }
}

private struct SoughtKey: EnvironmentKey { static let defaultValue: String? = nil }
extension EnvironmentValues {
    var sought: String? { get { self[SoughtKey.self] } set { self[SoughtKey.self] = newValue } }
}

struct EqualizerPage: View { var body: some View { EmptyView() } }

struct Profile: Identifiable {
    let id: String, name: String, active: Bool, listed: Bool, waits: Bool
    init(_ d: [String: Any]) {
        id = d["id"] as? String ?? ""
        name = d["name"] as? String ?? ""
        active = d["active"] as? Bool ?? false
        listed = d["listed"] as? Bool ?? true
        waits = d["waits"] as? Bool ?? false
    }
    static func all() -> [Profile] { [] }
}

struct ProfileMark: View {
    let profile: Profile, side: CGFloat
    var body: some View { EmptyView() }
}

struct ProfileLine<End: View>: View {
    let profile: Profile
    let tap: () -> Void
    @ViewBuilder let end: () -> End
    init(profile: Profile, tap: @escaping () -> Void, @ViewBuilder end: @escaping () -> End = { EmptyView() }) {
        (self.profile, self.tap, self.end) = (profile, tap, end)
    }
    var body: some View { EmptyView() }
}

extension Nori { func pick(_ profile: Profile) {} }

struct ProfilesPage: View { var body: some View { EmptyView() } }
struct UnopenedPage: View { let name: String, reason: String; var body: some View { EmptyView() } }
struct ProvidersPage: View { var body: some View { EmptyView() } }
struct LoginPage: View { let kind: String; var editing: String? = nil; var body: some View { EmptyView() } }
struct YourDevicesPage: View { var body: some View { EmptyView() } }
struct PairPage: View { let link: String; var body: some View { EmptyView() } }
struct SyncUpgrade: View { let open: () -> Void; var body: some View { EmptyView() } }
struct Welcome: View { var body: some View { EmptyView() } }
struct SetupPages: View { var body: some View { EmptyView() } }

struct SignInAsk: Identifiable, Equatable {
    let id = UUID()
    let profile: String
    let url: String
}
struct SignInOffer: Equatable { let id: String }
struct SignInOffered: ViewModifier { func body(content: Content) -> some View { content } }
struct SignInPage: View { let ask: SignInAsk; var body: some View { EmptyView() } }
struct CodeSheet: View { let ask: SignInAsk; var body: some View { EmptyView() } }
func signInDue(_ id: String? = nil) {}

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
    var knocking: [Person] = []
    var asks: [Asked] = []
    func read() async {}
    func does(_ ask: Ask) {}
    func admit(_ id: String, _ yes: Bool) {}
}

struct PluginItems: View {
    let of: [String: Any], done: () -> Void
    static func song(_ pick: SongPick) -> [String: Any] { [:] }
    static func collection(_ item: Item) -> [String: Any]? { nil }
    var body: some View { EmptyView() }
}

struct PluginInfo: View { let pick: SongPick; var body: some View { EmptyView() } }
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
