import PhotosUI
import SwiftUI

/// A row of the profiles page (`nori_ios_servers`).
struct Profile: Identifiable {
    let d: [String: Any]
    init(_ d: [String: Any]) { self.d = d }
    private func text(_ k: String) -> String { d[k] as? String ?? "" }
    var id: String { text("id") }
    var kind: String { text("kind") }
    var group: String { text("group") }
    var url: String { text("url") }
    /// The core has no words for a provider: one with no name of its own goes by the first letter of what it is called here.
    @MainActor var letter: String { text("letter").isEmpty ? called.prefix(1).uppercased() : text("letter") }
    var picture: String { text("picture") }
    var active: Bool { d["active"] as? Bool ?? false }
    var waits: Bool { d["waits"] as? Bool ?? false }
    var isGroup: Bool { kind == "group" }
    /// Whether its circle shows a picture picked for it.
    var own: Bool { d["own"] as? Bool ?? false }
    /// What dropping it on another does, by that one's id: `into` its group, or a new `group` of both.
    var drops: [String: String] { d["drops"] as? [String: String] ?? [:] }
    var guest: Bool { d["guest"] as? Bool ?? false }
    var hidesSources: Bool { d["hidesSources"] as? Bool ?? false }

    struct PlaybackChoice: Identifiable {
        let id: String, label: String
        let on: Bool, enabled: Bool
    }

    @MainActor var playback: [PlaybackChoice] {
        (d["playback"] as? [[String: Any]] ?? []).compactMap { row in
            guard let id = row["id"] as? String, let kind = row["kind"] as? String else { return nil }
            let name = row["label"] as? String ?? ""
            return PlaybackChoice(id: id, label: name.isEmpty ? Sources.words(kind).name : name,
                                  on: row["on"] as? Bool == true, enabled: row["enabled"] as? Bool == true)
        }
    }

    var syncOff: Bool { d["syncOff"] as? Bool ?? false }
    var icon: ProfileIcon { ProfileIcon(rawValue: text("icon")) ?? .letter }
    @MainActor var called: String { text("label").isEmpty ? provider : text("label") }
    /// What its provider is called: a plugin that isn't installed here as another device says.
    @MainActor var provider: String { Sources.name(kind, elsewhere: text("provider")) }
    /// What its server is called where the server is meant, never who signs in.
    @MainActor var server: String { text("server").isEmpty ? called : text("server") }
    var name: String { text("name") }
    /// What it waits for before it opens here, by the core's name; nil for one that opens.
    var wait: String? { d["wait"] as? String }
    /// Not a group's member, or a group itself.
    var moves: Bool { d["moves"] as? Bool ?? false }
    /// It only plays for other profiles, and has none to play for yet.
    var pairs: Bool { d["pairs"] as? Bool ?? false }
    var listed: Bool { d["listed"] as? Bool ?? true }

    /// Why it can't be used, whose it is, or what a group or a folder of files is made of; and that its server refuses its login.
    @MainActor var who: String {
        [account, Nori.shared.rules.signedOut.contains(id) ? L("Signed out") : ""].filter { !$0.isEmpty }.joined(separator: " · ")
    }

    @MainActor private var account: String {
        if let wait { return Say.unavailable(wait) }
        if isGroup { return members }
        if !group.isEmpty { return d["noUser"] as? Bool == true ? noUser : url }
        return text("user").isEmpty || guest ? noUser : text("user")
    }

    /// Under it on the profiles page: `who`, and what is special about it.
    @MainActor var detail: String {
        if wait != nil || !group.isEmpty { return who }
        return [who, pairs ? L("Playback only") : "", d["wifiOnly"] as? Bool == true ? L("Wi-Fi only") : "", d["alt"] as? Bool == true ? L("second address") : ""].filter { !$0.isEmpty }.joined(separator: " · ")
    }

    @MainActor private var members: String {
        guard let members = d["members"] as? [[Any]] else { return "" }
        return members.isEmpty ? L("No profiles yet") : members.map { m in
            let label = m[0] as? String ?? ""
            return label.isEmpty ? Sources.name(m[1] as? String ?? "", elsewhere: m[2] as? String ?? "") : label
        }.joined(separator: ", ")
    }

    @MainActor private var noUser: String {
        if guest { return L("Guest") }
        switch kind {
        case "local": return d["elsewhere"] as? Bool == true ? L("On another device") : L("On this device")
        case "subsonic": return L("API key")
        default: return L("Not signed in")
        }
    }
    static func all() -> [Profile] { (takenJSON(nori_ios_servers(dataDirectory.path)) as? [[String: Any]] ?? []).map(Profile.init) }
}

struct ProfileMark: View {
    let profile: Profile
    let side: CGFloat
    /// The icon to draw, where not the profile's own: the picker shows them all.
    var icon: ProfileIcon?
    @Environment(\.look) private var look

    var body: some View {
        let icon = icon ?? profile.icon, plugin = icon == .provider && !Sources.builtIn(profile.kind)
        ZStack {
            Circle().fill(look.veil(0.12))
            if icon == profile.icon, !profile.picture.isEmpty { Cover(id: profile.picture, side: side, round: true) } else if icon == .letter || icon == .picture, !profile.letter.isEmpty {
                Text(profile.letter).font(.system(size: side * 0.42, weight: .semibold))
            } else if plugin { PluginMark(id: profile.kind, name: profile.called, side: side) } else if icon == .provider { Glyph(Sources.glyph(profile.kind), side * 0.6) } else { Glyph(Glyph.profile(icon, group: profile.isGroup), side * 0.6) }
        }
        .foregroundStyle(look.text)
        .frame(width: side, height: side)
        .clipShape(Circle())
        .accessibilityHidden(true)
    }
}

