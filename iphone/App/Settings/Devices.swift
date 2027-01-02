import AVFoundation
import SwiftUI

/// Where sync stands (`nori_ios_sync_state`).
struct SyncState {
    let d: [String: Any]
    static func read() -> SyncState { SyncState(d: takenValue(nori_ios_sync_state()) as? [String: Any] ?? [:]) }
    /// In a group, and talking to it.
    var paired: Bool { on && d["paired"] as? Bool ?? false }
    var on: Bool { d["on"] as? Bool ?? true }
    /// The user's own sync server in use; nil for nori's. `serverFixed`: other devices meet there, so it stays until unpaired.
    var ownServer: String? { d["ownServer"] as? String }
    var serverFixed: Bool { d["serverFixed"] as? Bool ?? false }
    var authKey: String { d["authKey"] as? String ?? "" }
    var shows: Bool { d["opens"] as? String ?? "Show" == "Show" }
    var keepsCopy: Bool { d["keepsCopy"] as? Bool ?? true }
    var synced: [String] { d["synced"] as? [String] ?? [] }
    /// This iPhone in its group, as `devices` lists the others.
    var me: [String: Any]? { d["me"] as? [String: Any] }
    var devices: [[String: Any]] { d["devices"] as? [[String: Any]] ?? [] }
    var nearby: [[String: Any]] { d["nearby"] as? [[String: Any]] ?? [] }
    var jams: [[String: Any]] { d["nearbyJams"] as? [[String: Any]] ?? [] }
    var offers: [[String: String]] { d["offers"] as? [[String: String]] ?? [] }
    /// How the server stands.
    var words: String { Say.syncState(d["state"] as? String ?? "", refused: d["refused"] as? String, retryMs: (d["retryMs"] as? NSNumber)?.int64Value) }
    /// The plugins the synced profiles play from that are not here; one from a file no repo has.
    var needed: [(id: String, file: Bool)] { (d["needed"] as? [[String: Any]] ?? []).map { ($0["id"] as? String ?? "", $0["file"] as? Bool ?? false) } }
    var pairing: [String: Any] { d["pairing"] as? [String: Any] ?? [:] }
    var step: String { d["pairing"] as? String ?? "" }
}

/// The sync server as a screen edits it: which is picked, and the address and key typed for the user's own. Nothing
/// counts until `keep` takes it, so a server picked with no address yet is nobody's.
@MainActor @Observable final class ServerDraft {
    var own = false
    var address = ""
    var key = ""
    /// What was typed as the address, or the auth key, and is none.
    var noAddress: String?
    var noKey: String?
    /// The auth key held when last followed.
    @ObservationIgnored private var held = ""

    init() { follow(SyncState.read()) }

    /// The server in use changed: an address typed before stays, to go back to, and so does a key being typed.
    func follow(_ s: SyncState) {
        own = s.ownServer != nil
        if let kept = s.ownServer { address = kept }
        if key.trimmingCharacters(in: .whitespaces) == held { key = s.authKey }
        held = s.authKey
    }

    /// Uses what it says from now on; false, saying why at the field, when that is no server.
    @discardableResult func keep() -> Bool {
        let now = SyncState.read(), server = address.trimmingCharacters(in: .whitespaces), typed = key.trimmingCharacters(in: .whitespaces)
        guard own != (now.ownServer != nil) || own && (server != now.ownServer ?? "" || typed != now.authKey) else { return true }
        if own ? server.isEmpty || server != now.ownServer && nori_ios_sync_server(server) == 0 : nori_ios_sync_server("") == 0 {
            noAddress = address
            return false
        }
        noAddress = nil
        if own, typed != SyncState.read().authKey, nori_ios_sync_auth_key(typed) == 0 { noKey = key } else { noKey = nil; held = typed }
        Nori.shared.settingsChanged()
        return noKey == nil
    }
}

