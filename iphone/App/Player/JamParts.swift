import SwiftUI

/// What a plugin casts to, and where it could.
@MainActor @Observable final class Casts {
    static let shared = Casts()

    struct Place { let name: String, look: String; var tv: Bool { look == "Tv" || look == "tv" } }

    /// The device playing through a plugin.
    private(set) var now: Place?
    private(set) var volume: Int?

    func read() async {
        let d = (try? await Ask.casts.answer()) as? [String: Any] ?? [:], cast = d["cast"] as? [String: Any]
        now = cast.map { Place(name: $0["device"] as? String ?? "", look: $0["look"] as? String ?? "") }
        volume = cast?["volume"] as? Int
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
/// opens the devices, a guest’s the queue with the jam over it.
struct JamButton: View {
    let size: CGFloat
    @State private var devices = false
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    var body: some View {
        let nori = Nori.shared, hosted = HostedJam.shared
        if nori.now.jam || hosted.on {
            let lit = nori.now.jam ? nori.jam?.listeners.isEmpty == false || nori.jam?.knocking.isEmpty == false : hosted.joined > 0 || hosted.call != nil
            Button { if nori.now.jam { PanelAsked.shared.panel = .queue; nori.playerOpen = true } else { devices = true } } label: {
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

/// Both the queue and Playing on open the same pages. A guest can leave even before the host answers.
struct JamRow: View {
    let guest: Bool
    var open: ((JamSheet.Way) -> Void)?
    @State private var next: JamSheet.Way?

    private func show(_ way: JamSheet.Way) {
        if let open { open(way) } else { next = way }
    }

    @Environment(\.look) private var look

    var body: some View {
        let hosted = HostedJam.shared, jam = Nori.shared.jam
        let known = !guest || jam?.listsPeople == true
        let names = guest ? jam?.people.sorted { $0.role == 0 && $1.role != 0 }.map(\.name) ?? [] : hosted.people.filter { $0.role != "host" }.map(\.name)
        HStack(spacing: 0) {
            Button { show(guest ? .guest : .people) } label: {
                HStack(spacing: 10) {
                    if known && !names.isEmpty {
                        HStack(spacing: -9) {
                            ForEach(Array(names.prefix(3).enumerated()), id: \.offset) { _, name in
                                Avatar(name: name, side: 32).padding(2).background(look.paper, in: Circle())
                            }
                        }
                    } else {
                        Glyph(Iconoir.community, 20).foregroundStyle(look.lit).frame(width: 36, height: 36).background(look.veil(0.13), in: Circle())
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        Text(guest ? Say.jamOf(jam?.host ?? "") : Say.yourJam).type(16, .semibold, most: 24)
                        if known {
                            Text(guest ? LP("jam_people", names.count, "%1$d person", "%1$d people") : hosted.device.map { LF("On %@", $0) } ?? Say.listening(names.count)).type(13).foregroundStyle(look.soft)
                        }
                    }
                    .lineLimit(1).foregroundStyle(look.text).frame(maxWidth: .infinity, alignment: .leading)
                    if known { Glyph(Iconoir.navArrowRight, 18).foregroundStyle(look.soft).accessibilityHidden(true) }
                }
                .padding(.trailing, 6).frame(minHeight: 56).contentShape(Rectangle())
            }
            .buttonStyle(Pressed()).disabled(guest && !known)
            if guest {
                Pill(title: Say.leaveJam, filled: false, height: 36) { nori_ios_jam_leave() }
            } else {
                Pill(title: L("Invite"), height: 36) { show(.invite) }.disabled(hosted.inviteURL == nil)
            }
        }
        .sheet(item: $next) { JamSheet(way: $0) }
    }
}

/// Keep long lists of requests on the Jam page on a phone.
struct JamWaiting: View {
    let title: String
    let count: Int
    let page: JamSheet.Way
    @State private var showing = false
    @Environment(\.look) private var look

    var body: some View {
        Button { showing = true } label: {
            HStack {
                Text("\(title) · \(count)").type(16)
                Spacer()
                Glyph(Iconoir.navArrowRight, 19).foregroundStyle(look.soft)
            }
            .frame(minHeight: 44).contentShape(Rectangle())
        }
        .buttonStyle(Pressed()).sheet(isPresented: $showing) { JamSheet(way: page) }
    }
}

struct GuestJamHeader: View {
    let jam: Jam?
    @Environment(\.look) private var look

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            JamRow(guest: true)
            if let jam {
                if let note = Say.jamAlong(jam.listening) { line(note) }
                if let note = Say.jamNote(jam.note, host: jam.host, plugin: jam.plugin) { line(note) }
                JamKnocks(jam.knocking, side: 32)
                if let why = Say.refused(jam.refused) { Text(why).type(15).foregroundStyle(Color.wrong).padding(.top, 8) }
                if !jam.asks.isEmpty {
                    JamWaiting(title: Say.youAskedFor, count: jam.asks.count, page: .guest)
                }
            }
        }
        .padding(.bottom, 6)
    }

    private func line(_ words: String) -> some View { Text(words).type(15).foregroundStyle(look.soft).fixedSize(horizontal: false, vertical: true).padding(.top, 8) }
}

struct GuestPeople: View {
    @Environment(\.look) private var look

    var body: some View {
        let jam = Nori.shared.jam
        VStack(spacing: 0) {
            VStack(spacing: 0) {
                JamKnocks(jam?.knocking ?? [])
                ForEach(Array((jam?.asks ?? []).enumerated()), id: \.offset) { _, a in
                    HStack(spacing: 12) {
                        Cover(id: a.cover, side: 44)
                        VStack(alignment: .leading, spacing: 0) {
                            Text(Say.title(a.title)).type(16).lineLimit(1)
                            Text(L("Waiting for the host")).type(13).foregroundStyle(look.soft).lineLimit(1)
                        }.frame(maxWidth: .infinity, alignment: .leading)
                    }.padding(.vertical, 6)
                }
                ForEach(jam?.people ?? [], id: \.id) { m in
                    let role = m.role == 0 ? L("Host") : m.role == 1 ? L("Admin") : L("Guest")
                    PersonRow(name: m.name, line: m.you ? LF("You · %@", role) : role) { EmptyView() }
                }
            }
            .padding(.leading, Space.gutter).padding(.trailing, 8)
            Pill(title: Say.leaveJam, filled: false) { nori_ios_jam_leave() }.frame(maxWidth: .infinity).padding(.top, 8)
        }
        .showingJamRequests()
    }
}

extension View {
    func showingJamRequests(joinsOnly: Bool = false) -> some View {
        onAppear { Nori.shared.showingRequests(true, joinsOnly: joinsOnly) }
            .onDisappear { Nori.shared.showingRequests(false, joinsOnly: joinsOnly) }
    }
}
