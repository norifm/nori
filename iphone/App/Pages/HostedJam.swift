import SwiftUI

/// The jam I host on this phone or a paired device, as the devices sheet and the player show it.
@MainActor @Observable final class HostedJam {
    static let shared = HostedJam()

    struct Person: Identifiable { let id: String, name: String, role: String }
    struct Asked: Identifiable { let request: UInt64, from: String, title: String, artist: String, cover: String, provider: Bool; var id: UInt64 { request } }

    /// Where starting one stands: Offered, Hosting, Unsupported or Unavailable.
    private(set) var start = ""
    private(set) var on = false
    private(set) var inviteURL: URL?
    private(set) var device: String?
    /// The server's address, where only the home network knows it.
    private(set) var homeOnly: String?
    private(set) var people: [Person] = []
    private(set) var knocking: [Person] = []
    private(set) var asks: [Asked] = []
    /// Who waits for an answer first.
    private(set) var call: String?
    /// Who waits and was not listed on screen yet.
    private(set) var calls: [JamCall] = []
    private(set) var note: String?
    private(set) var set: [String: Bool] = [:]
    /// The profile's server has providers' songs that guests may be let ask for.
    private(set) var peerAllowed = false
    private(set) var route = ""
    var delivery: String {
        switch route {
        case "Dedicated": return L("If sharing fails, guests can use the dedicated guest account.")
        case "Playlist": return L("Guests can use a shared playlist if sharing is enabled.")
        case "Track": return L("Guests can use individual song links if sharing is enabled.")
        case "Account": return L("Guests can use their own account on this server.")
        case "Device": return L("Guests on your network can stream from this device.")
        case "Plugin": return L("This plugin determines how guests listen.")
        default: return L("nori checks for share links when a listener needs one.")
        }
    }
    private(set) var remoteSongs = false

    var joined: Int { people.count { $0.role != "host" } }
    /// "2 joined", or who waits.
    var line: String { call ?? Say.listening(joined) }

    func read() async {
        let d = (try? await Ask.jamHosted.answer()) as? [String: Any] ?? [:], jam = d["jam"] as? [String: Any]
        let person = { (m: [String: Any]) in Person(id: m["id"] as? String ?? "", name: m["name"] as? String ?? "", role: m["role"] as? String ?? "guest") }
        withAnimation(Theme.shared.motion) {
            (start, on, homeOnly) = (d["start"] as? String ?? "", jam != nil, d["homeOnly"] as? String)
            inviteURL = (jam?["link"] as? String).flatMap { nori_ios_is_invite($0) != 0 ? URL(string: $0) : nil }
            device = jam?["device"] as? String
            people = (jam?["members"] as? [[String: Any]] ?? []).map(person)
            knocking = (jam?["knocking"] as? [[String: Any]] ?? []).map(person)
            asks = (jam?["asks"] as? [[String: Any]] ?? []).map { a in
                Asked(request: (a["request"] as? NSNumber)?.uint64Value ?? 0, from: a["from"] as? String ?? "", title: a["t"] as? String ?? "", artist: a["s"] as? String ?? "", cover: a["c"] as? String ?? "", provider: a["provider"] as? Bool ?? false)
            }
            call = (jam?["call"] as? [String: Any]).map { Say.jamCall(JamCall($0)) }
            calls = (jam?["calls"] as? [[String: Any]] ?? []).map(JamCall.init)
            peerAllowed = d["peer"] as? Bool ?? false
            route = d["route"] as? String ?? ""
            remoteSongs = d["remoteSongsOffered"] as? Bool ?? false
            note = (jam?["note"] as? String).flatMap(HostedJam.said)
            set = (jam ?? [:]).compactMapValues { $0 as? Bool }
        }
    }

    func does(_ ask: Ask) { Task { _ = try? await ask.answer(); await read() } }
    func admit(_ id: String, _ yes: Bool) { nori_ios_jam_admit(id, yes ? 1 : 0); Task { await read() } }