extension Nori {
    /// The saved profiles changed without another opening.
    func profilesChanged() { settingsChanged() }

    /// Playback-only profile `id` was just added: which library it plays for, asked after the first run's questions.
    func offerPairing(_ id: String) {
        if stage == .welcome || signingIn { return pairLater = id }
        pairing = Profile.all().first { $0.id == id && $0.pairs }
    }

    /// The first run is over: what was added in it is offered once a library is in.
    func offerLatePairing() {
        guard let id = pairLater else { return }
        pairLater = nil
        if !PairSheet.targets(id).isEmpty { offerPairing(id) }
    }

    func pick(_ profile: Profile) {
        guard !profile.active, nori_ios_pick_server(dataDirectory.path, profile.id) == 1 else { return }
        Haptics.tap()
        reopen()
    }
}

/// Each group occupies one place in the saved order. Its members live in the sheet.
struct ProfilesPage: View {
    @State private var rows: [Profile] = []
    @State private var managing: Profile?
    @State private var afterSheet: (() -> Void)?
    @State private var picking: Profile?
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    /// The settings of the profile in use alone.
    @State private var own: [[String: Any]] = []
    /// A jam's guest switches between the profiles; changing them is not theirs to do.
    private var options: Bool { Nori.shared.rules.settings.contains(1) }

    var body: some View {
        SettingsScroll {
            PushedTitle(Say.servers)
            MergeOffers(profiles: rows)
            Group(title: Say.servers) {
                ProfileRows(rows: rows.filter { $0.group.isEmpty }, movable: options, changed: read, row: line)
                if options { GroupRow(Say.addServer, glyph: Iconoir.plus) { push(.providers) } }
            }
            if options, !own.isEmpty { Group(title: SettingWords.section("ThisServer")) { ForEach(own.indices, id: \.self) { SettingRow(row: own[$0], changed: read) } } }
        }
        .onAppear(perform: read)
        .onChange(of: Nori.shared.changes, read)
        .sheet(item: $picking) { ProfileIcons(profile: $0.id) }
        .sheet(item: $managing, onDismiss: {
            let action = afterSheet
            afterSheet = nil
            action?()
        }) { group in
            GroupMembers(group: group, profiles: $rows, editable: options, edit: edit) { action in
                // Push pages and present confirmation alerts only after the sheet has left.
                afterSheet = action
                managing = nil
            }
        }
    }

    private func read() {
        rows = Profile.all()
        let page = (try? Ask.settingsPage("Servers").send().get()) as? [[String: Any]] ?? []
        own = (page.first { $0["id"] as? String == "ThisServer" }?["rows"] as? [[String: Any]] ?? []).filter { $0["shown"] as? Bool ?? true }
    }

    private func edit(_ p: Profile) { push(.editProfile(p.id, p.kind)) }

    private func line(_ p: Profile) -> some View {
        HStack(spacing: 0) {
            Button { picking = p } label: { ProfileMark(profile: p, side: 40) }.buttonStyle(Pressed()).allowsHitTesting(options).accessibilityLabel(Say.profileIcon).padding(.trailing, 12)
            HStack(spacing: 0) {
                VStack(alignment: .leading, spacing: 0) {
                    Text(p.called).type(16).foregroundStyle(look.text)
                    let under = p.detail
                    if !under.isEmpty { Text(under).type(13).foregroundStyle(look.soft) }
                }
                .lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                if p.isGroup {
                    HStack(spacing: -8) {
                        ForEach(rows.filter { $0.group == p.id }.prefix(3)) { member in
                            ProfileMark(profile: member, side: 24)
                                .background(look.raised, in: Circle())
                                .overlay(Circle().stroke(look.raised, lineWidth: 2))
                        }
                    }
                    .padding(.leading, 6)
                    Glyph(Iconoir.navArrowRight, 18).foregroundStyle(look.soft).padding(.leading, 6)
                }
            }
            .frame(maxHeight: .infinity)
            .contentShape(Rectangle())
            // No button: one would keep the finger from the hold that moves its row.
            .onTapGesture { if p.isGroup { managing = p } else if options { edit(p) } }
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isButton)
            if options {
                Menu {
                    Button(Say.edit) { edit(p) }
                    if p.isGroup { Button(Say.showProfiles) { managing = p } }
                    if p.pairs { Button(L("Use with a library")) { Nori.shared.pairing = p } }
                    MoveToGroup(profile: p, profiles: rows) { ProfileMoves.move(p.id, into: $0) }
                    Button(Say.remove, role: .destructive) { ProfileMoves.forget(p) }
                } label: {
                    Glyph(Iconoir.moreHoriz, 20).foregroundStyle(look.soft).frame(width: 44, height: 44).contentShape(Rectangle())
                }
                .accessibilityLabel(Say.more)
            }
        }
        .padding(.leading, Space.groupInset).padding(.trailing, 4).padding(.vertical, 8)
        .opacity(p.waits ? 0.5 : 1)
    }
}

/// The profiles, each held to be moved: over the middle of another it can be dropped on, into that group or into a new
/// one with it; else to where the core lets it go (`nori_ios_profile_slot`), the others making way. A group goes with its
/// members.
private struct ProfileRows<Row: View>: View {
    let rows: [Profile]
    let movable: Bool
    let changed: () -> Void
    @ViewBuilder let row: (Profile) -> Row
    /// How much of a row at each end is between rows, not on it.
    private static var edge: CGFloat { 0.25 }

    private struct Drag {
        let id: String, from: [String], home: Int
        var asked: Int
        /// The rows over it as shown, where it would go, and the row it is over.
        var to: Int, place: [String: Any]? = nil, onto: String? = nil
        var active = true
        var shown: [String] { var left = from.filter { $0 != id }; left.insert(id, at: min(to, left.count)); return left }
    }
    @State private var drag: Drag?
    @State private var finger: CGFloat = 0
    @State private var heights: [String: CGFloat] = [:]
    @State private var grouping: [String] = []
    @State private var name = ""
    @Environment(\.look) private var look

