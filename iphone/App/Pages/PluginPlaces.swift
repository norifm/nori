import SwiftUI

extension Glyph {
    /// A plugin's glyph by its name.
    static func plugin(_ name: String) -> [GlyphPart] {
        let all: [String: [GlyphPart]] = [
            "Sparkle": Iconoir.sparks, "Info": Iconoir.infoCircle, "Share": Iconoir.shareIos, "Link": Iconoir.shareAndroid, "Search": Iconoir.search, "Heart": Iconoir.seal, "Download": Iconoir.download,
            "Add": Iconoir.plusCircle, "Play": Iconoir.play, "Tune": Iconoir.controlSlider, "Headphones": Iconoir.headset, "Speaker": Iconoir.soundHigh, "Battery": Iconoir.battery, "Touch": Iconoir.tap,
            "Timer": Iconoir.timer, "Gauge": Iconoir.dashboardSpeed, "Wave": Iconoir.sineWave, "Bluetooth": Iconoir.bluetooth, "Gear": Iconoir.settings, "Globe": Iconoir.globe, "Key": Iconoir.key, "Person": Iconoir.user,
        ]
        return all[name] ?? Iconoir.sparks
    }
}

/// The actions plugins add to an item's menu, after nori's own. `of` names the item as the library's asks do
/// (`Thing` in crates/ios/src/phone/slots.rs).
struct PluginItems: View {
    let of: [String: Any]
    let done: () -> Void
    @State private var entries: [[String: Any]] = []
    @State private var steps: [String: Int] = [:]
    @Environment(\.look) private var look

    static func song(_ pick: SongPick) -> [String: Any] { ["song": ["list": pick.list, "index": pick.index]] }
    /// Nil for what plugins are given no menu of.
    static func collection(_ item: Item) -> [String: Any]? {
        switch item.kind {
        case "album", "downloadedAlbum": ["album": ["id": item.ref, "external": item.external]]
        case "artist", "downloadedArtist": ["artist": ["id": item.ref, "external": item.external]]
        case "playlist", "downloadedPlaylist": ["playlist": ["id": item.ref]]
        default: nil
        }
    }

    var body: some View {
        // A view of its own even with nothing in it, or nobody would ask.
        VStack(spacing: 0) {
            if !entries.isEmpty {
                Group {
                    ForEach(entries.indices, id: \.self) { i in
                        let e = entries[i], label = e["label"] as? String ?? "", most = e["steps"] as? Int ?? 0
                        if most > 0 { scale(e, label, most) } else {
                            SheetRow(title: label, glyph: Glyph.plugin(e["glyph"] as? String ?? "")) { run(e, nil); done() }
                        }
                    }
                }
                .transition(.opacity)
            }
        }
        .task {
            let all = (try? await Ask.pluginMenu(of).answer()) as? [[String: Any]] ?? []
            withAnimation(Theme.shared.fade) { entries = all }
        }
    }

    /// Stars on the row, up to `most`; the one it stands at takes them off. The menu stays open.
    private func scale(_ e: [String: Any], _ label: String, _ most: Int) -> some View {
        let id = key(e), now = steps[id] ?? e["now"] as? Int ?? 0
        return HStack(spacing: 0) {
            Glyph(Iconoir.star, 20).padding(.trailing, Space.groupInset)
            Text(label).type(16).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
            ForEach(1...min(5, most), id: \.self) { n in
                Button {
                    steps[id] = n == now ? 0 : n
                    run(e, n == now ? 0 : n)
                } label: { Glyph(n <= now ? Iconoir.starSolid : Iconoir.star, 18).foregroundStyle(look.text.opacity(n <= now ? 1 : 0.22)).frame(width: 34, height: 44).contentShape(Rectangle()) }
                    .buttonStyle(Pressed()).accessibilityLabel("\(label) \(n)").accessibilityAddTraits(n == now ? .isSelected : [])
            }
        }
        .foregroundStyle(look.text)
        .padding(.leading, Space.groupInset).padding(.trailing, Space.groupInset - 8).frame(minHeight: 48)
    }

