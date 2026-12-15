import CryptoKit
import Foundation

@main
struct WidgetLinksTest {
    static func main() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: root) }
        setenv("NORI_WIDGET_DIR", root.path, 1)

        let key = SymmetricKey(size: .bits256)
        precondition(WidgetCommand.directory.path == root.path)
        precondition(WidgetCommand.publish(key))
        let attributes = try FileManager.default.attributesOfItem(atPath: WidgetCommand.keyFile.path)
        precondition(attributes[.posixPermissions] as? Int == 0o600)
        let widgetKey = SymmetricKey(data: try Data(contentsOf: WidgetCommand.keyFile))
        let command = ["op": "playAlbum", "id": "冬?x=1&y=two+three", "source": "local"]
        let url = try WidgetCommand.link(command, key: widgetKey).absoluteString
        precondition(WidgetCommand.decode(url, key: key) as? [String: String] == command)
        precondition(!url.contains("playAlbum"))
        precondition(WidgetCommand.decode("nori-widget://command?op=toggle", key: key) == nil)
        let altered = url.replacingOccurrences(of: "data=", with: "data=AAAA")
        precondition(WidgetCommand.decode(altered, key: key) == nil)

        let next = SymmetricKey(size: .bits256)
        precondition(WidgetCommand.publish(next))
        let replacement = SymmetricKey(data: try Data(contentsOf: WidgetCommand.keyFile))
        precondition(replacement == next)
        precondition(WidgetCommand.decode(url, key: next) == nil)
    }
}