    var body: some View {
        let order = rows.map(\.id), shown = drag?.shown ?? order
        VStack(spacing: 0) {
            ForEach(rows) { p in
                let mine = drag?.id == p.id, follows = mine && drag?.active == true
                VStack(spacing: 0) {
                    row(p)
                    if p.active, !p.isGroup { Libraries() }
                    if p.id != order.last { Hairline().padding(.leading, Space.groupInset + 52).padding(.trailing, Space.groupInset).opacity(drag == nil ? 1 : 0) }
                }
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { heights[p.id] = $0 }
                .background { if mine { look[.container] } else if drag?.onto == p.id { look[.containerHigh] } }
                .scaleEffect(follows ? 1.02 : 1)
                .shadow(color: .black.opacity(follows ? 0.14 : 0), radius: 8, y: 3)
                .offset(y: (follows ? top(order, p.id) + finger : top(shown, p.id)) - top(order, p.id))
                .animation(follows ? nil : Theme.shared.settle(), value: shown)
                .zIndex(mine ? 1 : 0)
                .gesture(Holds(first: 0.35, began: { if movable { begin(p) } }, moved: move, ended: end))
                .accessibilityAction(named: Say.moveUp) { step(p, -1) }
                .accessibilityAction(named: Say.moveDown) { step(p, 1) }
            }
        }
        .alert(Say.newGroup, isPresented: Binding(get: { !grouping.isEmpty }, set: { if !$0 { grouping = [] } }), presenting: grouping) { two in
            TextField(Say.name, text: $name)
            Button(Say.cancel, role: .cancel) {}
            Button(Say.create) {
                let called = name.trimmingCharacters(in: .whitespaces)
                guard !called.isEmpty, two.count == 2 else { return }
                if nori_ios_group_profiles(dataDirectory.path, two[0], two[1], called) == 1 { Nori.shared.reopen() } else { Nori.shared.profilesChanged() }
            }
        }
    }

    private func height(_ id: String) -> CGFloat { heights[id] ?? 57 }
    private func top(_ list: [String], _ id: String) -> CGFloat { list.prefix { $0 != id }.reduce(0) { $0 + height($1) } }

    /// One place up or down among those beside it, without a finger.
    private func step(_ p: Profile, _ by: Int) {
        guard movable, let at = rows.firstIndex(where: { $0.id == p.id }), rows.indices.contains(at + by) else { return }
        ProfileMoves.place(p.id, ["group": p.group, "before": rows[safe: by < 0 ? at - 1 : at + 2]?.id ?? ""])
    }

    private func begin(_ p: Profile) {
        let order = rows.map(\.id), home = order.firstIndex(of: p.id) ?? 0
        finger = 0
        drag = Drag(id: p.id, from: order, home: home, asked: home, to: home)
        Haptics.tap()
    }

    private func move(_ by: CGFloat) {
        guard var d = drag, d.active, let held = rows.first(where: { $0.id == d.id }) else { return }
        finger = by
        let edge = top(d.from, d.id) + by, foot = edge + height(d.id), middle = edge + height(d.id) / 2
        let drops = held.isGroup ? [:] : held.drops
        // Its middle over the middle of another it can be dropped on: it goes there, and the rows stay where they are.
        let onto = d.shown.first { o in
            guard drops[o] != nil, o != d.id else { return false }
            let y = top(d.shown, o), h = height(o)
            return (y + h * Self.edge...y + h * (1 - Self.edge)).contains(middle)
        }
        if onto != d.onto { if onto != nil { Haptics.tap() }; d.onto = onto; drag = d }
        guard onto == nil else { return }
        // The rows over it. One it could be dropped on keeps its middle for that: it is passed once the held row's middle is beyond it.
        var to = 0
        for (at, o) in d.from.enumerated() where o != d.id {
            let y = top(d.from, o), h = height(o)
            let passed = drops[o] == nil ? (at < d.home ? edge : foot) > y + h / 2 : middle > y + h * (at < d.home ? Self.edge : 1 - Self.edge)
            if passed { to += 1 }
        }
        guard to != d.asked else { return }
        let folded = rows.filter(\.isGroup).map(\.id).joined(separator: "\n")
        d.place = takenJSON(nori_ios_profile_slot(dataDirectory.path, d.id, folded, UInt32(to), 0)) as? [String: Any]
        d.asked = to
        d.to = d.place?["at"] as? Int ?? to
        Haptics.tap()
        drag = d
    }

    private func end() {
        guard var d = drag, d.active else { return }
        let onto = d.onto, place = d.place, asks = !(place?["empties"] as? String ?? "").isEmpty
        // A drop on another, a move that asks first and one the core doesn't make leave the rows as they were.
        if onto != nil || place == nil || asks { (d.to, d.place) = (d.home, nil) }
        d.onto = nil
        withAnimation(Theme.shared.settle()) { finger = top(d.shown, d.id) - top(d.from, d.id); d.active = false; drag = d } completion: {
            var still = Transaction()
            still.disablesAnimations = true
            withTransaction(still) {
                if onto == nil, let place, !asks { ProfileMoves.place(d.id, place); changed() }
                drag = nil
            }
        }
        guard let onto else { if let place, asks { ProfileMoves.place(d.id, place) }; return }
        switch rows.first(where: { $0.id == d.id })?.drops[onto] {
        case "into": ProfileMoves.place(d.id, (takenJSON(nori_ios_profile_places(dataDirectory.path, d.id)) as? [[String: Any]] ?? []).first { $0["group"] as? String == onto } ?? ["group": onto])
        case "group": (name, grouping) = ("", [onto, d.id])
        default: break
        }
    }
}

