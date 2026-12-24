import Foundation

/// mDNS through the system's Bonjour, for one service type: remote control's doors (announced while
/// remote control is on, looked for while "Play on" is open), devices waiting to be paired (announced
/// while this iPhone's pairing code shows, looked for while a pairing screen is open) and jams shown to
/// people nearby (looked for while Join a Jam is open). The library asks from its own threads; NetService
/// runs on the main run loop.
final class Bonjour: NSObject, NetServiceDelegate, NetServiceBrowserDelegate {
    /// What a resolved service is handed on with: its name, IPv4 addresses (JSON), port and TXT (JSON).
    typealias Found = (String, String, UInt16, String) -> Void

    static let remote = Bonjour(type: "_nori._tcp.", found: { name, hosts, port, txt in
        name.withCString { n in hosts.withCString { h in txt.withCString { nori_ios_lan_found(n, h, port, $0) } } }
    }, lost: { name in name.withCString { nori_ios_lan_lost($0) } })
    static let pairing = nearby(0, type: "_nori-pair._tcp.")
    static let jams = nearby(1, type: "_nori-jam._tcp.")

    /// The core's nearby `service` (0 pairing, 1 jams), as `nori_ios_sync_on_nearby` names it.
    private static func nearby(_ service: Int32, type: String) -> Bonjour {
        Bonjour(type: type, found: { name, hosts, port, txt in
            name.withCString { n in hosts.withCString { h in txt.withCString { nori_ios_sync_nearby_found(service, n, h, port, $0) } } }
        }, lost: { name in name.withCString { nori_ios_sync_nearby_lost(service, $0) } })
    }

    private let type: String
    private let found: Found
    private let lost: (String) -> Void
    private var announced: NetService?
    private var browser: NetServiceBrowser?
    /// Found and being resolved or resolved, by name: kept so their answers arrive.
    private var resolving: [String: NetService] = [:]

    private init(type: String, found: @escaping Found, lost: @escaping (String) -> Void) {
        self.type = type
        self.found = found
        self.lost = lost
    }

    static func start() {
        nori_ios_on_bonjour({ name, port, txt in
            let name = name.map { String(cString: $0) }
            let txt = txt.map { String(cString: $0) } ?? "{}"
            DispatchQueue.main.async { Bonjour.remote.announce(name, port, txt) }
        }, { on in
            DispatchQueue.main.async { Bonjour.remote.browse(on != 0) }
        })
        nori_ios_sync_on_nearby({ service, name, port, txt in
            let name = name.map { String(cString: $0) }
            let txt = txt.map { String(cString: $0) } ?? "{}"
            DispatchQueue.main.async { (service == 0 ? Bonjour.pairing : Bonjour.jams).announce(name, port, txt) }
        }, { service, on in
            DispatchQueue.main.async { (service == 0 ? Bonjour.pairing : Bonjour.jams).browse(on != 0) }
        })
    }

    private func announce(_ name: String?, _ port: UInt16, _ txt: String) {
        announced?.stop()
        announced = nil
        guard let name else { return }
        let service = NetService(domain: "local.", type: type, name: name, port: Int32(port))
        let fields = (try? JSONSerialization.jsonObject(with: Data(txt.utf8))) as? [String: String] ?? [:]
        service.setTXTRecord(NetService.data(fromTXTRecord: fields.mapValues { Data($0.utf8) }))
        service.publish()
        announced = service
    }

    private func browse(_ on: Bool) {
        browser?.stop()
        browser = nil
        resolving.values.forEach { $0.stop() }
        resolving = [:]
        guard on else { return }
        let b = NetServiceBrowser()
        b.delegate = self
        b.searchForServices(ofType: type, inDomain: "local.")
        browser = b
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didFind service: NetService, moreComing: Bool) {
        resolving[service.name] = service
        service.delegate = self
        service.resolve(withTimeout: 5)
    }

    func netServiceBrowser(_ browser: NetServiceBrowser, didRemove service: NetService, moreComing: Bool) {
        resolving[service.name] = nil
        lost(service.name)
    }

    /// Every IPv4 address it resolved to goes to the core, which tries those on this iPhone's network first.
    func netServiceDidResolveAddress(_ sender: NetService) {
        let hosts = (sender.addresses ?? []).compactMap(Bonjour.ipv4)
        guard !hosts.isEmpty else { return }
        let text = { (object: Any) in (try? JSONSerialization.data(withJSONObject: object)).flatMap { String(data: $0, encoding: .utf8) } }
        let fields = Bonjour.fields(sender.txtRecordData() ?? Data())
        found(sender.name, text(hosts) ?? "[]", UInt16(sender.port), text(fields) ?? "{}")
    }

    /// A TXT record's keys and values. Read here because `NetService.dictionary(fromTXTRecord:)` holds a
    /// null for a key sent without a value, which Swift cannot bridge: one such device nearby ended the app.
    private static func fields(_ txt: Data) -> [String: String] {
        var (fields, rest) = ([String: String](), txt[...])
        while let length = rest.popFirst() {
            let field = rest.prefix(Int(length))
            rest = rest.dropFirst(Int(length))
            let key = field.prefix { $0 != UInt8(ascii: "=") }
            // The first of a repeated key counts (RFC 6763, 6.4).
            guard let name = String(data: key, encoding: .utf8), !name.isEmpty, fields[name] == nil else { continue }
            fields[name] = String(data: field.dropFirst(key.count + 1), encoding: .utf8)
        }
        return fields
    }

    /// An IPv4 socket address as text.
    private static func ipv4(_ address: Data) -> String? {
        guard address.count >= MemoryLayout<sockaddr_in>.size else { return nil }
        var sin = sockaddr_in()
        _ = withUnsafeMutableBytes(of: &sin) { address.copyBytes(to: $0, count: MemoryLayout<sockaddr_in>.size) }
        guard sin.sin_family == sa_family_t(AF_INET) else { return nil }
        var text = [CChar](repeating: 0, count: Int(INET_ADDRSTRLEN))
        guard inet_ntop(AF_INET, &sin.sin_addr, &text, socklen_t(INET_ADDRSTRLEN)) != nil else { return nil }
        return String(cString: text)
    }
}
