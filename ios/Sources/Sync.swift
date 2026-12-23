import UIKit

extension Notification.Name {
    /// Where sync stands, the pairing or the group's devices changed (`NORI_SYNC_CHANGED`), or the saved
    /// profiles did.
    static let noriSync = Notification.Name("noriSync")
}

/// Where sync stands, as `nori_ios_sync_state` says it.
struct SyncView {
    let d: [String: Any]

    static func read() -> SyncView { SyncView(d: takenJSON(nori_ios_sync_state()) as? [String: Any] ?? [:]) }

    var paired: Bool { d["paired"] as? Bool ?? false }
    var on: Bool { d["on"] as? Bool ?? true }
    /// The user's own sync server in use; nil for nori's.
    var ownServer: String? { d["ownServer"] as? String }
    /// The group's other devices meet on that server: it stays until this iPod is unpaired.
    var serverFixed: Bool { d["serverFixed"] as? Bool ?? false }
    /// The auth key held for the server the settings name; empty when none.
    var authKey: String { d["authKey"] as? String ?? "" }
    var gives: Bool { d["gives"] as? Bool ?? false }
    var opensShowing: Bool { (d["opens"] as? String ?? "Show") == "Show" }
    var keepsCopy: Bool { d["keepsCopy"] as? Bool ?? true }
    var synced: [String] { d["synced"] as? [String] ?? [] }
    var offers: [(a: String, b: String)] { (d["offers"] as? [[String: Any]] ?? []).map { ($0["a"] as? String ?? "", $0["b"] as? String ?? "") } }
    /// This iPod, as the others list it.
    var name: String { d["name"] as? String ?? "" }
    var devices: [[String: Any]] { d["devices"] as? [[String: Any]] ?? [] }
    var nearby: [[String: Any]] { d["nearby"] as? [[String: Any]] ?? [] }
    /// The jams shown to people nearby, while Join a Jam looks for them.
    var nearbyJams: [[String: Any]] { d["nearbyJams"] as? [[String: Any]] ?? [] }
    var pairing: Any? { d["pairing"] }
    var state: String {
        Say.syncState(d["state"] as? String ?? "", refused: d["refused"] as? String, retryMs: (d["retryMs"] as? NSNumber)?.int64Value)
    }
    /// The code shown.
    var code: String? { (pairing as? [String: Any])?["code"] as? String }
    /// The code to type beside it, while the server offers one.
    var short: String? { (pairing as? [String: Any])?["short"] as? String }
    /// The device that took this iPod's code, with the three words: join its group?
    var join: (name: String, words: [String])? {
        guard let j = (pairing as? [String: Any])?["join"] as? [String: Any] else { return nil }
        return (j["name"] as? String ?? "", j["words"] as? [String] ?? [])
    }
    /// The other device, which has yet to say yes.
    var waiting: String? { (pairing as? [String: Any])?["waiting"] as? String }
    var confirm: [String: Any]? { (pairing as? [String: Any])?["confirm"] as? [String: Any] }
    /// A refused pairing: its `PairingRefused` by name, and the server's refusal with it, or the sync
    /// server a typed code found nobody on.
    var refused: (reason: String, server: String?)? {
        guard let p = pairing as? [String: Any], let r = p["refused"] as? String else { return nil }
        return (r, p["server"] as? String ?? p["syncServer"] as? String)
    }
    var over: String? { (pairing as? String).flatMap { ["Paired", "Sent"].contains($0) ? $0 : nil } }
    var starting: Bool { pairing as? String == "Starting" }
}