    /// The line under the requests (the core's `jam_note`).
    private static func said(_ note: String) -> String? {
        switch note {
        case "HostGone": L("The host left. The Jam ends in 5 minutes.")
        case "RequestsOnly": L("Guests can request songs, but not listen")
        case "HomeOnly": L("Guests can only listen on your home network")
        case "SharingOff": L("Turn on sharing in Navidrome so guests can listen")
        case "NoAnswer": L("Your server didn’t answer a guest")
        case "SameNetworkOnly": L("Guests can only listen on your network")
        case "NoPlugin": L("A guest needs this library’s plugin to listen")
        default: nil
        }
    }
}

/// A person as a disc with their initial, its color the same for the same name everywhere.
struct Avatar: View {
    let name: String
    let side: CGFloat
    private static let colors: [UInt32] = [0xFFF2994A, 0xFF27AE60, 0xFF2D9CDB, 0xFF9B51E0, 0xFFEB5757, 0xFF00A3A3, 0xFFD69E00, 0xFFE0569B]

    var body: some View {
        // As Java hashes a string, so a name has one color on every phone.
        let hash = name.utf16.reduce(Int32(0)) { $0 &* 31 &+ Int32($1) }, n = Int32(Avatar.colors.count)
        let initial = name.trimmingCharacters(in: .whitespaces).unicodeScalars.first.map { String($0).uppercased() } ?? "?"
        Text(initial).font(.system(size: side * 0.44, weight: .semibold)).foregroundStyle(.white).frame(width: side, height: side)
            .background(Color(argb: Avatar.colors[Int(((hash % n) + n) % n)]), in: Circle()).accessibilityHidden(true)
    }
}

/// One person of a jam, `line` under their name or what is said of them, and what can be done at the end.
struct PersonRow<End: View>: View {
    let name: String
    var said: String?
    var line: String?
    var side: CGFloat = 40
    @ViewBuilder let end: End
    @Environment(\.look) private var look

    var body: some View {
        HStack(spacing: 12) {
            Avatar(name: name, side: side)
            VStack(alignment: .leading, spacing: 0) {
                Text(said ?? name).type(16).lineLimit(line == nil ? 2 : 1)
                if let line { Text(line).type(13).foregroundStyle(look.soft).lineLimit(1) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 0) { end }
        }
        .foregroundStyle(look.text)
        .padding(.vertical, 8)
    }
}

/// Who knocks, to let in or turn away.
struct JamKnocks: View {
    let who: [(id: String, name: String)]
    var side: CGFloat = 40
    init(_ who: [(id: String, name: String)], side: CGFloat = 40) { (self.who, self.side) = (who, side) }

    var body: some View {
        ForEach(who, id: \.id) { m in
            PersonRow(name: m.name, said: Say.jamKnocking(m.name), side: side) {
                GlyphButton(glyph: Iconoir.xmark, label: Say.jamRefuse, size: 20, side: 44, quiet: true) { HostedJam.shared.admit(m.id, false) }
                GlyphButton(glyph: Iconoir.check, label: Say.jamLetIn, size: 20, side: 44) { HostedJam.shared.admit(m.id, true) }
            }
        }
    }
}

/// Those who knock at the jam hosted here.
struct Knocks: View {
    var side: CGFloat = 40
    var body: some View { JamKnocks(HostedJam.shared.knocking.map { ($0.id, $0.name) }, side: side) }
}

/// Everyone in the Jam, with the host's actions beside each guest.
private struct JamPeople: View {
    let invite: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        let jam = HostedJam.shared
        VStack(alignment: .leading, spacing: 0) {
            VStack(spacing: 0) {
                ForEach(jam.people) { m in
                    let admin = m.role == "admin"
                    PersonRow(name: m.name, line: m.role == "host" ? L("You · Host") : admin ? L("Admin") : L("Guest")) {
                        if m.role != "host" {
                            GlyphButton(glyph: Iconoir.key, label: admin ? L("Make guest") : L("Make admin"), size: 20, side: 44, quiet: !admin) { jam.does(.jamPromote(m.id, !admin)) }
                            GlyphButton(glyph: Iconoir.xmark, label: L("Remove from the Jam"), size: 20, side: 44, quiet: true) { jam.does(.jamKick(m.id)) }
                        }
                    }
                }
            }
            .padding(.leading, Space.gutter).padding(.trailing, 8)
            if jam.joined == 0 {
                HStack {
                    Text(L("No one has joined yet")).type(15).foregroundStyle(look.soft)
                    Spacer()
                    Pill(title: L("Invite"), height: 36, action: invite).disabled(jam.inviteURL == nil)
                }.padding(.horizontal, Space.gutter).padding(.vertical, 8)
            }
        }
    }
}

