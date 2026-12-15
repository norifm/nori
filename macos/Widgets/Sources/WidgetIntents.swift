import AppIntents
import AppKit
import Foundation
import Security
import SwiftUI
import CryptoKit
import WidgetKit

protocol WidgetAction: AppIntent {
    var command: [String: Any] { get }
}

// macOS can fail to resolve intents for an ad hoc extension with no Team ID.
// Keep in-place actions for team-signed builds.
private let hasTeam: Bool = {
    var code: SecStaticCode?
    var info: CFDictionary?
    guard SecStaticCodeCreateWithPath(Bundle.main.bundleURL as CFURL, [], &code) == errSecSuccess, let code,
          SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess
    else { return false }
    return (info as? [String: Any])?[kSecCodeInfoTeamIdentifier as String] != nil
}()

@ViewBuilder
func widgetButton<Intent: WidgetAction, Label: View>(intent: Intent, @ViewBuilder label: () -> Label) -> some View {
    if hasTeam {
        Button(intent: intent, label: label)
    } else if let bytes = try? Data(contentsOf: WidgetCommand.keyFile), bytes.count == 32,
              let link = try? WidgetCommand.link(intent.command, key: SymmetricKey(data: bytes)) {
        Link(destination: link, label: label)
    } else {
        Link(destination: URL(string: "nori-widget://open")!, label: label)
    }
}

// MARK: - Playback & Queue Interactive Intents

struct TogglePlaybackIntent: WidgetAction {
    static let title: LocalizedStringResource = "Play or Pause"
    static let description = IntentDescription("Toggle playback in nori.")

    var command: [String: Any] { ["op": "toggle"] }

    func perform() async throws -> some IntentResult {
        if !WidgetCommand.sendCommand(command) {
            launchNoriApp()
        }
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.upNext)
        return .result()
    }
}

struct NextTrackIntent: WidgetAction {
    static let title: LocalizedStringResource = "Next Track"
    static let description = IntentDescription("Skip to the next track in nori.")

    var command: [String: Any] { ["op": "next"] }

    func perform() async throws -> some IntentResult {
        _ = WidgetCommand.sendCommand(command)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.upNext)
        return .result()
    }
}

struct PreviousTrackIntent: WidgetAction {
    static let title: LocalizedStringResource = "Previous Track"
    static let description = IntentDescription("Return to the previous track in nori.")

    var command: [String: Any] { ["op": "previous"] }

    func perform() async throws -> some IntentResult {
        _ = WidgetCommand.sendCommand(command)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.upNext)
        return .result()
    }
}

struct ToggleFavoriteIntent: WidgetAction {
    static let title: LocalizedStringResource = "Toggle Favorite"
    static let description = IntentDescription("Mark or unmark the playing track as a favorite.")

    var command: [String: Any] { ["op": "favorite"] }

    func perform() async throws -> some IntentResult {
        _ = WidgetCommand.sendCommand(command)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        return .result()
    }
}

struct JumpToQueueEntryIntent: WidgetAction {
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

    var command: [String: Any] { ["op": "jump", "revision": revision, "index": index] }

    func perform() async throws -> some IntentResult {
        _ = WidgetCommand.sendCommand(command)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.upNext)
        return .result()
    }
}

struct PlayAlbumIntent: WidgetAction {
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

    var command: [String: Any] {
        var payload: [String: Any] = [
            "op": "playAlbum",
            "id": itemId,
        ]
        if !source.isEmpty {
            payload["source"] = source
        }
        return payload
    }

    func perform() async throws -> some IntentResult {
        if !WidgetCommand.sendCommand(command) {
            launchNoriApp()
        }
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.nowPlaying)
        WidgetCenter.shared.reloadTimelines(ofKind: WidgetKind.upNext)
        return .result()
    }
}

struct OpenNoriRouteIntent: WidgetAction {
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

    var command: [String: Any] {
        var payload: [String: Any] = ["op": "open", "route": route]
        if !itemId.isEmpty { payload["id"] = itemId }
        if !source.isEmpty { payload["source"] = source }
        return payload
    }

    func perform() async throws -> some IntentResult {
        if !WidgetCommand.sendCommand(command) {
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