/// Where paired devices sync: with `toggle`, whether they do at all; nori's server or the user's own, whose
/// address is asked for as it is picked and stands under it with its auth key; and the encrypted copy kept
/// there. Once other devices meet on a server, it alone is shown. Your devices has it, the first run's last
/// page, a pairing screen in no group, and the page after the update that made devices pair.
func syncServerCards(_ v: SyncView, toggle: Bool = true, from host: UIViewController, changed: @escaping () -> Void) -> [UIView] {
    var cards: [UIView] = []
    if toggle {
        let on = UISwitch()
        on.isOn = v.on
        on.onTintColor = Theme.switchOn
        on.addAction {
            nori_ios_sync_on(on.isOn ? 1 : 0)
            changed()
        }
        cards.append(GroupCard([GroupRow(Say.syncOn, subtitle: v.on && !v.state.isEmpty ? v.state : nil, trailing: on)]))
    }
    guard v.on else { return cards }
    let own = v.ownServer != nil
    let pick = { (mine: Bool, name: String, detail: String?, picked: @escaping () -> Void) -> GroupRow in
        let check = UIImageView(image: Glyph.draw(Iconoir.check, 20))
        check.tintColor = Theme.accent
        check.alpha = own == mine ? 1 : 0
        let row = GroupRow(name, subtitle: detail, trailing: check) { if own != mine { picked() } }
        row.accessibilityTraits = own == mine ? [.button, .selected] : .button
        return row
    }
    var rows: [UIView] = []
    if !v.serverFixed || !own {
        rows.append(pick(false, Say.syncServerNori, Say.syncServerNoriDetail) {
            _ = "".withCString { nori_ios_sync_server($0) }
            changed()
        })
    }
    if !v.serverFixed || own {
        rows.append(pick(true, Say.syncServerMine, v.serverFixed ? v.ownServer : nil) { [weak host] in
            if let host { askServer("", from: host, changed: changed) }
        })
    }
    if own {
        if !v.serverFixed {
            rows.append(GroupRow(Say.syncServer, value: v.ownServer, chevron: true) { [weak host] in
                if let host { askServer(v.ownServer ?? "", from: host, changed: changed) }
            })
        }
        rows.append(GroupRow(Say.syncAuthKey, value: v.authKey.isEmpty ? Say.syncAuthKeyPlaceholder : v.authKey, chevron: true) { [weak host] in
            if let host { askAuthKey(v.authKey, from: host, changed: changed) }
        })
    }
    cards.append(GroupCard(rows))
    if v.serverFixed {
        let fixed = label(Fonts.font(13), Theme.secondary, lines: 0)
        fixed.text = Say.syncServerFixed
        cards.append(inset(fixed))
    }
    let keep = UISwitch()
    keep.isOn = v.keepsCopy
    keep.onTintColor = Theme.switchOn
    keep.addAction {
        nori_ios_sync_keep_copy(keep.isOn ? 1 : 0)
        changed()
    }
    cards.append(GroupCard([GroupRow(Say.syncKeepCopy, subtitle: Say.syncKeepCopyDetail, trailing: keep)]))
    return cards
}

/// The address of the user's own sync server, asked for in a field over `text`; one that is none is asked again,
/// saying so.
private func askServer(_ text: String, wrong: Bool = false, from host: UIViewController, changed: @escaping () -> Void) {
    let ask = UIAlertController(title: Say.syncServer, message: wrong ? Say.syncServerBad : nil, preferredStyle: .alert)
    ask.view.tintColor = .black
    ask.addTextField { field in
        field.text = text
        field.placeholder = "sync.example.com"
        field.keyboardType = .URL
        field.autocapitalizationType = .none
        field.autocorrectionType = .no
    }
    ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
    ask.addAction(UIAlertAction(title: Say.save, style: .default) { [weak host] _ in
        let typed = ask.textFields?.first?.text ?? ""
        if typed.withCString({ nori_ios_sync_server($0) }) == 0, let host {
            askServer(typed, wrong: true, from: host, changed: changed)
        } else {
            changed()
        }
    })
    host.present(ask, animated: true)
}

/// The sync server's auth key, asked for in a field over `text`; a mistyped one is asked again, saying so.
private func askAuthKey(_ text: String, wrong: Bool = false, from host: UIViewController, changed: @escaping () -> Void) {
    let ask = UIAlertController(title: Say.syncAuthKey, message: wrong ? Say.syncAuthKeyWrong : nil, preferredStyle: .alert)
    ask.view.tintColor = .black
    ask.addTextField { field in
        field.text = text
        field.placeholder = Say.syncAuthKeyPlaceholder
        field.keyboardType = .asciiCapable
        field.autocapitalizationType = .allCharacters
        field.autocorrectionType = .no
        field.spellCheckingType = .no
        field.clearButtonMode = .whileEditing
    }
    ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
    ask.addAction(UIAlertAction(title: Say.save, style: .default) { [weak host] _ in
        let typed = ask.textFields?.first?.text ?? ""
        if typed.withCString({ nori_ios_sync_auth_key($0) }) == 0, let host {
            askAuthKey(typed, wrong: true, from: host, changed: changed)
        } else {
            changed()
        }
    })
    host.present(ask, animated: true)
}

