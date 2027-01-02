import SwiftUI

/// What a plugin casts to, and where it could.
@MainActor @Observable final class Casts {
    static let shared = Casts()

    struct Place { let name: String, look: String; var tv: Bool { look == "Tv" || look == "tv" } }

    /// The device playing through a plugin.
    private(set) var now: Place?
    private(set) var volume: Int?

    func read() async {
        let d = (try? await Ask(name: .casts).answer()) as? [String: Any] ?? [:], cast = d["cast"] as? [String: Any]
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

/// The jam's button while one is on, hosted here or joined: lit while someone listens or waits for an answer. It opens
/// the devices, the jam among them.
struct JamButton: View {
    let size: CGFloat
    @State private var devices = false
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    var body: some View {
        let nori = Nori.shared, hosted = HostedJam.shared
        if nori.now.jam || hosted.on {
            let lit = nori.now.jam ? nori.jam?.listeners.isEmpty == false || nori.jam?.knocking.isEmpty == false : hosted.joined > 0 || hosted.call != nil
            Button { devices = true } label: {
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
        .accessibilityLabel(LF("Added by %@", name.isolatedName))
    }
}

/// The jam as one row in the devices: whose it is, who joined or who waits. A guest can leave even before the host answers.
struct JamRow: View {
    let guest: Bool
    let open: (JamSheet.Way) -> Void
    @Environment(\.look) private var look

    var body: some View {
        let hosted = HostedJam.shared, jam = Nori.shared.jam
        let known = !guest || jam?.listsPeople == true
        let names = guest ? jam?.people.sorted { $0.role == 0 && $1.role != 0 }.map(\.name) ?? [] : hosted.people.filter { $0.role != "host" }.map(\.name)
        HStack(spacing: 0) {
            Button { open(guest ? .guest : .people) } label: {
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
                            let waits = guest ? jam?.knocking.first.map { Say.jamKnocking($0.name) } : hosted.call
                            let people = guest ? LP("jam_people", names.count, "%1$d person", "%1$d people") : Say.listening(names.count)
                            Text((guest ? nil : hosted.device.map { LF("On %@", $0) }) ?? waits ?? people).type(13).foregroundStyle(look.soft)
                        }
                    }
                    .lineLimit(1).foregroundStyle(look.text).frame(maxWidth: .infinity, alignment: .leading)
                    if known { Glyph(Iconoir.navArrowRight, 18).foregroundStyle(look.soft).accessibilityHidden(true) }
                }
                .padding(.trailing, 6).frame(minHeight: 56).contentShape(Rectangle())
            }
            .buttonStyle(Pressed()).disabled(guest && !known)
            if guest {
                Pill(title: L("Leave"), filled: false, height: 36) { nori_ios_jam_leave() }
            } else {
                Pill(title: L("Invite"), height: 36) { open(.invite) }.disabled(hosted.inviteURL == nil)
            }
        }
    }
}

/// What there is to know of the jam, under its row in the devices and heading its page: why nothing sounds here, or what
/// its guests can't do.
struct JamNotes: View {
    let guest: Bool
    @Environment(\.look) private var look

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if guest, let jam = Nori.shared.jam {
                if let note = Say.jamAlong(jam.listening) { line(note) }
                if let note = Say.jamNote(jam.note, host: jam.host, plugin: jam.plugin) { line(note) }
                if let why = Say.refused(jam.refused) { Text(why).type(15).foregroundStyle(Color.wrong).padding(.vertical, 4) }
            }
            if !guest, let note = HostedJam.shared.note { line(note) }
        }
    }

    private func line(_ words: String) -> some View { Text(words).type(15).foregroundStyle(look.soft).fixedSize(horizontal: false, vertical: true).padding(.vertical, 4) }
}

/// Who knocks at the jam and the songs asked for, one at a time over whatever is on the screen, for its host (and its
/// admins) to answer. A tap opens the jam, which lists them all.
struct JamCalls: View {
    @State private var opens: JamSheet.Way?
    @State private var peerQuestion: UUID?
    @State private var peerAnswered = false

    private enum PeerPrompt: Equatable { case host, guest }

    private var peerPrompt: PeerPrompt? {
        if Nori.shared.now.jam { return Nori.shared.jam?.peerPrompt == true ? .guest : nil }
        return HostedJam.shared.set["peerPrompt"] == true ? .host : nil
    }