/// Two profiles that may be one account, which the core can't tell: both shown, Merge keeping the one in use, or both kept.
private struct MergeOffers: View {
    let profiles: [Profile]

    var body: some View {
        let offers = SyncState.read().offers
        ForEach(offers.indices, id: \.self) { i in
            let a = offers[i]["a"] ?? "", b = offers[i]["b"] ?? "", two = [a, b].compactMap { id in profiles.first { $0.id == id } }
            if two.count == 2 {
                Group(title: Say.syncMergeTitle) {
                    ForEach(two) { ProfileLine(profile: $0, checks: false) }
                    HStack(spacing: 0) {
                        Spacer(minLength: 0)
                        WordButton(title: Say.syncKeepBoth) { nori_ios_sync_keep_apart(a, b); Nori.shared.settingsChanged() }
                        WordButton(title: Say.syncMerge) { nori_ios_sync_merge(a, b); Nori.shared.settingsChanged() }
                    }
                    .padding(.horizontal, 4)
                }
            }
        }
    }
}

/// A profile in a list: its mark, what it is called and whose it is, a check while it is in use; dimmed, and saying why,
/// while it can't be used.
struct ProfileLine<End: View>: View {
    let profile: Profile
    var tap: (() -> Void)?
    /// Whether the one in use has its check: not where a tap does something other than switch.
    var checks = true
    var actions: (() -> AnyView)?
    @ViewBuilder var end: End
    @Environment(\.look) private var look

    var body: some View {
        HStack(spacing: 0) {
            Button { tap?() } label: {
                HStack(spacing: 12) {
                    ProfileMark(profile: profile, side: 40)
                    VStack(alignment: .leading, spacing: 0) {
                        Text(profile.called).type(16).foregroundStyle(look.text)
                        if !profile.who.isEmpty { Text(profile.who).type(13).foregroundStyle(look.soft) }
                    }
                    .lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                    if profile.active, checks { Glyph(Iconoir.check, 20).foregroundStyle(look.lit) }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(Pressed()).allowsHitTesting(tap != nil)
            // Keep the long press off the reorder grip beside the button.
            .contextMenu { actions?() }
            end
        }
        .padding(.horizontal, Space.groupInset).padding(.vertical, 10)
        .opacity(profile.waits ? 0.5 : 1)
        .accessibilityAddTraits(profile.active && checks ? .isSelected : [])
        ._trait(RowInset.self, Space.groupInset + 52)
    }
}

extension ProfileLine where End == EmptyView {
    init(profile: Profile, tap: (() -> Void)? = nil, checks: Bool = true) { self.init(profile: profile, tap: tap, checks: checks) { EmptyView() } }
}

/// The profile in use didn't open: why, and the step that opens it (its plugin installed, updated or turned on, or
/// just trying again), then the profiles to switch to, this one with its way out.
struct UnopenedPage: View {
    let name: String
    let reason: String
    @State private var path: [Route] = []
    @State private var rows: [Profile] = []
    @State private var called = ""
    @Environment(\.look) private var look

    var body: some View {
        NavigationStack(path: $path) {
            page.toolbar(.hidden, for: .navigationBar).background(StackSeat(depth: path.count)).navigationDestination(for: Route.self) { Destination(route: $0) }
        }
        .environment(\.push) { path.append($0) }
        .wearing(look)
    }

    private var page: some View {
        let open = rows.first(where: \.active), wait = open?.wait, listed = rows.filter { $0.listed || $0.active }
        return SettingsScroll {
            PushedTitle(name.isEmpty ? open?.called ?? "" : name)
            VStack(alignment: .leading, spacing: 12) {
                Text(wait.map { Say.waits(called, $0) } ?? reason).type(16).foregroundStyle(look.soft).padding(.horizontal, Space.gutter - 16)
                if let open, let wait {
                    if let step = Say.waitStep(called, wait) { Pill(title: step, wide: true) { take(open, wait) }.padding(.top, 4) }
                } else { Pill(title: Say.tryAgain, wide: true) { Nori.shared.retryOpen() }.padding(.top, 4) }
            }
            .padding(.horizontal, 16).padding(.vertical, 12)
            Group(title: Say.servers) {
                ForEach(listed) { p in
                    ProfileLine(profile: p, tap: p.active ? nil : { Nori.shared.pick(p) }) {
                        if p.active { Menu { Button(Say.remove, role: .destructive) { remove(p) } } label: { Glyph(Iconoir.moreHoriz, 20).foregroundStyle(look.soft).frame(width: 40, height: 44).contentShape(Rectangle()) }.accessibilityLabel(Say.more) }
                    }
                }
                GroupRow(Say.addServer, glyph: Iconoir.plus) { path.append(.providers) }
            }
        }
        .onAppear { rows = Profile.all() }
        .onChange(of: Nori.shared.changes) { rows = Profile.all() }
        .task(id: "\(open?.kind ?? "") \(Nori.shared.changes.plugins)") {
            guard let kind = open?.kind else { return }
            let words = Sources.words(kind).name
            called = words
            // Not installed, it is named as a repo has it.
            guard words == kind, let offers = ((try? await Ask.pluginOffers.answer()) as? [String: Any])?["offers"] as? [[String: Any]] else { return }
            called = offers.first { $0["id"] as? String == kind }?["name"] as? String ?? kind
        }
    }

    private func take(_ p: Profile, _ wait: String) {
        switch wait {
        case "TurnOn": Task { _ = try? await Ask.pluginTurn(p.kind, true).answer(); Nori.shared.retryOpen() }
        case "PluginsOn": Task { _ = try? await Ask.pluginAllOff(false).answer(); Nori.shared.retryOpen() }
        default: path.append(.plugin(p.kind))
        }
    }

    private func remove(_ p: Profile) { ProfileMoves.forget(p) }
}

/// Moves of a profile among the others and into groups.
@MainActor enum ProfileMoves {
    /// Saved profile `id` put where the core offers, asking first where a group it leaves would have no members.
    static func place(_ id: String, _ p: [String: Any]) {
        let emptied = (p["emptied"] as? [String] ?? []).joined(separator: "\n")
        let move = {
            switch nori_ios_place_profile(dataDirectory.path, id, p["group"] as? String ?? "", p["before"] as? String ?? "", emptied) {
            case 1: Nori.shared.reopen()
            case -1: Nori.shared.say(Say.profilesUnsaved)
            default: Nori.shared.profilesChanged()
            }
        }
        guard let empties = p["empties"] as? String, !empties.isEmpty else { return move() }
        Nori.shared.question = Question(title: LF("Remove %1$@?", empties), text: L("The profiles will stay in nori. The group’s queue and mixes will be deleted."), yes: Say.remove, no: Say.cancel, destructive: true, accepted: move)
    }
}

/// The server in use's own libraries under it, each shown or not, when it has more than one.
private struct Libraries: View {
    @State private var folders: [[String: Any]] = []
    @Environment(\.look) private var look

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !folders.isEmpty {
                Text(L("Libraries shown in nori. Tap one to hide it.")).type(13).foregroundStyle(look.soft)
                Wrap { ForEach(folders.indices, id: \.self) { i in Chip(title: folders[i]["name"] as? String ?? "", on: folders[i]["on"] as? Bool ?? false) { Setting.set("musicFolders", folders[i]["tapped"] as? String ?? ""); read() } } }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.leading, Space.groupInset).padding(.trailing, Space.groupInset).padding(.bottom, folders.isEmpty ? 0 : 12)
        .task(id: Nori.shared.changes.opened) { read() }
    }

    private func read() { off({ takenJSON(nori_ios_music_folders()) as? [[String: Any]] ?? [] }) { folders = $0 } }
}

/// What can be done with one profile.
struct ProfileDestinations: View {
    let profile: Profile
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let places = takenJSON(nori_ios_profile_places(dataDirectory.path, profile.id)) as? [[String: Any]] ?? []
        SheetPage(title: Say.moveToGroup, detail: profile.called) {
            Group {
                ForEach(places.indices, id: \.self) { i in
                    let p = places[i], group = p["group"] as? String ?? ""
                    SheetRow(title: group.isEmpty ? Say.noGroup : p["label"] as? String ?? "", glyph: group.isEmpty ? Iconoir.user : Iconoir.community) {
                        dismiss()
                        ProfileMoves.place(profile.id, p)
                    }
                }
            }
        }
    }
}