struct JamRequests: View {
    @Environment(\.look) private var look

    var body: some View {
        let jam = HostedJam.shared
        VStack(alignment: .leading, spacing: 0) {
            JamNotes(guest: false)
            Knocks(side: 32)
            if !jam.asks.isEmpty {
                Text(L("Requests").uppercased()).type(11, .semibold, most: 16).kerning(0.5).foregroundStyle(look.soft).padding(.top, 4)
                ForEach(jam.asks) { request($0) }
            }
        }
    }

    private func request(_ a: HostedJam.Asked) -> some View {
        HStack(spacing: 12) {
            Cover(id: a.cover, side: 44)
            VStack(alignment: .leading, spacing: 0) {
                Text(a.title).type(16).foregroundStyle(look.text).lineLimit(1)
                Text(LF("Asked by %@", a.from)).type(13).foregroundStyle(look.soft).lineLimit(1)
                if a.provider { Text(L("Downloaded to your server if accepted")).type(13).foregroundStyle(look.soft).lineLimit(2) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 0) {
                GlyphButton(glyph: Iconoir.xmark, label: Say.jamRefuse, size: 22) { HostedJam.shared.does(.jamDecide(a.request, false)) }
                GlyphButton(glyph: Iconoir.check, label: L("Accept"), size: 22) { HostedJam.shared.does(.jamDecide(a.request, true)) }
            }
        }
        .padding(.vertical, 6)
    }
}

/// A jam to start, to invite to, to set or to join.
struct JamSheet: View {
    enum Way: Identifiable { case start, invite, guest, join, people; var id: Self { self } }
    let way: Way
    var back: (() -> Void)?
    @State private var inviting = false

    private var title: String {
        switch inviting ? .invite : way {
        case .start: Say.startJam
        case .invite: L("Invite to your Jam")
        case .guest: Say.jamOf(Nori.shared.jam?.host ?? "")
        case .join: Say.joinJam
        case .people: Say.yourJam
        }
    }

    var body: some View {
        PlaybackSheet(title: title, back: inviting ? { inviting = false } : back) {
            ScrollView {
                switch inviting ? .invite : way {
                case .start: JamStartPage()
                case .invite: JamInvite()
                case .guest: GuestPeople()
                case .join: JamJoin()
                case .people: JamDetails { inviting = true }
                }
            }
            .scrollBounceBehavior(.basedOnSize)
            .id(inviting)
        }
    }
}

private struct JamDetails: View {
    let invite: () -> Void
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        VStack(spacing: 0) {
            JamRequests().padding(.horizontal, Space.gutter)
            JamPeople(invite: invite)
            JamChoices(start: nil)

            Button(L("End the Jam")) { HostedJam.shared.does(.jamEnd); dismiss() }
                .type(16, .semibold).foregroundStyle(Color.wrong).buttonStyle(Pressed()).frame(maxWidth: .infinity, minHeight: 48).padding(.top, 8)
        }
        .listsJamCalls()
    }
}

/// A jam's settings, before it starts (`start`) and while it runs: who can join, listening along, remote songs where
/// the server has them, and showing it to people nearby.
private struct JamChoices: View {
    let start: Binding<[String: Bool]>?
    @Environment(\.look) private var look