/// Where paired devices sync: with `toggle`, whether they do at all; nori's server or the user's own, whose address and
/// auth key open under it; and the encrypted copy kept there. Once other devices meet on a server, it alone is shown.
struct SyncServer: View {
    let state: SyncState
    @Bindable var draft: ServerDraft
    var toggle = true
    @Environment(\.look) private var look

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if toggle { Group { SwitchRow(title: L("Use a sync server"), detail: state.on ? state.words : "", on: state.on) { nori_ios_sync_on($0 ? 1 : 0); Nori.shared.settingsChanged() } } }
            if state.on {
                Group {
                    if !state.serverFixed || !draft.own { pick(L("nori’s server"), L("End-to-end encrypted"), !draft.own) { choose(own: false) } }
                    if !state.serverFixed || draft.own { pick(L("Your own server"), state.serverFixed ? state.ownServer : nil, draft.own) { choose(own: true) } }
                    if draft.own {
                        if !state.serverFixed {
                            GroupField(title: L("Sync server address"), text: $draft.address, hint: "sync.example.com", wrong: draft.noAddress == draft.address ? L("Not a server address") : "", keyboard: .URL) { draft.keep() }
                        }
                        GroupField(title: L("Auth key"), text: $draft.key, hint: L("If your server has one"), wrong: !draft.key.isEmpty && draft.noKey == draft.key ? L("Not a valid auth key") : "", keyboard: .asciiCapable, capitals: .characters) { draft.keep() }
                    }
                }
                .padding(.top, toggle ? 8 : 0)
                if state.serverFixed { Text(L("Unpair to use another server")).type(13).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.vertical, 8) }
                Group { SwitchRow(title: Say.syncKeepCopy, detail: Say.syncKeepCopyDetail, on: state.keepsCopy) { nori_ios_sync_keep_copy($0 ? 1 : 0); Nori.shared.settingsChanged() } }.padding(.top, state.serverFixed ? 0 : 8)
            }
        }
        .animation(Theme.shared.motion, value: "\(state.on) \(draft.own)")
        .onChange(of: "\(state.ownServer ?? "") \(state.authKey)") { draft.follow(state) }
        .onDisappear { draft.keep() }
    }

    private func pick(_ name: String, _ line: String?, _ on: Bool, _ choose: @escaping () -> Void) -> some View {
        GroupRow(title: name, detail: line, action: { if !on { choose() } }) { if on { Glyph(Iconoir.check, 20).foregroundStyle(look.lit).padding(.leading, 8) } }.accessibilityAddTraits(on ? .isSelected : [])
    }

    private func choose(own: Bool) {
        (draft.own, draft.noAddress) = (own, nil)
        // One of the user's own counts once its address is in.
        if !own || !draft.address.trimmingCharacters(in: .whitespaces).isEmpty { draft.keep() }
    }
}

/// Once after the update that made devices pair, over the app as it opens: why, which sync server, and Pair a device,
/// or Later. Swiped away counts as Later.
struct SyncUpgrade: View {
    let pair: () -> Void
    @State private var draft = ServerDraft()
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let _ = Nori.shared.changes
        SheetPage(title: L("Pair your devices")) {
            Text(L("Your devices now need to be paired once")).type(15).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.bottom, 10)
            SyncServer(state: SyncState.read(), draft: draft, toggle: false)
            Pill(title: Say.syncPair, glyph: Iconoir.plus, wide: true) { if draft.keep() { dismiss(); pair() } }.padding(.horizontal, 16).padding(.top, 16)
            WordButton(title: L("Later")) { dismiss() }.frame(maxWidth: .infinity).padding(.vertical, 6)
        }
        .onDisappear { nori_ios_moved_seen() }
    }
}

