import ActivityKit
import AppIntents
import SwiftUI

/// The Live Activity's song.
struct NowActivity: ActivityAttributes {
    typealias ContentState = GlanceState
}

/// What a widget's button or a shortcut does. An audio intent runs in the app, started in the background if
/// it isn't running.
enum Command: String { case toggle, next, previous, favorite, others }

struct ToggleIntent: AudioPlaybackIntent {
    static let title: LocalizedStringResource = "Play or pause"
    static let description = IntentDescription("Plays or pauses the music in nori.")
    func perform() async throws -> some IntentResult { await Commands.run(.toggle); return .result() }
}

struct NextIntent: AudioPlaybackIntent {
    static let title: LocalizedStringResource = "Next song"
    static let description = IntentDescription("Skips to the next song in nori.")
    func perform() async throws -> some IntentResult { await Commands.run(.next); return .result() }
}

struct PreviousIntent: AudioPlaybackIntent {
    static let title: LocalizedStringResource = "Previous song"
    static let description = IntentDescription("Goes back a song in nori.")
    func perform() async throws -> some IntentResult { await Commands.run(.previous); return .result() }
}

struct FavoriteIntent: AudioPlaybackIntent {
    static let title: LocalizedStringResource = "Favorite this song"
    static let description = IntentDescription("Adds the song playing in nori to your favorites, or removes it.")
    func perform() async throws -> some IntentResult { await Commands.run(.favorite); return .result() }
}

/// A shelf's tile played.
struct PlayTileIntent: AudioPlaybackIntent {
    static let title: LocalizedStringResource = "Play"
    static let isDiscoverable = false
    @Parameter(title: "Kind") var kind: Int
    @Parameter(title: "Item") var id: String
    init() {}
    init(kind: Int, id: String) { (self.kind, self.id) = (kind, id) }
    func perform() async throws -> some IntentResult { await Commands.play(kind: kind, id: id); return .result() }
}

/// The albums shelf draws others. An audio intent too, as only those run in the app.
struct OtherAlbumsIntent: AudioPlaybackIntent {
    static let title: LocalizedStringResource = "Other albums"
    static let isDiscoverable = false
    func perform() async throws -> some IntentResult { await Commands.run(.others); return .result() }
}

#if NORI_WIDGETS
/// The extension never runs a command itself: the system runs an audio intent in the app.
enum Commands {
    static func run(_: Command) async {}
    static func play(kind: Int, id: String) async {}
}
#endif

/// ARGB as the core hands colors out.
extension Color {
    init(glance argb: UInt32) {
        self.init(.sRGB, red: Double((argb >> 16) & 0xFF) / 255, green: Double((argb >> 8) & 0xFF) / 255, blue: Double(argb & 0xFF) / 255, opacity: Double(argb >> 24) / 255)
    }
}