    private func on(_ what: String) -> Bool { (start?.wrappedValue ?? HostedJam.shared.set)[what] ?? false }
    private func turn(_ what: String, _ on: Bool) { if let start { start.wrappedValue[what] = on } else { HostedJam.shared.does(.jamSet(what, on)) } }

    var body: some View {
        Group {
            VStack(alignment: .leading, spacing: 10) {
                Text(L("Who can join")).type(16).foregroundStyle(look.text)
                Choices(all: [false, true], words: { $0 ? L("Ask me first") : L("Anyone with the link") }, on: { $0 == on("askFirst") }) { turn("askFirst", $0) }
            }
            .padding(.horizontal, Space.groupInset).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
            row("along", L("Let guests listen along"), L("Music plays on their devices too"))
            if HostedJam.shared.remoteSongs || HostedJam.shared.set["remoteSongsOffered"] == true { row("remoteSongs", L("Allow remote songs"), L("Guests can request songs from external providers")) }
            if start != nil && on("along") && HostedJam.shared.peerAllowed {
                VStack(alignment: .leading, spacing: 10) {
                    Text(L("Audio delivery")).type(16).foregroundStyle(look.text)
                    Choices(all: [true, false], words: { $0 ? L("Automatic") : L("No P2P") }, on: { $0 == on("peer") }) { turn("peer", $0) }
                }
                .padding(.horizontal, Space.groupInset).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
            }
            row("nearby", L("Show to people nearby"), L("Anyone on your network can join"))
            if start == nil { row("autoAccept", L("Auto-accept song requests"), L("New requests go straight to the queue")) }
        }
    }

    private func row(_ what: String, _ title: String, _ detail: String) -> some View { SwitchRow(title: title, detail: detail, on: on(what)) { turn(what, $0) } }
}

/// A jam's settings before it starts, how guests get the music, and Start a Jam.
private struct JamStartPage: View {
    @State private var choice = ["peer": true, "askFirst": false, "along": true, "remoteSongs": false, "nearby": false]
    @State private var busy = false
    @State private var failure = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        VStack(spacing: 0) {
            JamChoices(start: $choice).task {
                // The server says whether it has providers' songs a moment after it is asked.
                try? await Task.sleep(for: .seconds(1.5))
                await HostedJam.shared.read()
            }
            VStack(alignment: .leading, spacing: 8) {
                if choice["along"] == true {
                    Text(HostedJam.shared.delivery).type(15).foregroundStyle(look.soft)
                }
                if let address = HostedJam.shared.homeOnly { HomeOnly(address: address) }
                if !failure.isEmpty { Text(failure).type(14).foregroundStyle(Color.wrong) }
                Pill(title: busy ? Say.connecting : Say.startJam, glyph: Iconoir.community, wide: true) {
                    (busy, failure) = (true, "")
                    Task {
                        do {
                            _ = try await Ask.jamStart(choice).answer()
                            JamNotice.ask()
                            Haptics.done()
                            await HostedJam.shared.read()
                            dismiss()
                        } catch { failure = (error as? Ask.Failure)?.said(during: L("Could not start the Jam.")) ?? Say.failed }
                        busy = false
                    }
                }
                .disabled(busy).padding(.top, 8)
            }
            .padding(.horizontal, Space.gutter).padding(.top, 12)
        }
    }
}

/// An invite to an address only the home network knows.
private struct HomeOnly: View {
    let address: String
    var body: some View { Text(LF("Works only on your home network (%1$@)", address)).type(14).foregroundStyle(Color.wrong) }
}

/// The jam's invite: who knocks over its code, the code, its link to copy or share.
private struct JamInvite: View {
    @State private var sharing: URL?
    @Environment(\.look) private var look

