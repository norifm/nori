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
