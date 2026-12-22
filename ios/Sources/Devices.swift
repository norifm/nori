import AVKit
import MediaPlayer
import UIKit

/// The system's output picker, which has no call of its own: its button is pressed on the caller's behalf.
final class OutputPicker {
    private let picker = AVRoutePickerView()

    /// Puts the picker into `host`, where it must be for its button to answer, out of sight.
    func attach(to host: UIView) {
        picker.alpha = 0.011
        // Out of sight and out of the way: the host's own touches are its own.
        picker.isUserInteractionEnabled = false
        picker.frame = CGRect(x: 0, y: 0, width: 44, height: 44)
        host.addSubview(picker)
    }

    func show() {
        picker.subviews.compactMap { $0 as? UIButton }.first?.sendActions(for: .touchUpInside)
    }
}

/// The player's output button, as Android's sheet and in the song menu's look: this iPod and the account's
/// other devices with nori, each with what it plays, the one playing ticked; then the iPod's own outputs
/// (the system's picker) and joining someone's jam. A tap on a device moves the music there. Open, the
/// other devices are followed.
final class DevicesSheet: Sheet {
    private let outputs = OutputPicker()

    private let openPage: (UIViewController) -> Void
    init(openPage: @escaping (UIViewController) -> Void) {
        self.openPage = openPage
        super.init(Say.playOn)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        outputs.attach(to: view)
        NotificationCenter.default.addObserver(self, selector: #selector(read), name: .noriDevices, object: nil)
        read()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        nori_ios_remote_watch(1)
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        nori_ios_remote_watch(0)
        (presentingViewController as? PlayerCard)?.changed()
    }

    @objc private func read() {
        let d = takenJSON(nori_ios_remote_devices()) as? [String: Any] ?? [:]
        let devices = d["devices"] as? [[String: Any]] ?? []
        refill {
            if Core.shared.now.remote {
                add(Say.thisIPod, glyph: Glyph.device(0, 20), checked: d["here"] as? Bool ?? true) { "".withCString { nori_ios_remote_pick($0) } }
                for device in devices {
                    let song = [device["title"] as? String, device["artist"] as? String].compactMap { $0 }.filter { !$0.isEmpty }
                    let playing = device["playing"] as? Bool ?? false
                    let line = Say.refused(device["refused"] as? Int ?? 0) ?? (playing && !song.isEmpty ? song.joined(separator: " · ") : Say.deviceIdle)
                    let id = device["id"] as? String ?? ""
                    add(device["name"] as? String ?? "", subtitle: line, glyph: Glyph.device(device["kind"] as? Int ?? 0, 20),
                        checked: device["active"] as? Bool == true) { id.withCString { nori_ios_remote_pick($0) } }
                }
            }
            add(Say.output, glyph: Glyph.output(OutputLook.now().glyph, 20), more: true, stays: true) { [weak self] in self?.outputs.show() }
            let open = openPage
            if SyncView.read().on {
                add(Say.syncPair, glyph: Glyph.draw(Iconoir.plus, 20), more: true) { open(PairPage()) }
            }
            add(Say.yourDevices, glyph: Glyph.device(1, 20), more: true) { open(YourDevicesPage()) }
            add(Say.joinJam, glyph: Glyph.jam, more: true, stays: true) { [weak self] in
                if let self { JamJoin.ask(from: self) }
            }
            // This iPod's Home from its downloads alone: offered once something is downloaded, and while it is on.
            if Core.shared.now.offline {
                add(Say.offlineMode, checked: SettingsPage.offline, stays: true) { [weak self] in
                    SettingsPage.offline.toggle()
                    self?.read()
                }
            }
        }
    }

}

/// Join a Jam, as Android's: the jams shown to people nearby (looked for while it is open), then a pasted
/// invite link.
final class JoinJamSheet: Sheet {
    init() { super.init(Say.joinJam) }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        NotificationCenter.default.addObserver(self, selector: #selector(read), name: .noriSync, object: nil)
        read()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        nori_ios_sync_jam_look(1)
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        nori_ios_sync_jam_look(0)
    }

