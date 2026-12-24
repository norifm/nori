import SwiftUI

/// What a plugin casts to, and where it could.
@MainActor @Observable final class Casts {
    static let shared = Casts()

    struct Place { let name: String, look: String; var tv: Bool { look == "Tv" || look == "tv" } }

    /// The device playing through a plugin; `target` where it plays by itself rather than the sound being sent to it.
    private(set) var now: Place?
    private(set) var target = false
    private(set) var volume: Int?
    private(set) var targets: [[String: Any]] = []

    func read() async {
        let d = (try? await Ask.casts.answer()) as? [String: Any] ?? [:], cast = d["cast"] as? [String: Any]
        now = cast.map { Place(name: $0["device"] as? String ?? "", look: $0["look"] as? String ?? "") }
        (target, volume, targets) = (cast?["target"] as? Bool ?? false, cast?["volume"] as? Int, d["targets"] as? [[String: Any]] ?? [])
    }

    static func glyph(_ look: String) -> [GlyphPart] {
        switch look.lowercased() {
        case "headphones": return Iconoir.headset
        case "phone": return Iconoir.smartphoneDevice
        case "tv": return Iconoir.airplay
        default: return Iconoir.soundHigh
        }
    }
}

/// The jam's button while one is on, hosted here or joined: lit while someone listens or waits for an answer. The host's
/// opens the devices, a guest's the queue with the jam over it, unless `open` says otherwise.
struct JamButton: View {
    let size: CGFloat
    var open: (() -> Void)?
    @State private var devices = false
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    var body: some View {
        let nori = Nori.shared, hosted = HostedJam.shared
        if nori.now.jam || hosted.on {
            let lit = nori.now.jam ? nori.jam?.listeners.isEmpty == false || nori.jam?.knocking.isEmpty == false : hosted.joined > 0 || hosted.call != nil
            Button { if let open { open() } else if nori.now.jam { PanelAsked.shared.panel = .queue; nori.playerOpen = true } else { devices = true } } label: {
                Glyph(Iconoir.community, size).foregroundStyle(lit ? look.lit : look.soft).frame(width: 48, height: 48).contentShape(Rectangle())
            }
            .buttonStyle(Pressed())
            .accessibilityLabel(nori.now.jam ? nori.jam?.strip ?? Say.jamGuest : "Jam · " + hosted.line)
            .sheet(isPresented: $devices) { DevicesSheet(push: push).environment(\.look, Theme.shared.look) }
        }
    }
}

/// A guest's own listening to the jam: in place of play, or as an admin's `speaker` beside the jam's button.
struct JamAudioButton: View {
    /// As `Jam.audio` has it.
    let audio: Int
    let size: CGFloat, side: CGFloat
    var speaker = false

    var body: some View {
        let (glyph, words) = switch audio {
        case 1: (Iconoir.soundOff, L("Unmute Jam on this device"))
        case 2: speaker ? (Iconoir.soundHighSolid, L("Mute Jam on this device")) : (Iconoir.pauseSolid, L("Pause on this device"))
        case 3: (Iconoir.playSolid, L("Rejoin live Jam"))
        default: (Iconoir.playSolid, L("Paused by host"))
        }
        Button { Haptics.tap(); nori_ios_jam_listen(audio == 2 ? 0 : 1) } label: { Glyph(glyph, size).frame(width: side, height: side).contentShape(Rectangle()) }
            .buttonStyle(Pressed()).disabled(audio == 4).opacity(audio == 4 ? 0.35 : 1).accessibilityLabel(words)
    }
}

/// Who asked for a song of the queue: their disc and name, a small chip before the artist.
struct AddedBy: View {
    let name: String
    @Environment(\.look) private var look

    var body: some View {
        HStack(spacing: 4) {
            Avatar(name: name, side: 14)
            Text(name).type(11, .semibold, most: 15).lineLimit(1)
        }
        .padding(.leading, 2).padding(.trailing, 7).padding(.vertical, 1)
        .background(look.veil(0.13), in: Capsule())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(LF("Added by %@", name))
    }
}