/// Your devices, as Android's: this iPod and its group's others with when each was last seen, Pair a device,
/// the sync server's switch and address, the kept copy, and Reset pairing, asked first. Not paired, one line
/// says so over Pair a device. The iPod runs no plugins, so it lists none that profiles need.
final class YourDevicesPage: CardsPage {
    override func viewDidLoad() {
        super.viewDidLoad()
        title = Say.yourDevices
        NotificationCenter.default.addObserver(self, selector: #selector(lay), name: .noriSync, object: nil)
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        lay()
    }

    @objc private func lay() {
        let v = SyncView.read()
        let pair = { [weak self] in
            guard let self, v.on else { return }
            self.navigationController?.pushViewController(PairPage(), animated: true)
        }
        var views: [UIView] = []
        let pairRow = GroupRow(Say.syncPair, icon: Glyph.draw(Iconoir.plus, 20), chevron: true, tapped: pair)
        pairRow.alpha = v.on ? 1 : 0.4
        if v.paired {
            let now = Int64(Date().timeIntervalSince1970 * 1000)
            var rows: [UIView] = [GroupRow(v.name, subtitle: Say.thisIPod, icon: Glyph.device(0, 20))]
            rows += v.devices.map { d in
                GroupRow(d["name"] as? String ?? "", subtitle: Say.syncSeen((d["lastMs"] as? NSNumber)?.int64Value ?? 0, online: d["online"] as? Bool ?? false, now: now),
                         value: Say.syncResetConfirm, icon: Glyph.device(d["kind"] as? Int ?? 0, 20)) { [weak self] in
                    guard let id = d["device"] as? String, let name = d["name"] as? String else { return }
                    self?.unpair(id, name: name)
                }
            }
            rows.append(pairRow)
            views += [GroupLabel(Say.syncSectionDevices), GroupCard(rows)]
        } else {
            let alone = label(Fonts.font(15), Theme.secondary, lines: 0)
            alone.text = Say.syncNotPaired
            views += [inset(alone), GroupCard([pairRow])]
        }
        if v.paired && !v.devices.isEmpty {
            views.append(GroupCard([GroupRow(Say.syncReset, icon: Glyph.draw(Iconoir.logOut, 20)) { [weak self] in self?.reset() }]))
        }
        views += [GroupLabel(Say.syncSectionServer)] + syncServerCards(v, from: self) { [weak self] in self?.lay() }
        set(views)
    }

    private func unpair(_ id: String, name: String) {
        let sheet = Sheet(Say.syncRemoveTitle(name), SyncView.read().authKey.isEmpty ? Say.syncRemoveNote : Say.syncRemoveNoteAuthKey)
        sheet.add(Say.syncResetConfirm, destructive: true) { [weak self] in
            if id.withCString({ nori_ios_sync_remove_device($0) }) == 0 { Toast.show(Say.syncRemoveFailed) }
            self?.lay()
        }
        sheet.show(from: self)
    }

    /// Reset pairing, asked first.
    private func reset() {
        guard takenJSON(nori_ios_sync_reset_notice()) != nil else { return }
        let sheet = Sheet(Say.syncResetTitle, Say.syncResetText)
        sheet.add(Say.syncResetConfirm, destructive: true) { [weak self] in
            nori_ios_sync_reset()
            self?.lay()
        }
        sheet.show(from: self)
    }
}

/// Once after the update that made devices pair, over the app as it opens: why, which sync server and the copy
/// kept there, and Pair a device, or Later.
final class UpgradePage: CardsPage {
    /// Pairs, once the page is gone.
    var pairs: (() -> Void)?