    @objc private func read() {
        let jams = SyncView.read().nearbyJams
        refill {
            for jam in jams {
                let link = jam["link"] as? String ?? ""
                add(Say.nearbyJam(jam["host"] as? String ?? ""), glyph: Glyph.draw(Iconoir.antennaSignal, 20)) { JamJoin.join(link) }
            }
            add(Say.pasteInviteLink, glyph: Glyph.jam, stays: true) { [weak self] in
                if let self { JamJoin.paste(from: self) }
            }
        }
    }
}

/// Joining someone's jam with the invite link its host sent: the guest profile opens once joined
/// (`Core`'s report 20).
enum JamJoin {
    /// Join a Jam: the jams nearby, or a pasted link.
    static func ask(from host: UIViewController) {
        JoinJamSheet().show(from: host)
    }

    static func paste(from host: UIViewController) {
        let ask = UIAlertController(title: Say.joinJam, message: Say.joinJamHow, preferredStyle: .alert)
        ask.view.tintColor = .black
        ask.addTextField { field in
            field.placeholder = Say.inviteLink
            field.keyboardType = .URL
            field.autocapitalizationType = .none
            field.autocorrectionType = .no
            field.returnKeyType = .join
        }
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        ask.addAction(UIAlertAction(title: Say.join, style: .default) { _ in
            join(ask.textFields?.first?.text ?? "")
        })
        host.present(ask, animated: true)
    }

    /// Joins the jam `link` invites to (an https invite, or the app's own nori:// one).
    static func join(_ link: String) {
        switch link.withCString({ l in Say.jamGuest.withCString { nori_ios_jam_join(l, $0) } }) {
        case NORI_JOIN_STARTED: Toast.show(Say.joining)
        case NORI_JOIN_NOT_AN_INVITE: Toast.show(Say.notAnInvite)
        case NORI_JOIN_OWN: Toast.show(Say.ownJam)
        case NORI_JOIN_ENDED: Toast.show(Say.jamInviteEnded)
        case NORI_JOIN_CLOSED: Core.shared.linkWaiting = link
        case NORI_JOIN_FAILED: Toast.show(Say.failed)
        default: break
        }
    }
}

/// mDNS through the system's Bonjour, for one service type: remote control's doors (announced while
/// remote control is on, looked for while "Play on" is open), devices waiting to be paired (announced
/// while this iPod's pairing code shows, looked for while a pairing screen is open) and jams shown to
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

    /// Every IPv4 address it resolved to goes to the core, which tries those on this iPod's network first.
    func netServiceDidResolveAddress(_ sender: NetService) {
        let hosts = (sender.addresses ?? []).compactMap(Bonjour.ipv4)
        guard !hosts.isEmpty else { return }
        let text = { (object: Any) in (try? JSONSerialization.data(withJSONObject: object)).flatMap { String(data: $0, encoding: .utf8) } }
        let fields = NetService.dictionary(fromTXTRecord: sender.txtRecordData() ?? Data())
            .compactMapValues { String(data: $0, encoding: .utf8) }
        found(sender.name, text(hosts) ?? "[]", UInt16(sender.port), text(fields) ?? "{}")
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

/// The system volume slider, kept in the window so it stays connected to the output route. Hidden, as one
/// that counts as shown would take the place of the system's volume popup.
final class SystemVolume {
    private let view = MPVolumeView(frame: CGRect(x: -200, y: -200, width: 100, height: 40))

    init(in window: UIWindow) {
        view.isHidden = true
        view.isUserInteractionEnabled = false
        window.addSubview(view)
        view.layoutIfNeeded()
    }

    func set(_ fraction: Float) {
        guard let slider = view.subviews.lazy.compactMap({ $0 as? UISlider }).first else { return }
        slider.setValue(min(1, max(0, fraction)), animated: false)
        slider.sendActions(for: .valueChanged)
    }
}
