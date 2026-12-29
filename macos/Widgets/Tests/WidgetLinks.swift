#if os(macOS)
import AppKit
#endif
#if canImport(CryptoKit)
import CryptoKit
#else
import Crypto
#endif
import Foundation

@main
struct WidgetLinksTest {
    static func main() throws {
        #if os(macOS)
        var registration = WidgetHostRegistration()
        guard let config = registration.takeConfiguration() else {
            preconditionFailure("first reload must launch the widget host")
        }
        precondition(config.createsNewApplicationInstance)
        precondition(config.arguments == ["--register"])
        precondition(!config.activates && !config.addsToRecentItems)
        // Both subsequent updates and the launch-error fallback use the ordinary reload path.
        precondition(registration.takeConfiguration() == nil)
        #endif

        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: root) }
        setenv("NORI_WIDGET_DIR", root.path, 1)

        precondition(WidgetCommand.directory.path == root.path)
        precondition(WidgetCommand.loadKey() == nil)
        // Bare open link works even before a session key exists.
        precondition(WidgetCommand.classify(WidgetCommand.openURL.absoluteString, key: nil)?.0 == .openApp)

        let key = SymmetricKey(size: .bits256)
        precondition(WidgetCommand.publish(key))
        let attributes = try FileManager.default.attributesOfItem(atPath: WidgetCommand.keyFile.path)
        precondition(attributes[.posixPermissions] as? Int == 0o600)
        guard let widgetKey = WidgetCommand.loadKey() else {
            preconditionFailure("expected published key to load")
        }
        precondition(widgetKey == key)

        let command = ["op": "playAlbum", "id": "冬?x=1&y=two+three", "source": "local"]
        let url = try WidgetCommand.link(command, key: widgetKey).absoluteString
        precondition(WidgetCommand.decode(url, key: key) as? [String: String] == command)
        precondition(!url.contains("playAlbum"))
        precondition(WidgetCommand.decode("nori-widget://command?op=toggle", key: key) == nil)
        let altered = url.replacingOccurrences(of: "data=", with: "data=AAAA")
        precondition(WidgetCommand.decode(altered, key: key) == nil)
        precondition(WidgetCommand.classify(altered, key: key) == nil)
        precondition(WidgetCommand.classify("nori-widget://command?op=toggle", key: key) == nil)

        // Verify background vs app-opening delivery classification for every widget action.
        precondition(WidgetCommand.classify(WidgetCommand.openURL.absoluteString, key: key)?.0 == .openApp)
        for op in ["toggle", "play", "playAlbum"] {
            let link = try WidgetCommand.link(["op": op], key: key).absoluteString
            let classified = WidgetCommand.classify(link, key: key)
            precondition(classified?.0 == .backgroundOrLaunch)
            precondition(classified?.1?["op"] as? String == op)
        }
        for op in ["pause", "next", "previous", "favorite", "jump"] {
            let link = try WidgetCommand.link(["op": op], key: key).absoluteString
            let classified = WidgetCommand.classify(link, key: key)
            precondition(classified?.0 == .backgroundOnly)
            precondition(classified?.1?["op"] as? String == op)
        }
        let openRoute = try WidgetCommand.link(["op": "open", "route": "album", "id": "alb-1"], key: key).absoluteString
        let openClassified = WidgetCommand.classify(openRoute, key: key)
        precondition(openClassified?.0 == .openRoute)
        precondition(openClassified?.1?["route"] as? String == "album")

        let unknown = try WidgetCommand.link(["op": "unknown"], key: key).absoluteString
        precondition(WidgetCommand.classify(unknown, key: key) == nil)

        let next = SymmetricKey(size: .bits256)
        precondition(WidgetCommand.publish(next))
        let replacement = WidgetCommand.loadKey()
        precondition(replacement == next)
        precondition(WidgetCommand.decode(url, key: next) == nil)
        precondition(WidgetCommand.classify(url, key: next) == nil)
    }
}