struct YourDevicesPage: View {
    @State private var draft = ServerDraft()
    @State private var renaming: Renaming?
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    var body: some View {
        let nori = Nori.shared, _ = nori.changes, s = SyncState.read(), now = Int64(Date().timeIntervalSince1970 * 1000)
        SettingsScroll {
            PushedTitle(Say.yourDevices)
            if !s.paired {
                Text(L("Share profiles and control playback")).type(16).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.vertical, 4)
                Pill(title: Say.syncPair, glyph: Iconoir.plus, wide: true) { if draft.keep() { push(.pair("")) } }.disabled(!s.on).padding(.horizontal, 16).padding(.vertical, 12)
            } else {
                Group(title: L("Devices")) {
                    row(s.d["name"] as? String ?? "", detail: Say.thisIPhone, glyph: Iconoir.smartphoneDevice, s.me, other: false)
                    ForEach(s.devices.indices, id: \.self) { i in
                        let d = s.devices[i], name = d["name"] as? String ?? ""
                        row(name, detail: Say.syncSeen((d["lastMs"] as? NSNumber)?.int64Value ?? 0, online: d["online"] as? Bool ?? false, now: now), glyph: Glyph.device(d["kind"] as? Int ?? 0), s.on ? d : nil, other: true)
                    }
                    if s.on { GroupRow(Say.syncPair, glyph: Iconoir.plus) { push(.pair("")) } }
                }
            }
            if s.paired, !s.devices.isEmpty {
                Group { GroupRow(L("Unpair this device"), glyph: Iconoir.logOut, destructive: true) { nori.question = Question(title: L("Unpair this device?"), text: L("It stops syncing. Nothing is deleted."), yes: Say.syncResetConfirm, no: Say.cancel, destructive: true) { nori_ios_sync_reset(); nori.settingsChanged() } } }
            }
            NeededPlugins(needed: s.needed)
            GroupLabel(text: Say.syncSectionServer)
            SyncServer(state: s, draft: draft)
        }
        .modifier(RenameAlert(renaming: $renaming, unpair: unpair))
    }

    /// A device's row, which renames it; `d` nil leaves it to be read only.
    private func row(_ name: String, detail: String, glyph: [GlyphPart], _ d: [String: Any]?, other: Bool) -> some View {
        GroupRow(title: name, detail: detail, glyph: glyph, action: d.map { d in {
            let own = d["ownName"] as? String ?? name
            renaming = Renaming(device: d["device"] as? String ?? "", name: name, own: own, now: d["chosenName"] as? String ?? own, other: other)
        } }) {
            if d != nil { Glyph(Iconoir.editPencil, 20).foregroundStyle(look.soft).accessibilityElement().accessibilityLabel(Say.rename) }
        }
    }

    private func unpair(_ r: Renaming) {
        let nori = Nori.shared
        nori.question = Question(title: Say.syncRemoveTitle(r.name), text: SyncState.read().authKey.isEmpty ? Say.syncRemoveNote : Say.syncRemoveNoteAuthKey, yes: Say.syncResetConfirm, no: Say.cancel, destructive: true) {
            if nori_ios_sync_remove_device(r.device) == 0 { nori.say(L("Couldn’t unpair. Check your connection and update nori.")) }
            nori.settingsChanged()
        }
    }
}

/// The device being renamed: its id, the name listed, the one it calls itself, the one the field starts from, and
/// whether it is another than this iPhone.
private struct Renaming {
    let device: String
    let name: String
    let own: String
    let now: String
    let other: Bool
}

/// Asks for a device's name. It keeps what is typed itself: the page reads where sync stands each time it is drawn,
/// which is not to happen with every letter.
private struct RenameAlert: ViewModifier {
    @Binding var renaming: Renaming?
    let unpair: (Renaming) -> Void
    @State private var typed = ""

