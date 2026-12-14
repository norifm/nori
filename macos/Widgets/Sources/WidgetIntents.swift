import AppIntents
import AppKit
import Foundation
import WidgetKit

// MARK: - Playback & Queue Interactive Intents

struct TogglePlaybackIntent: AppIntent {
    static let title: LocalizedStringResource = "Play or Pause"
    static let description = IntentDescription("Toggle playback in nori.")

    func perform() async throws -> some IntentResult {
        if !WidgetStore.sendCommand(["op": "toggle"]) {
            launchNoriApp()
        }
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.upNext)
        return .result()
    }
}

struct NextTrackIntent: AppIntent {
    static let title: LocalizedStringResource = "Next Track"
    static let description = IntentDescription("Skip to the next track in nori.")

    func perform() async throws -> some IntentResult {
        _ = WidgetStore.sendCommand(["op": "next"])
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.upNext)
        return .result()
    }
}

struct PreviousTrackIntent: AppIntent {
    static let title: LocalizedStringResource = "Previous Track"
    static let description = IntentDescription("Return to the previous track in nori.")

    func perform() async throws -> some IntentResult {
        _ = WidgetStore.sendCommand(["op": "previous"])
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.upNext)
        return .result()
    }
}

struct ToggleFavoriteIntent: AppIntent {
    static let title: LocalizedStringResource = "Toggle Favorite"
    static let description = IntentDescription("Mark or unmark the playing track as a favorite.")

    func perform() async throws -> some IntentResult {
        _ = WidgetStore.sendCommand(["op": "favorite"])
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        return .result()
    }
}

struct JumpToQueueEntryIntent: AppIntent {
    static let title: LocalizedStringResource = "Jump to Queue Entry"
    static let description = IntentDescription("Play a specific track from the current queue.")

    @Parameter(title: "Queue Revision")
    var revision: String

    @Parameter(title: "Queue Index")
    var index: Int

    init() {
        self.revision = ""
        self.index = 0
    }

    init(revision: String, index: Int) {
        self.revision = revision
        self.index = index
    }

    func perform() async throws -> some IntentResult {
        _ = WidgetStore.sendCommand(["op": "jump", "revision": revision, "index": index])
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.upNext)
        return .result()
    }
}

struct PlayAlbumIntent: AppIntent {
    static let title: LocalizedStringResource = "Play Album"
    static let description = IntentDescription("Start playing an album in nori.")

    @Parameter(title: "Item ID")
    var itemId: String

    @Parameter(title: "Source")
    var source: String

    init() {
        self.itemId = ""
        self.source = ""
    }

    init(albumId: String, source: String?) {
        self.itemId = albumId
        self.source = source ?? ""
    }

    func perform() async throws -> some IntentResult {
        var payload: [String: Any] = [
            "op": "playAlbum",
            "id": itemId,
        ]
        if !source.isEmpty {
            payload["source"] = source
        }
        if !WidgetStore.sendCommand(payload) {
            launchNoriApp()
        }
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.upNext)
        return .result()
    }
}

struct OpenNoriRouteIntent: AppIntent {
    static let title: LocalizedStringResource = "Open in nori"
    static let description = IntentDescription("Bring nori forward and open a page.")

    @Parameter(title: "Route")
    var route: String

    @Parameter(title: "Item ID")
    var itemId: String

    @Parameter(title: "Source")
    var source: String

    init() {
        self.route = "player"
        self.itemId = ""
        self.source = ""
    }

    init(route: String, itemId: String = "", source: String? = nil) {
        self.route = route
        self.itemId = itemId
        self.source = source ?? ""
    }

    func perform() async throws -> some IntentResult {
        var payload: [String: Any] = ["op": "open", "route": route]
        if !itemId.isEmpty { payload["id"] = itemId }
        if !source.isEmpty { payload["source"] = source }
        if !WidgetStore.sendCommand(payload) {
            launchNoriApp()
        }
        return .result()
    }
}

// MARK: - App Launcher Helper

private func launchNoriApp() {
    guard let appURL = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "dev.nori.desktop") else {
        return
    }
    let config = NSWorkspace.OpenConfiguration()
    config.activates = true
    NSWorkspace.shared.openApplication(at: appURL, configuration: config, completionHandler: nil)
}