    /// Wait for any other question to close. Keep the ID until the core consumes the answer.
    private func askPeer() {
        guard let prompt = peerPrompt, peerQuestion == nil, Nori.shared.question == nil else { return }
        let text = prompt == .host
            ? L("A listener needs another way to play audio. Your device will upload to each listener who uses P2P. You can see each other’s IP address.")
            : L("Other ways to play this audio didn’t work. P2P connects you directly to the host. You can see each other’s IP address.")
        let question = Question(title: L("Use P2P for this Jam?"), text: text, yes: L("Use P2P"), no: Say.cancel,
                                declined: { answerPeer(false) }) { answerPeer(true) }
        peerAnswered = false
        peerQuestion = question.id
        Nori.shared.question = question
    }

    private func answerPeer(_ allow: Bool) {
        guard peerQuestion != nil, !peerAnswered, peerPrompt != nil else { return }
        peerAnswered = true
        HostedJam.shared.does(.jamSet(.peerAnswer, allow))
    }

    var body: some View {
        let calls = JamCall.waiting
        ZStack {
            if let call = calls.first {
                JamCallCard(call: call, more: calls.count - 1) { opens = Nori.shared.now.jam ? .guest : .people }
                    .wearing(PlayerSheet.shared.stands ? SleeveDeck.shared.look ?? Theme.shared.look : Theme.shared.look)
                    .padding(.horizontal, 12).padding(.top, 8)
                    .transition(.opacity)
            }
        }
        .animation(Theme.shared.motion, value: calls)
        .onChange(of: peerPrompt, initial: true) { _, _ in
            if let peerQuestion, Nori.shared.question?.id == peerQuestion { Nori.shared.question = nil }
            peerQuestion = nil
            askPeer()
        }
        .onChange(of: Nori.shared.question?.id) { old, id in
            // A dismissal without an explicit answer also declines the connection.
            if let peerQuestion, old == peerQuestion { answerPeer(false) }
            if id == nil { askPeer() }
        }
        .onChange(of: calls.first) { _, call in if let call { UIAccessibility.post(notification: .announcement, argument: Say.jamCall(call)) } }
        .sheet(item: $opens) { JamSheet(way: $0).environment(\.look, Theme.shared.look) }
        // It opens in the jam it is of, and goes with it.
        .onChange(of: Nori.shared.now.jam || HostedJam.shared.on) { _, on in if !on { opens = nil } }
    }
}

private struct JamCallCard: View {
    let call: JamCall
    let more: Int
    let open: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 24, style: .continuous)
        HStack(spacing: 4) {
            Button(action: open) {
                HStack(spacing: 12) {
                    if call.member == nil { Cover(id: call.cover, side: 44) } else { Avatar(name: call.name, side: 44) }
                    VStack(alignment: .leading, spacing: 0) {
                        if call.member != nil {
                            Text(Say.jamKnocking(call.name)).type(16, .semibold, most: 22).lineLimit(2)
                        } else {
                            Text(call.title).type(16, .semibold, most: 22).lineLimit(1)
                            Text(LF("Asked by %@", call.name.isolatedName)).type(13, most: 18).foregroundStyle(look.soft).lineLimit(1)
                            if call.provider { Text(L("Downloaded to your server if accepted")).type(13, most: 18).foregroundStyle(look.soft).lineLimit(2) }
                        }
                    }
                    .multilineTextAlignment(.leading).frame(maxWidth: .infinity, alignment: .leading)
                    if more > 0 { Text("+\(more)").type(13, .semibold, .digits, most: 18).foregroundStyle(look.soft) }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(Pressed())
            GlyphButton(glyph: Iconoir.xmark, label: Say.jamRefuse, size: 22, side: 44) { call.answer(false) }
            Button { Haptics.tap(); call.answer(true) } label: {
                Glyph(Iconoir.check, 22).foregroundStyle(look.paper).frame(width: 44, height: 44).background(look.text, in: Circle())
            }
            .buttonStyle(Pressed()).accessibilityLabel(call.member == nil ? L("Accept") : Say.jamLetIn)
        }
        .foregroundStyle(look.text)
        .padding(6)
        .background(look.raised, in: shape)
        .overlay(shape.strokeBorder(look.line, lineWidth: 0.5))
        .frame(maxWidth: 480)
    }
}

struct GuestPeople: View {
    @Environment(\.look) private var look

    var body: some View {
        let jam = Nori.shared.jam
        VStack(spacing: 0) {
            JamNotes(guest: true).frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, Space.gutter)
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
            Pill(title: L("Leave"), filled: false) { nori_ios_jam_leave() }.frame(maxWidth: .infinity).padding(.top, 8)
        }
        .listsJamCalls()
    }
}

extension View {
    /// Lists who waits in the jam: they are not asked about over the app while it is on the screen.
    func listsJamCalls() -> some View {
        onChange(of: JamCall.waiting, initial: true) { _, calls in if !calls.isEmpty { Ask(name: .jamSeen).go() } }
    }
}