    func body(content: Content) -> some View {
        content
            .alert(renaming?.name ?? "", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } }), presenting: renaming) { r in
                TextField(r.own, text: $typed)
                Button(Say.cancel, role: .cancel) {}
                if r.other { Button(Say.syncResetConfirm, role: .destructive) { unpair(r) } }
                // The default, so Return saves.
                Button(Say.save) { _ = nori_ios_sync_rename_device(r.device, typed); Nori.shared.settingsChanged() }.keyboardShortcut(.defaultAction)
            } message: { _ in Text(L("Shown on all your devices. Leave empty to use the device’s own name.")) }
            .onChange(of: renaming?.device) { if let r = renaming { typed = r.now } }
            // Counted as the core does, which would cut the rest without a word.
            .onChange(of: typed) { if typed.unicodeScalars.count > 64 { typed = String(String.UnicodeScalarView(typed.unicodeScalars.prefix(64))) } }
    }
}

/// Plugins the profiles sync brought play from and this phone lacks, with one Install for them all; one installed from
/// a file on the other device only says so.
private struct NeededPlugins: View {
    let needed: [(id: String, file: Bool)]
    @State private var offers: [[String: Any]] = []
    @State private var installing = false

    var body: some View {
        if !needed.isEmpty {
            Group(title: L("Plugins your profiles need")) {
                ForEach(needed, id: \.id) { p in GroupRow(offers.first { $0["id"] as? String == p.id }?["name"] as? String ?? Sources.words(p.id).name, detail: p.file ? L("Installed from a file on your other device") : nil, glyph: Iconoir.download) }
            }
            .task { offers = ((try? await Ask(name: .pluginOffers).answer()) as? [String: Any])?["offers"] as? [[String: Any]] ?? [] }
            if needed.contains(where: { !$0.file }) {
                Pill(title: L("Install"), glyph: Iconoir.download, wide: true) {
                    installing = true
                    Task {
                        _ = try? await Ask(name: .neededInstall).answer()
                        installing = false
                        Nori.shared.settingsChanged()
                    }
                }
                .disabled(installing).padding(.horizontal, 16).padding(.vertical, 12)
            }
        }
    }
}