    override func viewDidLoad() {
        super.viewDidLoad()
        title = Say.syncMoved
        NotificationCenter.default.addObserver(self, selector: #selector(lay), name: .noriSync, object: nil)
        lay()
    }

    @objc private func lay() {
        let why = label(Fonts.font(15), Theme.secondary, lines: 0)
        why.text = Say.syncMovedPair
        let pair = PillButton(Say.syncPair, Glyph.draw(Iconoir.plus, 18))
        pair.addAction { [weak self] in self?.answer(pairing: true) }
        let later = PillButton(Say.syncLater, nil, prominent: false)
        later.addAction { [weak self] in self?.answer(pairing: false) }
        set([inset(why)] + syncServerCards(SyncView.read(), toggle: false, from: self) { [weak self] in self?.lay() } + [inset(pair), inset(later)])
    }

    private func answer(pairing: Bool) {
        nori_ios_moved_seen()
        let pairs = pairing ? self.pairs : nil
        presentingViewController?.dismiss(animated: !Motion.plain) { pairs?() }
    }
}

/// `v` with the page's side margins.
private func inset(_ v: UIView) -> UIView {
    let s = UIStackView(arrangedSubviews: [v])
    s.isLayoutMarginsRelativeArrangement = true
    s.layoutMargins = UIEdgeInsets(top: 8, left: Space.gutter, bottom: 12, right: Space.gutter)
    return s
}

/// Pair a device, as Android's: in no group, this iPod's code shows at once (the QR code, the code to
/// type, how long it works, Copy link, a new one once it ran out); with profiles to give, it takes a device
/// waiting nearby or a typed code or pasted link. The other device's yes comes here as a question: who and how many sign-ins, the
/// three words, the group it leaves and, at a first pairing, the encrypted copy. Leaving stops a pairing that
/// did not finish. The device that took this iPod's code asks it to join, with the same three words.
final class PairPage: CardsPage {
    private var showing = true
    private var keep = true
    /// The code shown last, and the code to type: they stay while the new device waits on after a key that
    /// did not fit.
    private var shown: String?
    private var shownShort: String?
    private var opened = false
    /// The sync server's card is open under the code.
    private var own = false