    private func key(_ e: [String: Any]) -> String { "\(e["plugin"] ?? "") \(e["action"] ?? "")" }

    private func run(_ e: [String: Any], _ to: Int?) {
        let ask = Ask.pluginMenuRun(of, plugin: e["plugin"] as? String ?? "", action: e["action"] as? String ?? "", to: to)
        Task {
            do {
                let now = try await ask.answer()
                if to != nil { steps[key(e)] = now as? Int ?? 0 }
            } catch {
                if to != nil { steps[key(e)] = nil }
                Nori.shared.say((error as? Ask.Failure)?.refused == "Unavailable" ? L("The plugin is unavailable.") : L("The plugin could not complete the action."))
            }
        }
    }
}

/// What plugins add to a song's info, each under its name; a line with a link opens it.
struct PluginInfo: View {
    let pick: SongPick
    @State private var groups: [[String: Any]] = []

    var body: some View {
        VStack(spacing: 0) {
            ForEach(groups.indices, id: \.self) { i in
                let lines = groups[i]["lines"] as? [[String: Any]] ?? []
                Group(title: groups[i]["name"] as? String) {
                    ForEach(lines.indices, id: \.self) { n in
                        let words = lines[n]["words"] as? String ?? ""
                        if let link = (lines[n]["link"] as? String).flatMap(URL.init(string:)) { GroupRow(words, arrow: true) { UIApplication.shared.open(link) } } else { GroupRow(words) }
                    }
                }
                .transition(.opacity)
            }
        }
        .task {
            let all = (try? await Ask.pluginInfo(list: pick.list, index: pick.index).answer()) as? [[String: Any]] ?? []
            withAnimation(Theme.shared.motion) { groups = all }
        }
    }
}

/// The rows of the plugins that show on the devices sheet too, each under its name. What they change is heard at
/// once while they show.
struct PluginDevices: View {
    @State private var cards: [Plugin] = []
    @Environment(\.look) private var look
    private var hasControls: Bool { cards.contains { $0.stopped == nil } }

    var body: some View {
        VStack(spacing: 0) {
            ForEach(cards) { card in
                if let reason = card.stopping {
                    Group(title: card.name) {
                        Text(reason).type(13).foregroundStyle(look.soft).padding(.horizontal, Space.groupInset).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
                    }
                } else {
                    PluginRows(plugin: card.id, rows: card.rows.filter { $0["page"] as? String == nil }, title: card.name) { Task { await read() } }
                }
            }
        }
        .task(id: Nori.shared.changes.plugins) { await read() }
        .onChange(of: hasControls) { nori_ios_sound_page(3, $1 ? 1 : 0) }
        .onDisappear { if hasControls { nori_ios_sound_page(3, 0) } }
    }

    private func read() async { cards = ((try? await Ask.pluginDevices.answer()) as? [[String: Any]] ?? []).map(Plugin.init) }
}

/// The lines plugins say under the player's output, asked as the player comes into view and as the song changes.
/// They hang in the room under it and move nothing.
struct PluginStatus: View {
    let song: String
    @State private var lines: [String] = []
    @Environment(\.look) private var look

    var body: some View {
        VStack(spacing: 0) { ForEach(lines, id: \.self) { Text($0).type(13, most: 18).lineLimit(1) } }
            .foregroundStyle((SleeveDeck.shared.look ?? look)[.onVariant])
            .padding(.horizontal, Player.gutter).transition(.opacity)
            .task(id: "\(song) \(PlayerSheet.shared.shown)") {
                guard PlayerSheet.shared.shown else { return }
                let all = (try? await Ask.pluginStatus.answer()) as? [String] ?? []
                if all != lines { withAnimation(Theme.shared.fade) { lines = all } }
            }
    }
}