/// Pair a device: this phone's code to scan or type, or another's scanned, typed or found nearby; then the
/// three words both screens show.
struct PairPage: View {
    var link: String
    /// Over the welcome, which has no tabs to leave by.
    var closes = false
    @State private var showing = true
    @State private var typed = ""
    @State private var keep = true
    @State private var code = ""
    @State private var short = ""
    @FocusState private var typing: Bool
    private let codeSide: CGFloat = 220
    /// The sync server's card is open under the code.
    @State private var own = false
    @State private var draft = ServerDraft()
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let _ = Nori.shared.changes.sync, s = SyncState.read(), p = s.pairing
        SettingsScroll {
            PushedTitle(text: Say.syncPair) { if closes { GlyphButton(glyph: Iconoir.xmark, label: Say.cancel, size: 22, side: 48) { dismiss() } } }
            VStack(alignment: .leading, spacing: 16) {
                if let c = p["confirm"] as? [String: Any] { confirm(c) } else if let j = p["join"] as? [String: Any] {
                    let name = j["name"] as? String ?? ""
                    let words = j["words"] as? [String] ?? []
                    let merge = j["merge"] as? Bool == true
                    question(merge ? Say.syncMergeGroupsTitle(name) : Say.syncJoinTitle(name), words)
                    if merge { Text(L("Every device in both groups, including offline ones, gets access to synced profiles and shared sign-ins. Update older apps to reconnect.")).type(15) }
                    Pill(title: merge ? L("Merge") : L("Join"), wide: true) {
                        if merge { nori_ios_sync_merge_groups(words.joined(separator: " ")) } else { nori_ios_sync_join() }
                    }
                    Pill(title: Say.cancel, filled: false, wide: true) { nori_ios_sync_cancel(); dismiss() }
                } else if s.step == "Merging" {
                    HStack(spacing: 12) { ProgressView(); Text(L("Merging device groups…")).type(16) }
                } else if let w = p["waiting"] as? String { HStack(spacing: 12) { ProgressView(); Text(Say.syncWaitingFor(w)).type(16) } } else {
                    Choices(all: [false, true], words: { $0 ? L("This device") : L("Another device") }, on: { $0 == showing }, pick: side)
                    if showing {
                        VStack(alignment: .leading, spacing: 0) {
                            VStack(alignment: .leading, spacing: 14) { mine(s) }
                        }
                    } else {
                        theirs(s)
                    }
                    // The first pairing can go over the user's own server, set before the code is shown to anyone.
                    if showing, !s.paired {
                        SwiftUI.Group {
                            if own || s.ownServer != nil { VStack(alignment: .leading, spacing: 0) { GroupLabel(text: Say.syncSectionServer); SyncServer(state: s, draft: draft) }.padding(.horizontal, -Space.gutter) } else {
                                Button(L("Use your own sync server")) { withAnimation(Theme.shared.motion) { own = true } }.type(14, .semibold, most: 20).foregroundStyle(look.text).buttonStyle(Pressed()).frame(minHeight: 44)
                            }
                        }
                    }
                }
            }
            .padding(.horizontal, Space.gutter)
        }
        .onAppear {
            nori_ios_sync_look(1)
            if !link.isEmpty {
                take(link)
            } else {
                showing = s.shows
                if p["code"] == nil && p["confirm"] == nil && p["join"] == nil && p["waiting"] == nil && s.step != "Starting" && s.step != "Merging" {
                    if showing { nori_ios_sync_code() } else { nori_ios_sync_cancel() }
                }
            }
        }
        .onDisappear { nori_ios_sync_look(0); nori_ios_sync_cancel() }
        .onChange(of: "\(p["code"] as? String ?? "") \(s.step)", initial: true) {
            if let c = p["code"] as? String { code = c; short = p["short"] as? String ?? "" }
            guard ["Paired", "Sent"].contains(s.step) else { return }
            if s.step == "Paired" { Nori.shared.say(L("Paired")); Haptics.done() }
            nori_ios_sync_cancel()
            dismiss()
        }
    }

    private func side(_ show: Bool) {
        guard show != showing else { return }
        typing = false
        (showing, code, short) = (show, "", "")
        if show { nori_ios_sync_code() } else { nori_ios_sync_cancel() }
    }

    private func take(_ link: String) {
        guard !link.trimmingCharacters(in: .whitespaces).isEmpty else { return }
        (showing, keep) = (false, SyncState.read().keepsCopy)
        _ = taken(nori_ios_sync_take(link.trimmingCharacters(in: .whitespacesAndNewlines)))
    }

    @ViewBuilder private func mine(_ s: SyncState) -> some View {
        let why = s.pairing["refused"] as? String, waitsOn = why == "Tampered" || why == "Spent"
        if let why, !waitsOn {
            Text(Say.pairingRefused(why, showing: true, server: s.pairing["missingDevice"] as? String ?? s.pairing["server"] as? String ?? s.pairing["syncServer"] as? String)).type(16)
            Pill(title: L("New code"), glyph: Iconoir.refresh, wide: true) { (code, short) = ("", ""); nori_ios_sync_code() }
        } else if code.isEmpty { HStack(spacing: 12) { ProgressView(); Text(Say.syncStarting).type(16) } } else {
            QRCode(text: code, side: codeSide).frame(maxWidth: .infinity)
            if !short.isEmpty { Text(short).font(.system(size: 30, weight: .bold, design: .monospaced)).frame(maxWidth: .infinity).textSelection(.enabled).accessibilityLabel(short.map(String.init).joined(separator: " ")) }
            if let why { Text(Say.pairingRefused(why, showing: true, server: nil)).type(15) }
            Text(short.isEmpty ? L("Works for 5 minutes") : L("Scan or type this on your other device")).type(13).foregroundStyle(look.soft)
            Pill(title: L("Copy link"), glyph: Iconoir.copy, wide: true) { UIPasteboard.general.string = code; Nori.shared.say(L("Link copied")) }
        }
    }

    @ViewBuilder private func theirs(_ s: SyncState) -> some View {
        let starting = s.step == "Starting"
        VStack(alignment: .leading, spacing: 0) {
            ScanView(hint: L("Point at the code on your other device"), missing: L("No camera here. Type the code."), denied: L("No camera access. Type the code."),
                     side: codeSide + 2 * QRCode.quietZone, paused: typing, busy: starting, resume: { typing = false }) { take($0) }
                .padding(.horizontal, Space.gutter).padding(.bottom, 12)
            Group { GroupField(title: "", text: $typed, hint: L("Code or link"), keyboard: .URL) { if !starting { take(typed) } }.focused($typing) }
            Pill(title: Say.syncPairAction, wide: true) { take(typed) }
                .disabled(starting || typed.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .padding(.horizontal, 16).padding(.vertical, 12)
            if starting { Text(Say.syncStarting).type(16).foregroundStyle(look.soft).padding(.horizontal, Space.gutter) }
            if let why = s.pairing["refused"] as? String {
                Text(Say.pairingRefused(why, showing: false, server: s.pairing["missingDevice"] as? String ?? s.pairing["server"] as? String ?? s.pairing["syncServer"] as? String)).type(16).foregroundStyle(Color.wrong).padding(.horizontal, Space.gutter)
            }
            if !starting, !s.nearby.isEmpty {
                Group(title: L("Waiting nearby")) { ForEach(s.nearby.indices, id: \.self) { i in GroupRow(s.nearby[i]["name"] as? String ?? "", glyph: Glyph.device(s.nearby[i]["kind"] as? Int ?? 0), arrow: true) { (showing, keep) = (false, s.keepsCopy); nori_ios_sync_take_nearby(s.nearby[i]["link"] as? String ?? "") } } }
            }
        }
        .padding(.horizontal, -Space.gutter)
    }

    private func question(_ title: String, _ words: [String]) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(title).type(20, .semibold)
            Text(words.joined(separator: "   ")).type(23, .semibold).frame(maxWidth: .infinity)
            Text(L("Same words on the other screen?")).type(15).foregroundStyle(look.soft)
        }
    }

    @ViewBuilder private func confirm(_ c: [String: Any]) -> some View {
        let name = c["name"] as? String ?? ""
        question(Say.syncConfirmTitle(name, c["profiles"] as? Int ?? 0), c["words"] as? [String] ?? [])
        if let leaves = c["leaves"] as? Int { Text(Say.syncConfirmLeaves(name, leaves)).type(15) }
        if c["asksKeepCopy"] as? Bool == true { Group { SwitchRow(title: Say.syncKeepCopy, detail: Say.syncKeepCopyDetail, on: keep) { keep = $0 } }.padding(.horizontal, -Space.gutter) }
        Pill(title: Say.syncPairAction, wide: true) { nori_ios_sync_confirm(keep ? 1 : 0) }
        Pill(title: Say.cancel, filled: false, wide: true) { nori_ios_sync_cancel(); dismiss() }
    }
}