extension ProfileMoves {
    /// Saved profile `id` into group `group`, or out of the one it is in (empty).
    static func move(_ id: String, into group: String) {
        let places = takenJSON(nori_ios_profile_places(dataDirectory.path, id)) as? [[String: Any]] ?? []
        if let to = places.first(where: { $0["group"] as? String == group }) { place(id, to) }
    }

    /// Removes a saved profile, asked first; a group's profiles stay.
    static func forget(_ profile: Profile) {
        let dir = dataDirectory.path, id = profile.id, synced = SyncState.read().synced.contains(id)
        let text = profile.isGroup ? [L("The profiles will stay in nori. The group’s queue and mixes will be deleted."), synced ? Say.syncRemoveEverywhere : ""].filter { !$0.isEmpty }.joined(separator: "\n")
            : synced ? Say.syncRemoveEverywhere : L("What nori keeps for it on this device goes with it.")
        Nori.shared.question = Question(title: LF("Remove %1$@?", profile.called), text: text, yes: Say.remove, no: Say.cancel, destructive: true) {
            switch nori_ios_remove_server(dir, id) {
            case 1: Nori.shared.reopen()
            case -1: Nori.shared.say(Say.profilesUnsaved)
            default: Nori.shared.profilesChanged()
            }
        }
    }
}

private struct MoveToGroup: View {
    let profile: Profile
    let profiles: [Profile]
    let move: (String) -> Void

    var body: some View {
        let groups = profiles.filter { profile.drops[$0.id] == "into" }
        if !groups.isEmpty {
            Menu(Say.moveToGroup) {
                ForEach(groups) { group in Button(group.called) { move(group.id) } }
            }
        }
    }
}