    var body: some View {
        let jam = HostedJam.shared
        VStack(spacing: 0) {
            VStack(spacing: 0) { Knocks() }.padding(.leading, Space.gutter).padding(.trailing, 8)
            VStack(spacing: 0) {
                if let url = jam.inviteURL {
                    QRCode(text: url.absoluteString, side: 196)
                    Text(L("Scan with nori or open the link")).type(15).foregroundStyle(look.soft).multilineTextAlignment(.center).padding(.top, 16)
                    if let address = jam.homeOnly { HomeOnly(address: address).multilineTextAlignment(.center).padding(.top, 8) }
                    HStack(spacing: 10) {
                        Pill(title: L("Copy link"), glyph: Iconoir.copy, wide: true) { UIPasteboard.general.string = url.absoluteString; Nori.shared.say(L("Link copied")) }
                        Pill(title: Say.share, glyph: Iconoir.shareIos, filled: false, wide: true) { sharing = url }
                    }
                    .padding(.top, 16)
                } else {
                    Pill(title: L("Retry"), glyph: Iconoir.refresh) { Task { await jam.read() } }
                }
            }
            .padding(.horizontal, Space.gutter)
        }
        .sheet(item: $sharing) { ActivityView(items: [$0]).presentationDetents([.medium]) }
    }
}

/// Joining a jam: one shown to people nearby picked from the top, the camera on its invite's code, or its link pasted,
/// one already copied filled in. What is no invite, joining, or why it did not join shows under it; joined, the sheet goes.
private struct JamJoin: View {
    @State private var link = ""
    @State private var pasting = false
    @State private var trying = false
    @State private var said = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let nori = Nori.shared, _ = nori.changes.sync, nearby = SyncState.read().jams, trimmed = link.trimmingCharacters(in: .whitespacesAndNewlines)
        VStack(spacing: 0) {
            if !nearby.isEmpty { Group(title: L("Nearby")) { ForEach(nearby.indices, id: \.self) { i in SheetRow(title: Say.nearbyJam(nearby[i]["host"] as? String ?? ""), glyph: Iconoir.antennaSignal) { enter(nearby[i]["link"] as? String ?? "") } } }.padding(.bottom, 8) }
            VStack(spacing: 12) {
                if pasting {
                    Text(L("Paste the invite link")).type(15).foregroundStyle(look.soft).frame(maxWidth: .infinity, alignment: .leading)
                    Field(hint: L("Paste an invite link"), text: $link, keyboard: .URL, submit: .join) { enter(link) }
                    Pill(title: trying ? Say.joining : Say.join, wide: true) { enter(link) }.disabled(trying || nori_ios_is_invite(trimmed) == 0)
                } else {
                    ScanView(hint: L("Point at the invite code"), missing: L("No camera here. Paste the link."), denied: L("No camera access. Paste the link.")) { enter($0) }
                    Button(L("Paste a link")) { paste() }.type(14, .semibold, most: 20).buttonStyle(Pressed()).frame(minHeight: 44)
                }
                if !said.isEmpty { Text(said).type(15).foregroundStyle(trying ? look.soft : .wrong).multilineTextAlignment(.center).frame(maxWidth: .infinity) }
            }
            .padding(.horizontal, Space.gutter)
        }
        .onAppear { nori_ios_sync_jam_look(1) }
        .onDisappear { nori_ios_sync_jam_look(0); nori.joinFailed = nil }
        .onChange(of: nori.joinFailed) { _, why in if let why { (trying, said) = (false, why) } }
        .onChange(of: nori.now.jam) { _, joined in if joined { dismiss() } }
    }

    private func paste() {
        withAnimation(Theme.shared.motion) { (pasting, said) = (true, "") }
        // Read only once the listener asked to paste: iOS asks them about it.
        guard UIPasteboard.general.hasStrings || UIPasteboard.general.hasURLs, let copied = UIPasteboard.general.string?.trimmingCharacters(in: .whitespacesAndNewlines), nori_ios_is_invite(copied) != 0 else { return }
        link = copied
    }

    private func enter(_ link: String) {
        guard !trying else { return }
        let link = link.trimmingCharacters(in: .whitespacesAndNewlines)
        guard nori_ios_is_invite(link) != 0 else { return said = L("That’s not a Jam invite.") }
        (trying, said) = (true, Say.joining)
        Nori.shared.joinFailed = nil
        Nori.shared.join(link, says: false)
    }
}