/// `text` as a QR code (the core's).
struct QRCode: View {
    let text: String
    var side: CGFloat = 232
    static let quietZone: CGFloat = 18
    var body: some View {
        let d = takenValue(nori_ios_qr(text)) as? [String: Any] ?? [:], n = d["size"] as? Int ?? 0
        let dark: [Bool] = (d["dark"] as? [Bool]) ?? (d["dark"] as? [Int])?.map { $0 != 0 } ?? (d["dark"] as? String)?.map { $0 == "1" } ?? []
        Canvas { ctx, size in
            guard n > 0 else { return }
            let quiet: CGFloat = 0, step = size.width / CGFloat(n)
            var path = Path()
            for i in dark.indices where dark[i] { path.addRect(CGRect(x: (CGFloat(i % n) + quiet) * step, y: (CGFloat(i / n) + quiet) * step, width: step + 0.3, height: step + 0.3)) }
            ctx.fill(path, with: .color(.black))
        }
        .frame(width: side, height: side)
        .padding(Self.quietZone)
        .background(.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .accessibilityLabel(L("QR code"))
    }
}

/// The camera in a page, looking for a QR code, with what to point it at under it; each code it reads goes to `found` once.
struct ScanView: View {
    let hint: String, missing: String, denied: String
    var side: CGFloat?
    var paused = false
    var busy = false
    var resume: (() -> Void)?
    let found: (String) -> Void
    @State private var allowed: Bool?
    @State private var last = ""
    @Environment(\.scenePhase) private var phase
    @Environment(\.look) private var look

