#if canImport(CryptoKit)
import CryptoKit
#else
import Crypto
#endif
import Foundation

/// Shared by the extension and the desktop's WidgetKit bridge.
enum WidgetCommand {
    static var directory: URL {
        if let custom = ProcessInfo.processInfo.environment["NORI_WIDGET_DIR"], !custom.isEmpty {
            return URL(fileURLWithPath: custom, isDirectory: true)
        }
        let home = FileManager.default.homeDirectoryForCurrentUser
        #if NORI_DESKTOP
        return home.appendingPathComponent("Library/Containers/dev.nori.desktop.widgets/Data/tmp")
        #else
        return home.appendingPathComponent("tmp")
        #endif
    }

    static var keyFile: URL { directory.appendingPathComponent("widget.key") }

    static let openURL = URL(string: "nori-widget://open")!

    enum Delivery: Equatable {
        /// Brings nori forward (launching it if closed) without a route command.
        case openApp
        /// Sends a route command and brings nori forward (or launches it).
        case openRoute
        /// Sends a control command silently; launches nori only if nori is not running.
        case backgroundOrLaunch
        /// Sends a control command silently; never opens or launches nori.
        case backgroundOnly
    }

    static func loadKey() -> SymmetricKey? {
        guard let bytes = try? Data(contentsOf: keyFile), bytes.count == 32 else { return nil }
        return SymmetricKey(data: bytes)
    }

    // Publish a complete key before asking WidgetKit to rebuild its links.
    static func publish(_ key: SymmetricKey) -> Bool {
        let temp = directory.appendingPathComponent(UUID().uuidString)
        let data = key.withUnsafeBytes { Data($0) }
        guard FileManager.default.createFile(atPath: temp.path, contents: data, attributes: [.posixPermissions: 0o600])
        else { return false }
        if rename(temp.path, keyFile.path) == 0 { return true }
        try? FileManager.default.removeItem(at: temp)
        return false
    }

    // Other apps can open the same scheme. Only accept commands sealed locally for this session.
    static func link(_ payload: [String: Any], key: SymmetricKey) throws -> URL {
        let data = try JSONSerialization.data(withJSONObject: payload)
        let box = try AES.GCM.seal(data, using: key)
        var url = URLComponents()
        url.scheme = "nori-widget"
        url.host = "command"
        url.queryItems = [URLQueryItem(name: "data", value: box.combined?.base64EncodedString())]
        guard let link = url.url else { throw URLError(.badURL) }
        return link
    }

    static func decode(_ url: String, key: SymmetricKey) -> [String: Any]? {
        guard url.utf8.count <= 24_000, let parts = URLComponents(string: url),
              parts.scheme == "nori-widget", parts.host == "command",
              let value = parts.queryItems?.first(where: { $0.name == "data" })?.value,
              let data = Data(base64Encoded: value),
              let box = try? AES.GCM.SealedBox(combined: data),
              let clear = try? AES.GCM.open(box, using: key)
        else { return nil }
        return try? JSONSerialization.jsonObject(with: clear) as? [String: Any]
    }

    static func classify(_ url: String, key: SymmetricKey?) -> (Delivery, [String: Any]?)? {
        guard url.utf8.count <= 24_000, let parts = URLComponents(string: url),
              parts.scheme == "nori-widget"
        else { return nil }
        if parts.host == "open" {
            return (.openApp, nil)
        }
        guard let key, let command = decode(url, key: key),
              let op = command["op"] as? String
        else { return nil }
        switch op {
        case "open":
            return (.openRoute, command)
        case "toggle", "play", "playAlbum":
            return (.backgroundOrLaunch, command)
        case "pause", "next", "previous", "favorite", "jump":
            return (.backgroundOnly, command)
        default:
            return nil
        }
    }

#if canImport(Darwin)  // The links' test also runs on Linux, which has other socket types.
    /// Sends a single JSON line command to the running nori desktop app over the container socket.
    @discardableResult
    static func sendCommand(_ payload: [String: Any]) -> Bool {
        guard let data = try? JSONSerialization.data(withJSONObject: payload),
              var line = String(data: data, encoding: .utf8)
        else { return false }
        line.append("\n")

        let path = directory.appendingPathComponent("w.sock").path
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
#endif
}