    override func viewDidLoad() {
        super.viewDidLoad()
        title = Say.syncPair
        NotificationCenter.default.addObserver(self, selector: #selector(lay), name: .noriSync, object: nil)
        let v = SyncView.read()
        showing = v.opensShowing
        if v.code == nil && v.confirm == nil && v.join == nil && v.waiting == nil && !v.starting {
            if showing { nori_ios_sync_code() } else { nori_ios_sync_cancel() }
        }
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        nori_ios_sync_look(1)
        lay()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        nori_ios_sync_look(0)
        if isMovingFromParent || isBeingDismissed { nori_ios_sync_cancel() }
    }

    private func side(_ show: Bool) {
        guard show != showing else { return }
        showing = show
        shown = nil
        shownShort = nil
        if show { nori_ios_sync_code() } else { nori_ios_sync_cancel() }
        lay()
    }

    private func take(_ link: String, nearby: Bool) {
        keep = SyncView.read().keepsCopy
        if nearby {
            link.withCString { nori_ios_sync_take_nearby($0) }
        } else {
            _ = taken(link.withCString { nori_ios_sync_take($0) })
        }
        lay()
    }

    @objc private func lay() {
        let v = SyncView.read()
        if let over = v.over {
            if over == "Paired" { Toast.show(Say.syncPaired) }
            nori_ios_sync_cancel()
            navigationController?.popViewController(animated: true)
            return
        }
        if let c = v.code {
            shown = c
            shownShort = v.short
        }
        var views: [UIView] = []
        if let c = v.confirm {
            views += question(c)
        } else if let j = v.join {
            views += joinQuestion(j)
        } else if let w = v.waiting {
            views.append(inset(line(Say.syncWaitingFor(w), Theme.secondary)))
        } else {
            if v.gives {
                let sides = ChipStrip()
                sides.set([Say.syncShowCode, Say.syncTypeCode], chosen: showing ? 0 : 1)
                sides.picked = { [weak self] i in self?.side(i == 0) }
                views.append(sides)
            }
            views += showing ? code(v) : taking(v)
            if showing && !v.paired { views += ownServer(v) }
        }
        set(views)
    }

    /// This iPod's code: the QR code, the code to type, how long it works and Copy link; ran out, a new one.
    private func code(_ v: SyncView) -> [UIView] {
        let waitsOn = v.refused.map { ["Tampered", "Spent"].contains($0.reason) } ?? false
        if let r = v.refused, !waitsOn {
            let new = PillButton(Say.syncNewCode, Glyph.draw(Iconoir.refresh, 18))
            new.addAction { [weak self] in
                self?.shown = nil
                self?.shownShort = nil
                nori_ios_sync_code()
                self?.lay()
            }
            return [inset(line(Say.pairingRefused(r.reason, showing: true, server: r.server), Theme.label)), inset(new)]
        }
        guard let c = shown, v.code != nil || waitsOn else { return [inset(line(Say.syncStarting, Theme.secondary))] }
        var views: [UIView] = []
        if let qr = c.withCString({ takenJSON(nori_ios_qr($0)) }) as? [String: Any] {
            let holder = UIStackView(arrangedSubviews: [QRCode(qr)])
            holder.axis = .vertical
            holder.alignment = .center
            views.append(holder)
        }
        // The code to type alone is centered, in a face whose characters do not look alike.
        if let short = shownShort {
            let typed = line(short, Theme.label, UIFont(name: "Menlo-Bold", size: 26) ?? Fonts.font(26, .semibold))
            typed.textAlignment = .center
            typed.accessibilityLabel = short.map { String($0) }.joined(separator: " ")
            views.append(inset(typed))
        }
        if let r = v.refused, waitsOn { views.append(inset(line(Say.pairingRefused(r.reason, showing: true, server: r.server), Theme.label))) }
        views.append(inset(line(shownShort == nil ? Say.syncCodeLasts : Say.syncCodeType, Theme.secondary)))
        let copy = PillButton(Say.syncCopyLink, nil)
        copy.addAction {
            UIPasteboard.general.string = c
            Toast.show(Say.linkCopied)
        }
        views.append(inset(copy))
        return views
    }

    /// Under the code of an iPod in no group: its owner's sync server, whose auth key alone lets it in.
    private func ownServer(_ v: SyncView) -> [UIView] {
        if own || v.ownServer != nil {
            return [GroupLabel(Say.syncSectionServer)] + syncServerCards(v, from: self) { [weak self] in self?.lay() }
        }
        return [GroupCard([GroupRow(Say.syncServerOwnUse, chevron: true) { [weak self] in
            self?.own = true
            self?.lay()
        }])]
    }

    /// Another device's code: those waiting nearby, then a typed code or a pasted link; why the last one was
    /// refused.
    private func taking(_ v: SyncView) -> [UIView] {
        var views: [UIView] = []
        if !v.nearby.isEmpty {
            views.append(GroupLabel(Say.syncSectionNearby))
            views.append(GroupCard(v.nearby.map { d in
                let link = d["link"] as? String ?? ""
                return GroupRow(d["name"] as? String ?? "", icon: Glyph.device(d["kind"] as? Int ?? 0, 20), chevron: true) { [weak self] in self?.take(link, nearby: true) }
            }))
        }
        views.append(GroupCard([GroupRow(Say.syncTypeCode, chevron: true) { [weak self] in self?.paste() }]))
        if v.starting { views.append(inset(line(Say.syncStarting, Theme.secondary))) }
        if let r = v.refused { views.append(inset(line(Say.pairingRefused(r.reason, showing: false, server: r.server), Theme.label))) }
        return views
    }

    private func paste() {
        let ask = UIAlertController(title: Say.syncTypeCode, message: nil, preferredStyle: .alert)
        ask.view.tintColor = .black
        ask.addTextField { field in
            // A copied link is filled in; anything else on the pasteboard would only be in the way of typing.
            if let copied = UIPasteboard.general.string, copied.hasPrefix("nori://pair#") { field.text = copied }
            field.placeholder = Say.syncLink
            // A code is typed in capitals, as the other screen shows it; a link pastes the same.
            field.keyboardType = .asciiCapable
            field.autocapitalizationType = .allCharacters
            field.autocorrectionType = .no
            field.spellCheckingType = .no
        }
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        ask.addAction(UIAlertAction(title: Say.syncPairAction, style: .default) { [weak self] _ in
            let link = (ask.textFields?.first?.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            if !link.isEmpty { self?.take(link, nearby: false) }
        })
        present(ask, animated: true)
    }

    /// The question on the device with the profiles.
    private func question(_ c: [String: Any]) -> [UIView] {
        let name = c["name"] as? String ?? ""
        let title = line(Say.syncConfirmTitle(name, c["profiles"] as? Int ?? 0), Theme.label, Fonts.font(17, .semibold))
        var views: [UIView] = [inset(title)]
        views += words(c["words"] as? [String] ?? [])
        if let leaves = c["leaves"] as? Int { views.append(inset(line(Say.syncConfirmLeaves(name, leaves), Theme.label))) }
        var rows: [UIView] = []
        if c["asksKeepCopy"] as? Bool == true {
            let keep = UISwitch()
            keep.isOn = self.keep
            keep.onTintColor = Theme.switchOn
            keep.addAction { [weak self] in self?.keep = keep.isOn }
            let row = GroupRow(Say.syncKeepCopy, subtitle: Say.syncKeepCopyDetail, trailing: keep)
            row.title.numberOfLines = 2
            rows.append(row)
        }
        if !rows.isEmpty { views.append(GroupCard(rows)) }
        let pair = PillButton(Say.syncPairAction, nil)
        pair.addAction { [weak self] in
            nori_ios_sync_confirm((self?.keep ?? true) ? 1 : 0)
            self?.lay()
        }
        let cancel = PillButton(Say.cancel, nil, prominent: false)
        cancel.addAction { [weak self] in
            nori_ios_sync_cancel()
            self?.navigationController?.popViewController(animated: true)
        }
        views += [inset(pair), inset(cancel)]
        return views
    }

    /// The question on the new device, once the other took its code.
    private func joinQuestion(_ j: (name: String, words: [String])) -> [UIView] {
        var views: [UIView] = [inset(line(Say.syncJoinTitle(j.name), Theme.label, Fonts.font(17, .semibold)))]
        views += words(j.words)
        let join = PillButton(Say.syncJoinAction, nil)
        join.addAction { [weak self] in
            nori_ios_sync_join()
            self?.lay()
        }
        let cancel = PillButton(Say.cancel, nil, prominent: false)
        cancel.addAction { [weak self] in
            nori_ios_sync_cancel()
            self?.navigationController?.popViewController(animated: true)
        }
        return views + [inset(join), inset(cancel)]
    }

    /// The three words both screens show, and what to do with them.
    private func words(_ words: [String]) -> [UIView] {
        let w = line(words.joined(separator: "  "), Theme.label, Fonts.font(20, .semibold))
        w.textAlignment = .center
        return [inset(w), inset(line(Say.syncConfirmWords, Theme.secondary))]
    }

    private func line(_ text: String, _ color: UIColor, _ font: UIFont = Fonts.font(14)) -> UILabel {
        let l = label(font, color, lines: 0)
        l.text = text
        return l
    }
}

/// Sync this profile for saved profile `id` (called `name`), now `on`: switched off on a profile that syncs,
/// the other devices keep it or remove it too.
func syncProfileSheet(id: String, name: String, on: Bool, from host: UIViewController, changed: @escaping () -> Void) {
    let set = { (to: Bool, elsewhere: Bool) in
        dataDirectory().path.withCString { d in id.withCString { nori_ios_profile_sync(d, $0, to ? 1 : 0, elsewhere ? 1 : 0) } }
        changed()
    }
    let sheet = Sheet(Say.syncProfile)
    sheet.add(Say.on, checked: on) { if !on { set(true, false) } }
    sheet.add(Say.off, checked: !on, stays: true) { [weak host] in
        guard on, let host else { return }
        let v = SyncView.read()
        guard v.paired && v.synced.contains(id) else {
            sheet.dismiss(animated: false)
            return set(false, false)
        }
        sheet.dismiss(animated: false) {
            let ask = Sheet(Say.syncProfileOffTitle(name), Say.syncProfileOffText)
            ask.add(Say.syncProfileOffRemove, destructive: true) { set(false, true) }
            ask.add(Say.syncProfileOffKeep) { set(false, false) }
            ask.show(from: host)
        }
    }
    sheet.show(from: host)
}