/// A group's profiles by what they are in it for: its library, or playback only; each with a menu changing that or
/// taking it out, then a row adding saved ones. All of it applies at once.
private struct GroupMembers: View {
    let group: Profile
    @Binding var profiles: [Profile]
    let editable: Bool
    let edit: (Profile) -> Void
    let finish: (@escaping () -> Void) -> Void
    @State private var candidates: Set<String> = []
    private var others: [Profile] { profiles.filter { candidates.contains($0.id) } }
    @State private var busy = false
    @State private var adding = false
    /// Added once the sheet is gone: it may ask first.
    @State private var picked: String?
    @State private var picking: Profile?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let roles = profiles.first { $0.id == group.id }?.playback ?? []
        let library = roles.filter { !$0.on }, playback = roles.filter(\.on)
        SheetPage {
            HStack(spacing: 8) {
                ProfileMark(profile: group, side: 36)
                Text(group.called).type(19, .semibold).lineLimit(2).frame(maxWidth: .infinity, alignment: .leading).accessibilityAddTraits(.isHeader)
                if editable {
                    GlyphButton(glyph: Iconoir.editPencil, label: Say.edit, size: 20, side: 40, quiet: true) { finish { edit(group) } }
                }
                GlyphButton(glyph: Iconoir.xmark, label: Say.close, size: 20, side: 40, quiet: true) { dismiss() }
            }
            .padding(.leading, Space.gutter).padding(.trailing, 8)
            Group(title: Say.library) {
                if library.isEmpty { GroupRow(roles.isEmpty ? Say.groupEmpty : L("No library yet")) }
                else { section(library) }
            }
            if !playback.isEmpty {
                Group(title: L("Playback only")) { section(playback) }
            }
            if editable, !others.isEmpty { Group { GroupRow(L("Add existing profile"), glyph: Iconoir.plus) { adding = true } } }
        }
        .disabled(busy)
        .onChange(of: Nori.shared.changes, initial: true) {
            if editable { candidates = Set(takenJSON(nori_ios_group_candidates(dataDirectory.path, group.id)) as? [String] ?? []) }
        }
        .onChange(of: profiles.map(\.id)) { if !profiles.contains(where: { $0.id == group.id }) { dismiss() } }
        .sheet(item: $picking) { ProfileIcons(profile: $0.id) }
        .sheet(isPresented: $adding, onDismiss: { if let id = picked { picked = nil; ProfileMoves.move(id, into: group.id) } }) {
            SheetPage(title: L("Add existing profile")) {
                Group { ForEach(others) { p in ProfileLine(profile: p, tap: { picked = p.id; adding = false }, checks: false) } }
            }
        }
    }

    @ViewBuilder private func section(_ choices: [Profile.PlaybackChoice]) -> some View {
        if editable, choices.count > 1 {
            HoldToMove(ids: choices.map(\.id), gripped: true) { from, to in
                let id = choices[from].id
                guard let place = takenJSON(nori_ios_group_member_place(dataDirectory.path, group.id, id, UInt32(to))) as? [String: Any] else { return }
                ProfileMoves.place(id, place)
            } row: { i in row(choices[i]) }
        } else {
            ForEach(choices, content: row)
        }
    }

    @ViewBuilder private func row(_ role: Profile.PlaybackChoice) -> some View {
        if let p = profiles.first(where: { $0.id == role.id }) {
            if editable {
                ProfileLine(profile: p, tap: { finish { edit(p) } }, checks: false, actions: { AnyView(actions(role, p)) }) {
                    RowGrip()
                    Menu { actions(role, p) } label: { Glyph(Iconoir.moreHoriz, 20).foregroundStyle(look.soft).frame(width: 40, height: 44).contentShape(Rectangle()) }.accessibilityLabel(Say.more)
                }
            } else { ProfileLine(profile: p, checks: false) }
        }
    }

    @ViewBuilder private func actions(_ role: Profile.PlaybackChoice, _ profile: Profile) -> some View {
        if role.enabled {
            Button(role.on ? L("Show in library") : L("Use for playback only")) { playbackOnly(!role.on, role.id) }
        } else if !role.on {
            Button {} label: { Text(L("Use for playback only")); Text(L("Keep at least one library")) }.disabled(true)
        }
        Button(Say.edit) { finish { edit(profile) } }
        Button(Say.profileIcon) { picking = profile }
        MoveToGroup(profile: profile, profiles: profiles) { id in finish { ProfileMoves.move(role.id, into: id) } }
        if profile.moves {
            Button(L("Move out of group")) { finish { ProfileMoves.move(role.id, into: "") } }
        }
        Button(Say.remove, role: .destructive) { finish { ProfileMoves.forget(profile) } }
    }

    private func playbackOnly(_ on: Bool, _ member: String) {
        let (dir, group) = (dataDirectory.path, group.id)
        busy = true
        off({ nori_ios_group_playback_only(dir, group, member, on) }) { result in
            busy = false
            switch result {
            case 1: Nori.shared.reopen()
            case -1: Nori.shared.say(Say.profilesUnsaved)
            default: Nori.shared.profilesChanged()
            }
        }
    }
}

/// Which library or group a playback-only profile plays for, the one in use first; with none, the way to add one.
struct PairSheet: View {
    let profile: Profile
    @State private var targets: [Profile]
    @State private var busy = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    init(profile: Profile) {
        self.profile = profile
        _targets = State(initialValue: PairSheet.targets(profile.id))
    }

    static func targets(_ id: String) -> [Profile] {
        let ids = takenJSON(nori_ios_playback_targets(dataDirectory.path, id)) as? [String] ?? [], all = Profile.all()
        return ids.compactMap { id in all.first { $0.id == id } }
    }

    var body: some View {
        SheetPage(title: targets.isEmpty ? LF("%@ needs a library", profile.called) : LF("Use %@ with", profile.called), detail: L("Plays matching songs without adding them to your library.")) {
            if targets.isEmpty {
                Pill(title: Say.addServer, wide: true) {
                    Nori.shared.pairLater = profile.id
                    dismiss()
                    Nori.shared.wanted = .providers
                }.padding(.horizontal, 16).padding(.top, 8)
            } else {
                Group { ForEach(targets) { t in ProfileLine(profile: t, tap: { pair(t) }, checks: false) } }.disabled(busy)
            }
            WordButton(title: L("Not now")) { dismiss() }.frame(maxWidth: .infinity).padding(.top, 6).disabled(busy)
        }
        .interactiveDismissDisabled(busy)
    }

    private func pair(_ target: Profile) {
        let (dir, id, to, name) = (dataDirectory.path, profile.id, target.id, target.called)
        let done = LF("Using %1$@ with %2$@", profile.called, name)
        busy = true
        off({ nori_ios_playback_paired(dir, id, to, name) }) { result in
            dismiss()
            switch result {
            case 1: Haptics.done(); Nori.shared.reopen(saying: done)
            case 2: Haptics.done(); Nori.shared.profilesChanged(); Nori.shared.say(done)
            case -1: Nori.shared.say(Say.profilesUnsaved)
            default: Nori.shared.profilesChanged()
            }
        }
    }
}