/// The jam this phone is a guest in, over its host's queue: whose it is, who joined, Leave, and the songs asked for
/// here until the host decides. Leave is there before anything of the jam is seen.
struct GuestJamHeader: View {
    let jam: Jam?
    @State private var people = false
    @State private var tall: CGFloat = 0
    @Environment(\.look) private var look

    var body: some View {
        let known = jam?.listsPeople == true, guests = jam?.people.filter { $0.role != 0 }.map(\.name) ?? []
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Glyph(Iconoir.community, 22)
                Text(jam.map { Say.jamOf($0.host) } ?? "Jam").type(16, .semibold, most: 24).tracking(-0.2).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading).accessibilityAddTraits(.isHeader)
                if !known { leave }
            }
            .frame(minHeight: 40)
            .padding(.top, 2)
            if known {
                HStack(spacing: 0) {
                    HStack(spacing: -8) {
                        ForEach(Array(guests.prefix(4).enumerated()), id: \.offset) { _, name in Avatar(name: name, side: 24).padding(2).background(look.paper, in: Circle()) }
                    }
                    Text(Say.listening(guests.count)).type(15, most: 21).foregroundStyle(look.soft).lineLimit(1).padding(.leading, guests.isEmpty ? 0 : 8).frame(maxWidth: .infinity, alignment: .leading)
                    Pill(title: L("People"), glyph: Iconoir.community, filled: false, height: 40) { people = true }
                    leave
                }
                .padding(.top, 8)
            }
            if let jam {
                if let note = Say.jamAlong(jam.listening) { line(note) }
                if let note = Say.jamNote(jam.note, host: jam.host, plugin: jam.plugin) { line(note) }
                JamKnocks(jam.knocking.map { ($0.id, $0.name) }, side: 32).padding(.top, jam.knocking.isEmpty ? 0 : 6)
                if let why = Say.refused(jam.refused) { Text(why).type(15).foregroundStyle(Color.wrong).padding(.top, 8) }
                if !jam.asks.isEmpty {
                    Text(Say.youAskedFor.uppercased()).type(11, .semibold, most: 16).kerning(0.5).foregroundStyle(look.soft).padding(.top, 12).padding(.bottom, 2)
                    ScrollView {
                        VStack(spacing: 0) { ForEach(Array(jam.asks.enumerated()), id: \.offset) { _, a in asked(a) } }.onGeometryChange(for: CGFloat.self) { $0.size.height } action: { tall = $0 }
                    }
                    .scrollBounceBehavior(.basedOnSize)
                    .frame(height: min(232, tall))
                }
            }
        }
        .padding(.bottom, 6)
        .sheet(isPresented: $people) { GuestPeople() }
    }

    private var leave: some View { GlyphButton(glyph: Iconoir.logOut, label: Say.leaveJam, size: 22, side: 40) { nori_ios_jam_leave() } }

    private func line(_ words: String) -> some View { Text(words).type(15).foregroundStyle(look.soft).fixedSize(horizontal: false, vertical: true).padding(.top, 8) }

    private func asked(_ a: Item) -> some View {
        HStack(spacing: 12) {
            Cover(id: a.cover, side: 44)
            VStack(alignment: .leading, spacing: 0) {
                Text(Say.title(a.title)).type(16).lineLimit(1)
                Text(L("Waiting for the host")).type(13).foregroundStyle(look.soft).lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.vertical, 6)
    }
}

/// Who is in the jam, for a guest.
private struct GuestPeople: View {
    @Environment(\.look) private var look

    var body: some View {
        let jam = Nori.shared.jam
        SheetPage {
            Text(L("People")).type(19, .semibold, most: 32).tracking(-0.2).padding(.horizontal, Space.gutter).padding(.bottom, 4).accessibilityAddTraits(.isHeader)
            VStack(spacing: 0) {
                JamKnocks((jam?.knocking ?? []).map { ($0.id, $0.name) })
                ForEach(jam?.people ?? [], id: \.id) { m in
                    let role = m.role == 0 ? L("Host") : m.role == 1 ? L("Admin") : L("Guest")
                    PersonRow(name: m.name, line: m.you ? LF("You · %@", role) : role) { EmptyView() }
                }
            }
            .padding(.leading, Space.gutter).padding(.trailing, 8)
        }
    }
}