    var body: some View {
        let camera = AVCaptureDevice.default(for: .video) != nil
        VStack(spacing: 12) {
            if !camera {
                Text(missing).type(16)
            } else if allowed == false {
                Text(denied).type(16)
                if side != nil {
                    Pill(title: L("Open Settings")) { UIApplication.shared.open(URL(string: UIApplication.openSettingsURLString)!) }
                }
            } else if allowed == true && !busy {
                if let side {
                    ZStack {
                        // Rearm explicitly so a code still in frame cannot loop after a refusal.
                        if paused || !last.isEmpty {
                            Button(L("Scan a code")) { last = ""; resume?() }.type(14, .semibold).buttonStyle(Pressed())
                        } else if phase == .active { cameraPreview }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .aspectRatio(1, contentMode: .fit).frame(maxWidth: side)
                    .background(look.raised, in: RoundedRectangle(cornerRadius: Radius.card, style: .continuous))
                } else {
                    // As large as the invite's code.
                    cameraPreview.aspectRatio(1, contentMode: .fit).frame(maxWidth: 196 + 2 * QRCode.quietZone)
                }
                Text(hint).type(15)
            }
        }
        .foregroundStyle(look.soft).multilineTextAlignment(.center).frame(maxWidth: .infinity)
        .task(id: phase == .active && !busy) {
            if camera, phase == .active, !busy { allowed = await AVCaptureDevice.requestAccess(for: .video) }
        }
    }

    private var cameraPreview: some View {
        CameraView { if $0 != last { last = $0; found($0) } }
            .clipShape(RoundedRectangle(cornerRadius: Radius.card, style: .continuous))
    }
}

private struct CameraView: UIViewRepresentable {
    let found: (String) -> Void

    final class Reader: UIView, AVCaptureMetadataOutputObjectsDelegate {
        let session = AVCaptureSession()
        var found: ((String) -> Void)?
        let capture = DispatchQueue(label: "dev.nori.camera")
        private var last = ""
        override static var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }

        func start() {
            guard let camera = AVCaptureDevice.default(for: .video), let input = try? AVCaptureDeviceInput(device: camera), session.canAddInput(input) else { return }
            session.addInput(input)
            let out = AVCaptureMetadataOutput()
            session.addOutput(out)
            out.setMetadataObjectsDelegate(self, queue: .main)
            out.metadataObjectTypes = [.qr]
            (layer as? AVCaptureVideoPreviewLayer)?.session = session
            (layer as? AVCaptureVideoPreviewLayer)?.videoGravity = .resizeAspectFill
            capture.async { self.session.startRunning() }
        }

        func metadataOutput(_: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from _: AVCaptureConnection) {
            guard let text = (objects.first as? AVMetadataMachineReadableCodeObject)?.stringValue, let found, text != last else { return }
            last = text
            Haptics.done()
            found(text)
        }
    }

    func makeUIView(context: Context) -> Reader {
        let v = Reader()
        v.found = found
        v.start()
        return v
    }
    func updateUIView(_: Reader, context: Context) {}
    static func dismantleUIView(_ v: Reader, coordinator: ()) {
        v.found = nil
        v.capture.async { v.session.stopRunning() }
    }
}