/// The icons a profile's circle can show, five to a line, the one shown ringed in the accent; then its own picture where
/// it has one, with an × taking it away, then a tile choosing a picture, the sheet open until it is kept.
struct ProfileIcons: View {
    let profile: String
    @State private var picked: PhotosPickerItem?
    @State private var failure = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look
    private let side: CGFloat = 56

    var body: some View {
        let _ = Nori.shared.changes
        SheetPage(title: Say.profileIcon) {
            if let now = Profile.all().first(where: { $0.id == profile }) {
                LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 0), count: 5), spacing: 14) {
                    ForEach(ProfileIcon.all + (now.own ? [.picture] : []), id: \.self) { tile($0, now) }
                    PhotosPicker(selection: $picked, matching: .images) {
                        Glyph(Iconoir.mediaImagePlus, 24).foregroundStyle(look.soft).frame(width: side, height: side).overlay(Circle().strokeBorder(look.line, lineWidth: 0.5)).contentShape(Circle())
                    }
                    .buttonStyle(Pressed())
                    .accessibilityLabel(Say.choosePicture)
                }
                .padding(.horizontal, Space.gutter)
                .padding(.vertical, 8)
            }
            if !failure.isEmpty { Text(failure).type(13).foregroundStyle(Color.wrong).padding(.horizontal, Space.gutter).padding(.top, 6) }
        }
        .onChange(of: picked) { _, item in
            guard let item else { return }
            Task {
                failure = ""
                defer { picked = nil }
                guard let data = try? await item.loadTransferable(type: Data.self), let jpeg = UIImage(data: data)?.jpegData(compressionQuality: 0.9) else { return failure = Say.pictureError(2) }
                let file = FileManager.default.temporaryDirectory.appendingPathComponent("picture.jpg")
                try? jpeg.write(to: file)
                let code = nori_ios_profile_picture(dataDirectory.path, profile, file.path)
                if code != 0 { return failure = Say.pictureError(code) }
                Nori.shared.profilesChanged()
                dismiss()
            }
        }
    }

    private func tile(_ icon: ProfileIcon, _ now: Profile) -> some View {
        let chosen = icon == now.icon
        return Button { chosen ? dismiss() : set(icon) } label: {
            ProfileMark(profile: now, side: side - 10, icon: icon).frame(width: side, height: side)
                .overlay(Circle().strokeBorder(chosen ? look.lit : look.line, lineWidth: chosen ? 2 : 0.5)).contentShape(Circle())
        }
        .buttonStyle(Pressed())
        .accessibilityLabel(Say.profileIconName(icon, provider: now.provider))
        .accessibilityAddTraits(chosen ? .isSelected : [])
        .overlay(alignment: .topTrailing) {
            if icon == .picture {
                Button { set(.letter) } label: {
                    Glyph(Iconoir.xmark, 14).foregroundStyle(look.text).frame(width: 22, height: 22).background(look.paper, in: Circle()).overlay(Circle().strokeBorder(look.line, lineWidth: 0.5)).frame(width: 40, height: 40).contentShape(Circle())
                }
                .buttonStyle(Pressed()).accessibilityLabel(Say.removePicture).offset(x: 10, y: -10)
            }
        }
    }

    private func set(_ icon: ProfileIcon) {
        nori_ios_set_server_icon(dataDirectory.path, profile, icon.rawValue)
        Nori.shared.profilesChanged()
        dismiss()
    }
}

/// Where a saved profile's plays go: its own server or provider first, built in, where it takes them; then its accounts,
/// each with its switch and a menu to remove it; then a row adding one.
struct ScrobblingPart: View {
    let profile: Profile
    @State private var accounts: [[String: Any]] = []
    @State private var itself: Int32 = -1
    @State private var adding = false
    @Environment(\.look) private var look

    var body: some View {
        Group(title: Say.scrobbling) {
            if itself >= 0 { SwitchRow(title: profile.provider, detail: Say.scrobblerBuiltIn, on: itself == 1) { nori_ios_switch_scrobble_itself(dataDirectory.path, profile.id, $0 ? 1 : 0); read() } }
            ForEach(accounts.indices, id: \.self) { i in
                let a = accounts[i], id = a["id"] as? String ?? ""
                HStack(spacing: 0) {
                    SwitchRow(title: Say.scrobbler(a["kind"] as? String ?? ""), detail: [a["user"] as? String ?? "", a["host"] as? String ?? ""].filter { !$0.isEmpty }.joined(separator: " · "), on: a["on"] as? Bool ?? false) {
                        nori_ios_switch_scrobbler(dataDirectory.path, profile.id, id, $0 ? 1 : 0)
                        read()
                    }
                    .padding(.trailing, -Space.groupInset + 8)
                    Menu { Button(Say.remove, role: .destructive) { nori_ios_remove_scrobbler(dataDirectory.path, profile.id, id); read() } } label: {
                        Glyph(Iconoir.moreHoriz, 20).foregroundStyle(look.soft).frame(width: 44, height: 44).contentShape(Rectangle())
                    }
                    .accessibilityLabel(Say.more)
                    .padding(.trailing, 4)
                }
                ._trait(RowInset.self, Space.groupInset)
            }
            GroupRow(L("Add scrobbler"), detail: accounts.isEmpty && itself < 0 ? L("Plays go to each one that’s on, whatever this profile plays from") : nil, glyph: Iconoir.plus) { adding = true }
        }
        .onAppear(perform: read)
        .sheet(isPresented: $adding, onDismiss: read) { AddScrobbler(profile: profile.id) }
    }

    private func read() {
        accounts = takenJSON(nori_ios_scrobblers(dataDirectory.path, profile.id)) as? [[String: Any]] ?? []
        itself = nori_ios_scrobble_itself(dataDirectory.path, profile.id)
    }
}

/// Adding an account: the services to pick from, then the picked one's form. One signing in on its page asks for a token,
/// opens the page, and adds the account once the user is back.
private struct AddScrobbler: View {
    let profile: String
    @State private var kind: Kind?
    @State private var typed: [String: String] = [:]
    @State private var advanced = false
    @State private var token = ""
    @State private var page: URL?
    @State private var failure = ""
    @State private var busy = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    private struct Kind: Identifiable {
        struct Field { let id: String, required: Bool, advanced: Bool }
        let id: String, browser: Bool, help: URL?, fields: [Field]
        init(_ d: [String: Any]) {
            id = d["kind"] as? String ?? ""
            browser = d["signIn"] as? String == "browser"
            help = (d["help"] as? String).flatMap(URL.init(string:))
            fields = (d["fields"] as? [[String: Any]] ?? []).map { Field(id: $0["id"] as? String ?? "", required: $0["required"] as? Bool ?? false, advanced: $0["advanced"] as? Bool ?? false) }
        }
        static let all = (takenJSON(nori_ios_scrobbler_kinds()) as? [[String: Any]] ?? []).map(Kind.init)
    }

    var body: some View {
        SheetPage(title: kind.map { Say.addScrobbler($0.id) } ?? Say.addScrobblerTitle) {
            if let kind { form(kind) } else {
                Group { ForEach(Kind.all) { k in GroupRow(Say.scrobbler(k.id), detail: Say.scrobblerCost(k.id), arrow: true) { kind = k } } }
            }
        }
    }

    @ViewBuilder private func form(_ kind: Kind) -> some View {
        let folded = kind.fields.filter(\.advanced)
        Group {
            fields(kind, kind.fields.filter { !$0.advanced })
            if let help = kind.help { GroupRow(title: Say.scrobblerHelp(kind.id), action: { UIApplication.shared.open(help) }) { Glyph(Iconoir.shareIos, 18).foregroundStyle(look.soft) } }
        }
        if !folded.isEmpty {
            Group {
                GroupRow(title: Say.advanced, action: { withAnimation(Theme.shared.motion) { advanced.toggle() } }) { Glyph(Iconoir.navArrowDown, 20).foregroundStyle(look.soft).rotationEffect(.degrees(advanced ? 180 : 0)) }
                if advanced { fields(kind, folded) }
            }
            .padding(.top, 12)
        }
        VStack(alignment: .leading, spacing: 12) {
            if let page { Text(Say.scrobblerAllow(kind.id)).type(16).foregroundStyle(look.soft); Button(Say.scrobblerContinue(kind.id)) { UIApplication.shared.open(page) }.type(15, .medium).buttonStyle(Pressed()) }
            if !failure.isEmpty { Text(failure).type(16).foregroundStyle(Color.wrong) }
            Pill(title: busy ? Say.connecting : kind.browser && token.isEmpty ? Say.scrobblerContinue(kind.id) : kind.browser ? Say.done : Say.add, wide: true) { kind.browser && token.isEmpty ? approve(kind) : add(kind) }
                .disabled(busy || kind.fields.contains { $0.required && (typed[$0.id] ?? "").trimmingCharacters(in: .whitespaces).isEmpty })
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 16)
    }

    private func fields(_ kind: Kind, _ asks: [Kind.Field]) -> some View {
        ForEach(asks, id: \.id) { f in
            GroupField(title: Say.scrobblerField(f.id), text: Binding(get: { typed[f.id] ?? "" }, set: { typed[f.id] = $0 }), detail: hint(kind, f.id), keyboard: f.id == "address" ? .URL : .default,
                       secret: ["password", "secret", "token"].contains(f.id), submit: .next)
        }
    }

    /// What a field says under it, if anything.
    private func hint(_ kind: Kind, _ field: String) -> String {
        switch (field, kind.id) {
        case ("password", _): return L("Signs in once; only the session is kept")
        case ("address", "listenbrainz"): return L("Empty for ListenBrainz. Maloja, Koito: their ListenBrainz API address")
        case ("address", "librefm"): return L("Empty for Libre.fm. Another GNU FM server: its API address")
        default: return ""
        }
    }

    private func json(_ kind: Kind) -> String {
        let all: [String: Any] = ["kind": kind.id, "fields": typed, "approved": token]
        return (try? JSONSerialization.data(withJSONObject: all)).map { String(decoding: $0, as: UTF8.self) } ?? "{}"
    }

    private func approve(_ kind: Kind) {
        (busy, failure) = (true, "")
        let form = json(kind)
        off({ () -> ([String: Any]?, Int32, String?) in
            var code: Int32 = 0
            var detail: UnsafeMutablePointer<CChar>?
            let d = takenJSON(nori_ios_scrobbler_approval(form, &code, &detail)) as? [String: Any]
            return (d, code, taken(detail))
        }) { d, code, detail in
            busy = false
            guard let d, let at = (d["page"] as? String).flatMap(URL.init(string:)) else { return failure = Say.failure(code, detail) }
            token = d["token"] as? String ?? ""
            page = at
            UIApplication.shared.open(at)
        }
    }

    private func add(_ kind: Kind) {
        (busy, failure) = (true, "")
        let (form, dir, id) = (json(kind), dataDirectory.path, profile)
        off({ () -> (Int32, String?) in
            var detail: UnsafeMutablePointer<CChar>?
            let code = nori_ios_add_scrobbler(dir, id, form, &detail)
            return (code, taken(detail))
        }) { code, detail in
            busy = false
            if code == NORI_LOGIN_OK { dismiss() } else { failure = Say.failure(code, detail) }
        }
    }
}
