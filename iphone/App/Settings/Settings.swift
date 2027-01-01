import SwiftUI

/// Settings' root: the core's pages in its order, with a search over every row.
struct SettingsRoot: View {
    @State private var query = ""
    @State private var all: [[String: Any]] = []
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    /// A setting or a page, with what else it is found by.
    private struct Hit: Identifiable {
        let page: String, title: String, detail: String, route: Route
        var words: [String] = []
        var id: String { page + title }
    }

    var body: some View {
        let _ = Nori.shared.changes
        let pages = (try? Ask(name: .settingsPages).send().get()) as? [String] ?? []
        SettingsScroll {
            PageTitle(Say.settingsTitle)
            Field(hint: L("Search settings"), text: $query, glyph: Iconoir.search).padding(.horizontal, Space.gutter).padding(.top, 4)
            if query.isEmpty {
                // One card, in the core's order; the plugins go before About.
                Group {
                    if pages.contains("Servers") { GroupRow(SettingWords.page("Servers").name, detail: SettingWords.page("Servers").line, glyph: Iconoir.server, arrow: true) { push(.profiles) } }
                    ForEach(pages.filter { !["Servers", "LyricsSources", "About"].contains($0) }, id: \.self) { p in
                        let words = SettingWords.page(p)
                        GroupRow(words.name, detail: words.line, glyph: SettingsRoot.glyph(p), arrow: true) { push(.settings(p)) }
                    }
                    GroupRow(SettingWords.plugins, detail: SettingWords.pluginsLine, glyph: Iconoir.sparks, arrow: true) { push(.plugins) }
                    GroupRow(SettingWords.page("About").name, detail: SettingWords.page("About").line, glyph: Iconoir.infoCircle, arrow: true) { push(.settings("About")) }
                    if nori_ios_support_offered() != 0 { GroupRow(Say.supportTitle, glyph: Iconoir.sealOutline, arrow: true) { push(.support) } }
                }
            } else {
                let found = hits
                if found.isEmpty { if !all.isEmpty { Empty(title: LF("Nothing matches \"%@\"", query)) } } else { Group { ForEach(found) { h in GroupRow(h.title, detail: h.detail, arrow: true) { push(h.route) } } } }
            }
        }
        .task(id: query.isEmpty) { if !query.isEmpty { all = (try? await Ask(name: .settingsAll).answer()) as? [[String: Any]] ?? [] } }
    }

    static func glyph(_ page: String) -> [GlyphPart] {
        ["Playing": Iconoir.play, "Sound": Iconoir.controlSlider, "Look": Iconoir.palette, "Lyrics": Iconoir.quoteMessage, "Library": Iconoir.albumList, "Devices": Iconoir.computer, "Data": Iconoir.cloudDownload][page] ?? Iconoir.settings
    }

    /// Titles first, then anything whose words hold the query, each in the pages' order.
    private var hits: [Hit] {
        let q = query.trimmingCharacters(in: .whitespaces), holds = { (s: String) in s.localizedStandardContains(q) }
        var seen: Set<String> = []
        let each = entries.filter { seen.insert($0.id).inserted }
        return each.filter { holds($0.title) } + each.filter { h in !holds(h.title) && h.words.contains(where: holds) }
    }

    /// Every page, and every row shown on one, that opens what it stands for.
    private var entries: [Hit] {
        let place = { (page: String, hint: String) in hint.isEmpty ? page : LF("%1$@ · %2$@", page, hint) }
        var out: [Hit] = []
        for p in all {
            let page = p["page"] as? String ?? "", words = SettingWords.page(page)
            if !words.line.isEmpty { out.append(Hit(page: page, title: words.name, detail: words.line, route: page == "Servers" ? .profiles : .settings(page), words: [words.line])) }
            let sections = p["sections"] as? [[String: Any]] ?? []
            if sections.contains(where: { $0["id"] as? String == "AdvancedOutput" }) {
                out.append(Hit(page: page, title: Say.advanced, detail: words.name, route: .setting(page, Say.advanced)))
            }
            for r in sections.flatMap({ $0["rows"] as? [[String: Any]] ?? [] }) where r["shown"] as? Bool ?? true {
                guard let item = r["item"] as? [String: Any], let title = SettingRow.title(item) else { continue }
                let hint = SettingWords.hint(item["name"] as? String ?? item["to"] as? String ?? item["action"] as? String ?? item["id"] as? String ?? item["kind"] as? String ?? "")
                var route = Route.setting(page, title), found = [hint]
                // Keep the previous output labels searchable after moving the controls.
                switch item["name"] as? String {
                case "profilePerOutput": found.append(L("Remember sound per device"))
                case "soundBypass": found.append(L("No processing on this output"))
                case "hiRes": found.append(L("High quality output"))
                case "maxRate": found.append(L("Highest sample rate"))
                default: break
                }
                switch item["to"] as? String {
                case "Equalizer":
                    route = .equalizer
                    found += [L("Graphic"), L("Parametric"), L("Presets"), L("Headphone presets"), L("Profiles"), L("Auto pre-amp"), L("Balance"), L("Mono"), L("Limiter"), L("Frequency"), L("Gain"), L("Paste a preset"), L("Filter type"), L("Audio channel"), "EQ", "Equalizer", "AutoEQ"]
                case "HomeRows": route = .settings("HomeRows")
                case "LyricsSources": route = .settings("LyricsSources")
                case "YourDevices": route = .yourDevices
                default: if page == "Servers" { route = .profiles }
                }
                out.append(Hit(page: page, title: title, detail: place(words.name, hint), route: route, words: found))
                // Your devices draws these itself: no page of the core's lists them.
                if item["to"] as? String == "YourDevices" {
                    for name in ["sync", "syncServer"] { out.append(Hit(page: "YourDevices", title: SettingWords.title(name), detail: place(title, SettingWords.hint(name)), route: .yourDevices, words: [SettingWords.hint(name)])) }
                }
            }
        }
        out.append(Hit(page: "Licences", title: Say.licences, detail: SettingWords.hint("Licences"), route: .licences, words: [SettingWords.hint("Licences")]))
        out.append(Hit(page: "Plugins", title: SettingWords.plugins, detail: SettingWords.pluginsLine, route: .plugins, words: [SettingWords.pluginsLine]))
        return out
    }
}

/// A settings page's scroll: groups under its name, on the season's paper.
struct SettingsScroll<Content: View>: View {
    @Environment(\.sought) private var sought
    var reveal: String?
    @ViewBuilder let content: Content
    var body: some View {
        let look = Theme.shared.look
        ScrollViewReader { reader in
            ScrollView { VStack(alignment: .leading, spacing: 0) { content }.padding(.bottom, Space.section) }
                .onChange(of: reveal) { if let reveal { reader.scrollTo(reveal) } }
                .task(id: sought) {
                    guard !sought.isEmpty else { return }
                    // Once the page has come in.
                    try? await Task.sleep(for: .milliseconds(Stage.shared.fadeMs))
                    withAnimation(Theme.shared.motion) { reader.scrollTo(sought, anchor: UnitPoint(x: 0, y: 0.2)) }
                }
        }
            .scrollDismissesKeyboard(.interactively)
            .background(look.paper.ignoresSafeArea())
            .modifier(UnderClock())
            .wearing(look)
            .toolbar(.hidden, for: .navigationBar)
            .preference(key: PaperKey.self, value: look)
    }
}

private struct SoughtKey: EnvironmentKey { static var defaultValue: String { "" } }

extension EnvironmentValues {
    /// The title of the setting searched for, which its page goes to and shows.
    var sought: String { get { self[SoughtKey.self] } set { self[SoughtKey.self] = newValue } }
}

/// The wash over the setting searched for, going once it was seen.
struct Spotlight: ViewModifier {
    let title: String
    @Environment(\.sought) private var sought
    @Environment(\.look) private var look
    @State private var gone = false

    func body(content: Content) -> some View {
        // Told by a view of its own under the row: the card gives its rows names of theirs.
        content.background { Color.clear.id(title) }.background {
            if !title.isEmpty, title == sought {
                look.text.opacity(gone ? 0 : 0.1).task {
                    try? await Task.sleep(for: .milliseconds(900))
                    withAnimation(.timingCurve(0.4, 0, 0.2, 1, duration: 1.4)) { gone = true }
                }
            }
        }
    }
}

/// One of the core's settings pages, drawn from its sections and rows.
struct SettingsGroupPage: View {
    let page: String
    @State private var sections: [[String: Any]] = []
    @State private var read = false
    @State private var advanced: Bool?
    @Environment(\.sought) private var sought
    @Environment(\.look) private var look

    var body: some View {
        let words = SettingWords.page(page)
        SettingsScroll(reveal: advanced == true ? "AdvancedOutput" : nil) {
            PushedTitle(words.name)
            if page == "About" { AboutRows(first: true) }
            ForEach(sections.indices, id: \.self) { i in
                let s = sections[i], id = s["id"] as? String ?? "", rows = (s["rows"] as? [[String: Any]] ?? []).filter { $0["shown"] as? Bool ?? true }
                if !rows.isEmpty {
                    if id == "Theme" { LookControls() }
                    else if id == "HomeRows" || id == "HomeHidden" { HomeRowsGroup(title: SettingWords.section(id), rows: rows, on: id == "HomeRows", changed: load) }
                    else if id == "AskedOrder" { LyricsServices(rows: rows, changed: load) }
                    else if page == "Sound" && id == "Output" {
                        let output = takenValue(nori_ios_output_look()) as? [String: Any] ?? [:]
                        Group(title: Say.outputDescription(port: output["port"] as? Int ?? 0, name: output["name"] as? String)) { controls(rows) }
                    }
                    else if id == "AdvancedOutput" { advancedOutput(rows).id(id) }
                    else { Group(title: links(rows.first, SettingWords.section(id)) ? nil : SettingWords.section(id)) { controls(rows) } }
                }
            }
            if page == "About" { AboutRows(first: false) }
        }
        .modifier(BackupAsked(on: page == "Data"))
        .onAppear {
            load()
            // What is changed here is heard at once.
            if page == "Sound" { nori_ios_sound_page(2, 1) }
        }
        .onDisappear { if page == "Sound" { nori_ios_sound_page(2, 0) } }
        .onChange(of: Nori.shared.changes) { load() }
    }

    private func controls(_ rows: [[String: Any]]) -> some View {
        ForEach(rows.indices, id: \.self) { i in
            SettingRow(row: rows[i], changed: load).modifier(Spotlight(title: SettingRow.title(rows[i]["item"] as? [String: Any] ?? [:]) ?? ""))
        }
    }

    /// Show a searched-for control before the page scrolls to it.
    private func advancedOutput(_ rows: [[String: Any]]) -> some View {
        let expanded = advanced ?? (sought == Say.advanced || rows.contains { SettingRow.title($0["item"] as? [String: Any] ?? [:]) == sought })
        return Group {
            GroupRow(title: Say.advanced, action: { advanced = !expanded }) {
                Glyph(Iconoir.navArrowDown, 20).foregroundStyle(look.soft).rotationEffect(.degrees(expanded ? 180 : 0))
            }.modifier(Spotlight(title: Say.advanced))
            if expanded { controls(rows) }
        }
    }

    /// A section whose first row is a link of its own name says it once.
    private func links(_ row: [String: Any]?, _ name: String) -> Bool {
        guard let item = row?["item"] as? [String: Any], item["kind"] as? String == "link" else { return false }
        return SettingRow.title(item) == name
    }

    private func load() {
        let found = (try? Ask.settingsPage(page).send().get()) as? [[String: Any]] ?? []
        if read { withAnimation(Theme.shared.fade) { sections = found } } else { sections = found }
        read = true
    }
}

/// One row the core laid out.
struct SettingRow: View {
    let row: [String: Any]
    let changed: () -> Void
    @Environment(\.push) private var push
    @Environment(\.look) private var look
    @State private var level: Double?
    @State private var clearingDownloads = false

    private var item: [String: Any] { row["item"] as? [String: Any] ?? [:] }
    private var name: String { item["name"] as? String ?? "" }
    private var value: String { item["value"] as? String ?? "" }
    private var indent: Bool { (row["depth"] as? Int ?? 0) > 0 }

    static func title(_ item: [String: Any]) -> String? {
        switch item["kind"] as? String {
        case "setting": return SettingWords.title(item["name"] as? String ?? "")
        case "link":
            return ["Equalizer": SettingWords.equalizer, "HomeRows": SettingWords.homeRows, "LyricsSources": SettingWords.lyricsSources, "YourDevices": SettingWords.yourDevices][item["to"] as? String ?? ""]
        case "action":
            return ["SyncLibrary": SettingWords.offlineSearch, "ClearDownloads": SettingWords.downloads, "ClearStream": SettingWords.streamed, "ClearCovers": SettingWords.covers, "ClearLyrics": SettingWords.lyricsCache, "MakeBackup": SettingWords.backUp, "RestoreBackup": SettingWords.restore, "CheckUpdate": L("Check for updates")][item["action"] as? String ?? ""]
        case "stored": return SettingWords.stored
        case "lyricsSource": return SettingWords.service(item["id"] as? String ?? "").name
        case "unsent": return SettingWords.unsent
        default: return nil
        }
    }

    var body: some View {
        content.disabled(row["enabled"] as? Bool == false)
    }

    @ViewBuilder private var content: some View {
        let title = SettingRow.title(item) ?? ""
        switch item["kind"] as? String {
        case "setting": setting(title)
        case "link": link(title)
        case "action": action(title)
        case "note": Text(item["note"] as? String == "LyricsSources" ? SettingWords.sourcesNote : "").type(14).foregroundStyle(look.soft).padding(Space.groupInset)
        case "stored": Stored(profiles: item["profiles"] as? [[String: Any]] ?? [], stream: item["stream"] as? Int ?? 0, covers: item["covers"] as? Int ?? 0, lyrics: item["lyrics"] as? Int ?? 0)
        case "compression": Compressing().opacity(row["enabled"] as? Bool == false ? 0.38 : 1)
        case "unsent": GroupRow(SettingWords.unsent, detail: unsent)
        default: EmptyView()
        }
    }

    @ViewBuilder private func setting(_ title: String) -> some View {
        let options = item["options"] as? [String] ?? []
        let omitDetail = (name == "autoMix" && item["costs"] as? Bool != true) || (name == "headphoneSound" && row["enabled"] as? Bool == false)
        let detail = omitDetail ? "" : SettingWords.detail(name)
        switch item["type"] as? String {
        case "Switch": SwitchRow(title: title, detail: detail, indent: indent, on: item["value"] as? Bool == true) { set($0 ? "true" : "false") }
        case "Level":
            let min = (item["min"] as? NSNumber)?.doubleValue ?? 0, max = (item["max"] as? NSNumber)?.doubleValue ?? 1, now = level ?? (item["value"] as? NSNumber)?.doubleValue ?? min
            VStack(alignment: .leading, spacing: 2) {
                Text("\(title): \(now <= 0 ? SettingWords.off : String(format: "+%.1f dB", now))").type(13, .medium).opacity(row["enabled"] as? Bool == false ? 0.38 : 1)
                NoriSlider(value: now, range: min...max, step: 0.5, insetThumb: true) { if $0 != level { level = $0; Setting.set(name, String($0)) } } ended: { level = nil; changed() }.accessibilityLabel(title)
            }
            .padding(.horizontal, Space.groupInset).padding(.top, 10)
        case "Flags":
            let on = Set(value.split(separator: ",").map(String.init))
            choices(title, detail, options, many: true) { on.contains($0) } pick: { o in set(options.filter { ($0 == o) != on.contains($0) }.joined(separator: ",")) }
        default:
            if item["chips"] as? Bool == true { choices(title, detail, options) { $0 == value } pick: { set($0) } } else {
                Menu {
                    ForEach(options, id: \.self) { o in Button { set(o) } label: { if o == value { Label(SettingWords.option(name, o, in: options), systemImage: "checkmark") } else { Text(SettingWords.option(name, o, in: options)) } } }
                } label: { GroupRow(title, detail: detail, value: SettingWords.option(name, value, in: options), arrow: true, indent: indent).contentShape(Rectangle()) }
            }
        }
    }

    private func choices(_ title: String, _ detail: String, _ options: [String], many: Bool = false, _ on: @escaping (String) -> Bool, pick: @escaping (String) -> Void) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(title).type(16)
            if !detail.isEmpty { Text(detail).type(13).foregroundStyle(look.soft) }
            Choices(all: options, words: { SettingWords.option(name, $0, in: options) }, on: on, many: many, pick: pick).padding(.top, 10)
        }
        .padding(.leading, indent ? Space.groupInset + 20 : Space.groupInset).padding(.trailing, Space.groupInset).padding(.vertical, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .opacity(row["enabled"] as? Bool == false ? 0.38 : 1)
    }

    @ViewBuilder private func link(_ title: String) -> some View {
        switch item["to"] as? String {
        case "Equalizer":
            let status = item["eq"] as? String
            let bypassed = status == "NoProcessing"
            GroupRow(title, detail: bypassed ? SettingWords.bypassed : nil, value: bypassed ? nil : (status == "On" ? SettingWords.on : SettingWords.off), arrow: true) { push(.equalizer) }
        case "HomeRows": GroupRow(title, arrow: true) { push(.settings("HomeRows")) }
        case "LyricsSources":
            let n = item["sources"] as? Int ?? 0
            GroupRow(title, value: n == 0 ? SettingWords.lyricsSourcesNone : LP("settings_lyrics_sources_on", n, "%d on", "%d on"), arrow: true, indent: indent) { push(.settings("LyricsSources")) }.opacity(n == 0 ? 0.6 : 1)
        case "YourDevices": GroupRow(title, arrow: true) { push(.yourDevices) }
        default: EmptyView()
        }
    }

    @ViewBuilder private func action(_ title: String) -> some View {
        let what = item["action"] as? String ?? "", bytes = Size.words(item["bytes"] as? Int ?? 0)
        switch what {
        case "SyncLibrary": button(title, Nori.shared.indexStopped ?? indexed, item["syncing"] as? Bool == true ? SettingWords.updating : SettingWords.update, wrong: Nori.shared.indexStopped != nil) { run(what) }
        case "ClearDownloads":
            button(title, L("Downloaded songs for this profile."), clearingDownloads ? L("Clearing…") : clear) {
                let profile = Nori.shared.changes.profile
                Nori.shared.question = Question(title: L("Clear downloads?"), text: L("This removes downloads for this profile, cancels pending downloads and turns off automatic downloads. Your library stays intact."), yes: SettingWords.clear, no: Say.cancel, destructive: true) {
                    clearingDownloads = true
                    Task {
                        defer { clearingDownloads = false }
                        guard Nori.shared.changes.profile == profile else { return }
                        _ = try? await Ask.settingsDo(what).answer()
                        changed()
                    }
                }
            }
            .disabled(clearingDownloads)
        case "ClearStream": button(title, SettingWords.streamedDetail, clear) { run(what) }
        case "ClearCovers": button(title, SettingWords.coversDetail, clear) { run(what) }
        case "ClearLyrics":
            button(title, LF("%1$@ from the web. Fetched again when needed.", bytes), clear) {
                Nori.shared.question = Question(title: SettingWords.clearLyricsTitle, text: LF("Lyrics found online (%1$@) are looked up again when needed. Your server's lyrics stay.", bytes), yes: SettingWords.clear, no: Say.cancel, destructive: true) { run(what) }
            }
        case "CheckUpdate":
            let updates = Updates.shared
            switch updates.state {
            case .available: button(title, updates.line, L("Update")) { updates.update() }
            case .noFile(_, let page): button(title, updates.line, L("View")) { if let url = URL(string: page) { UIApplication.shared.open(url) } }
            default: button(title, updates.line, L("Check"), wrong: { if case .failed = updates.state { return true } else { return false } }()) { updates.check(asked: true) }
            }
        case "MakeBackup": button(title, Backups.shared.made.isEmpty ? SettingWords.backUpDetail : Backups.shared.made, Say.save, wrong: Backups.shared.wrong == .make) { Backups.shared.asked = .make }.disabled(Backups.shared.busy)
        case "RestoreBackup":
            let b = Backups.shared
            // After a restore that left the pairing behind, the row offers pairing again.
            button(title, b.restored.isEmpty ? SettingWords.restoreDetail : b.restored, b.unpaired ? Say.syncPair : L("Open"), wrong: { if case .restore = b.wrong { return true } else { return false } }()) {
                if b.unpaired { push(.pair("")) } else { FilePicker.pick([.data]) { b.asked = .restore($0) } }
            }
            .disabled(b.busy)
        default: EmptyView()
        }
    }

    private var indexed: String {
        let n = item["index"] as? [Int] ?? []
        let counts = LF("%1$@ · %2$@ · %3$@ on this device", Say.songs(n[safe: 0] ?? 0), Say.albums(n[safe: 1] ?? 0), LP("settings_artists", n[safe: 2] ?? 0, "%d artist", "%d artists"))
        guard let failed = item["coversFailed"] as? Int, failed > 0 else { return counts }
        return counts + "\n" + LP("settings_covers_failed", failed, "%d album cover couldn't be saved", "%d album covers couldn't be saved")
    }

    private var clear: String { item["busy"] as? Bool == true ? L("Clearing…") : SettingWords.clear }

    /// What the server has yet to hear of, and what it would not take.
    private var unsent: String {
        let waiting = item["waiting"] as? Int ?? 0, dropped = item["dropped"] as? Int ?? 0
        return [waiting > 0 ? LP("settings_unsent_waiting", waiting, "%d waiting for the server", "%d waiting for the server") : "", dropped > 0 ? LP("settings_unsent_dropped", dropped, "%d the server would not take", "%d the server would not take") : ""].filter { !$0.isEmpty }.joined(separator: " · ")
    }

    /// A row that does something as a whole, the word for it at its end.
    private func button(_ title: String, _ detail: String, _ words: String, wrong: Bool = false, _ run: @escaping () -> Void) -> some View {
        Button(action: run) {
            HStack(spacing: 0) {
                VStack(alignment: .leading, spacing: 0) {
                    Text(title).type(16).foregroundStyle(look.text).fixedSize(horizontal: false, vertical: true)
                    if !detail.isEmpty { Text(detail).type(13).foregroundStyle(wrong ? .wrong : look.soft).multilineTextAlignment(.leading).fixedSize(horizontal: false, vertical: true) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                Text(words).type(14, .semibold, most: 20).foregroundStyle(look.text).padding(.leading, 12)
            }
            .padding(.horizontal, Space.groupInset).padding(.vertical, 8).frame(minHeight: 52).contentShape(Rectangle())
            .opacity(row["enabled"] as? Bool == false ? 0.38 : 1)
        }
        .buttonStyle(Pressed())
    }

    private func run(_ what: String) { Ask.settingsDo(what).go(); DispatchQueue.main.asyncAfter(deadline: .now() + 0.4, execute: changed) }

    private func set(_ v: String) {
        Setting.set(name, v)
        changed()
    }
}

/// What a meter reads, on its beat while the page is on the screen.
struct Metered<Content: View>: View {
    let compressor: Bool
    var active = true
    @ViewBuilder let content: (Double) -> Content
    @Environment(\.scenePhase) private var phase
    var body: some View {
        TimelineView(.animation(minimumInterval: 0.12, paused: !active || phase != .active || PlayerSheet.shared.stands || !Nori.shared.now.playing)) { _ in
            content(active ? Double(nori_ios_meter(compressor ? 1 : 0)) : 0)
        }
    }
}

/// What the compressor takes off now; the bar's whole width is 20 dB.
private struct Compressing: View {
    @Environment(\.look) private var look
    @Environment(\.isEnabled) private var enabled
    @State private var visible = false
    var body: some View {
        Metered(compressor: true, active: visible && enabled) { db in
            VStack(alignment: .leading, spacing: 6) {
                Text(db > 0.05 ? LF("Compressing: −%1$@ dB", String(format: "%.1f", db)) : L("Not compressing now")).type(12, .medium).foregroundStyle(db > 0.05 ? look.text : look.soft)
                GeometryReader { g in
                    Capsule().fill(look[.surfaceVariant]).overlay(alignment: .leading) { Capsule().fill(look.text).frame(width: g.size.width * min(1, max(0, db / 20))) }
                }
                .frame(height: 4)
            }
        }
        .padding(.leading, Space.groupInset + 20).padding(.trailing, Space.groupInset).padding(.vertical, 8)
        .onScrollVisibilityChange(threshold: 0.01) { visible = $0 }
        .accessibilityElement(children: .combine)
    }
}

/// What is stored here, by kind, as one bar.
private struct Stored: View {
    let profiles: [[String: Any]], stream: Int, covers: Int, lyrics: Int
    @Environment(\.look) private var look
    var body: some View {
        let facts = takenValue(nori_ios_facts()) as? [String: Any] ?? [:], theme = Theme.shared.look
        let parts: [(String, Int)] = [(SettingWords.streamed, stream), (LP("settings_stored_downloads", facts["downloaded"] as? Int ?? 0, "%d download", "%d downloads"), profiles.isEmpty ? facts["downloadBytes"] as? Int ?? 0 : profiles.reduce(0) { $0 + ($1["bytes"] as? Int ?? 0) }), (SettingWords.covers, covers), (SettingWords.lyricsCache, lyrics), (SettingWords.storedLibrary, facts["db"] as? Int ?? 0)]
        // The season's accent and its other color for the audio, then steps of its ink (the core's `usage_accents`).
        let total = max(1, parts.reduce(0) { $0 + $1.1 }), colors = [theme.lit, theme.switched, theme.veil(0.55), theme.veil(0.36), theme.veil(0.22)]
        VStack(alignment: .leading, spacing: 10) {
            HStack { Text(SettingWords.stored).type(16); Spacer(); Text(Size.words(total)).type(16).foregroundStyle(look.soft) }
            GeometryReader { g in
                let shown = parts.indices.filter { parts[$0].1 > 0 }
                HStack(spacing: 2) { ForEach(shown, id: \.self) { i in Rectangle().fill(colors[i]).frame(width: max(0, (g.size.width - 2 * CGFloat(max(0, shown.count - 1))) * CGFloat(parts[i].1) / CGFloat(total))) } }
            }
            .frame(height: 10).background(look.line).clipShape(RoundedRectangle(cornerRadius: 5))
            VStack(spacing: 4) {
                ForEach(parts.indices, id: \.self) { i in
                    HStack(spacing: 8) { Circle().fill(colors[i]).frame(width: 8, height: 8); Text(parts[i].0); Spacer(); Text(Size.words(parts[i].1)) }
                    // The downloads, each profile's under them, in from the dot.
                    if i == 1 { ForEach(profiles.indices, id: \.self) { n in
                        HStack { Text(profiles[n]["name"] as? String ?? L("A removed profile")).lineLimit(1); Spacer(); Text(Size.words(profiles[n]["bytes"] as? Int ?? 0)) }.padding(.leading, 16)
                    } }
                }
            }
            .type(13).foregroundStyle(look.soft)
        }
        .padding(.horizontal, Space.groupInset).padding(.vertical, 12)
        .accessibilityElement(children: .combine)
    }
}

/// The seasons as tiles on the page, each its season's paper with its kanji in its accent, over the switch that
/// lets the calendar choose; then the appearance and the language.
struct LookControls: View {
    var language = true
    @Environment(\.look) private var look

    var body: some View {
        let theme = Theme.shared, now = theme.calendar.season, follows = theme.season == "FOLLOW", tiles = theme.tiles
        VStack(alignment: .leading, spacing: 0) {
            GroupLabel(text: SettingWords.title("season"))
            HStack(spacing: 10) {
                ForEach(0..<4, id: \.self) { i in
                    let p = Look(tiles[i]), on = follows ? Int(now) == i : theme.season == Theme.seasons[i]
                    Button { Setting.set("season", Theme.seasons[i]) } label: {
                        VStack(spacing: 6) {
                            Glyph([Iconoir.spring, Iconoir.summer, Iconoir.autumn, Iconoir.winter][i], 32).foregroundStyle(p.lit)
                                .frame(maxWidth: .infinity).frame(height: 72)
                                .background(p.paper, in: RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
                                .overlay(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous).strokeBorder(on ? p.lit : look.line, lineWidth: on ? 2 : 0.5))
                            Text(SettingWords.option("season", Theme.seasons[i], in: ["FOLLOW"] + Theme.seasons)).type(12, .medium, most: 16).foregroundStyle(on ? look.text : look.soft).lineLimit(1).minimumScaleFactor(0.7)
                        }
                        .animation(Theme.shared.fade, value: on)
                    }
                    .buttonStyle(Pressed())
                    .accessibilityAddTraits(on ? .isSelected : [])
                }
            }
            .padding(.horizontal, 16)
            .modifier(Spotlight(title: SettingWords.title("season")))
            Group { SwitchRow(title: SettingWords.follow, on: follows) { Setting.set("season", $0 ? "FOLLOW" : Theme.seasons[Int(now)]) } }
            Group(title: SettingWords.section("Theme")) {
                VStack(alignment: .leading, spacing: 10) {
                    Text(SettingWords.title("theme")).type(16)
                    Choices(all: Theme.modes, words: { SettingWords.option("theme", $0, in: Theme.modes) }, on: { theme.mode == $0 }) { Setting.set("theme", $0) }
                }
                .padding(.horizontal, Space.groupInset).padding(.vertical, 12)
                .modifier(Spotlight(title: SettingWords.title("theme")))
                let lang = Setting.value("language") ?? "SYSTEM"
                if language { Menu {
                    ForEach(Say.languageCodes, id: \.self) { c in
                        Button { Setting.set("language", c) } label: { if c == lang { Label(Say.languageChoice(c), systemImage: "checkmark") } else { Text(Say.languageChoice(c)) } }
                    }
                } label: { GroupRow(Say.language, value: Say.languageChoice(lang), arrow: true) }.modifier(Spotlight(title: SettingWords.title("language"))) }
            }
        }
    }
}

/// Home's rows, shown or not; those shown are held and moved into order.
private struct HomeRowsGroup: View {
    let title: String
    let rows: [[String: Any]]
    let on: Bool
    let changed: () -> Void

    var body: some View {
        let names = rows.map { ($0["item"] as? [String: Any])?["name"] as? String ?? "" }
        Group(title: on ? L("Hold a row to move it") : title) {
            if on { HoldToMove(ids: names, move: { nori_ios_home_row_move(Int32($0), Int32($1)); done() }) { line(names[$0]) } } else { ForEach(names, id: \.self) { line($0) } }
        }
    }

    private func line(_ name: String) -> some View {
        GroupRow(title: Say.homeRow(name)) {
            Toggle(Say.homeRow(name), isOn: Binding(get: { on }, set: { nori_ios_home_row_set(name, $0 ? 1 : 0); done() })).toggleStyle(NoriToggle(bare: true))
        }
    }

    private func done() {
        Nori.shared.settingsChanged()
        changed()
    }
}

/// The lyrics services in the order they are asked, held and moved, each switched and keyed where it stands.
private struct LyricsServices: View {
    let rows: [[String: Any]]
    let changed: () -> Void
    /// The service whose key is asked for: whether it works only with one, and whether one is saved.
    private struct Keying { let id: String, needs: Bool, set: Bool }
    @State private var keying: Keying?
    @State private var key = ""
    @State private var told = false
    @Environment(\.look) private var look

    var body: some View {
        let sources = rows.compactMap { $0["item"] as? [String: Any] }.filter { $0["kind"] as? String == "lyricsSource" }, ids = sources.map { $0["id"] as? String ?? "" }
        VStack(alignment: .leading, spacing: 0) {
            ZStack(alignment: .trailing) {
                GroupLabel(text: L("Source order"))
                Button { withAnimation(Theme.shared.motion) { told.toggle() } } label: {
                    HStack(spacing: 2) { Text(L("Details")).type(14, .semibold, most: 20); Glyph(Iconoir.navArrowRight, 16).rotationEffect(.degrees(told ? 90 : 0)) }
                        .foregroundStyle(look.text).padding(.horizontal, 10).frame(minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(Pressed()).padding(.trailing, 14).padding(.top, 6)
            }
            Group(note: Setting.value("lyricsOnline") == "true" ? SettingWords.sourcesNote : SettingWords.sourcesNoteOff) {
                HoldToMove(ids: ids, move: { from, to in
                    Setting.set("lyricsMove", "\(ids[from]):\(to - from)")
                    changed()
                }) { i in line(sources[i], ids[i]) }
            }
            .padding(.top, -6)
        }
        .alert(keying.map { LF("%@ key", SettingWords.service($0.id).name) } ?? "", isPresented: Binding(get: { keying != nil }, set: { if !$0 { keying = nil } }), presenting: keying) { k in
            let typed = key.trimmingCharacters(in: .whitespaces)
            SecureField(Say.apiKey, text: $key)
            Button(Say.cancel, role: .cancel) {}
            Button(Say.save) {
                Setting.set("lyricsKey:\(k.id)", typed)
                if !typed.isEmpty { Setting.set("lyricsService:\(k.id)", "true") }
                changed()
            }
            .disabled(k.needs && !k.set && typed.isEmpty)
        } message: { k in
            Text(k.set ? (k.needs ? L("A new key replaces the one saved. Save it empty to remove the key and turn its services off.") : L("A new key replaces the saved one. Save it empty to remove it."))
                : k.needs ? L("Your own PaxSenix key, for its Spotify and Musixmatch lyrics. The service is on once it is saved.") : L("Optional. With a key, BetterLyrics also finds lyrics it hasn't stored yet."))
        }
    }

    private func line(_ s: [String: Any], _ id: String) -> some View {
        let words = SettingWords.service(id), on = s["on"] as? Bool ?? false, saved = s["keySet"] as? Bool ?? false
        let ask = { key = ""; keying = Keying(id: id, needs: s["needsKey"] as? Bool ?? false, set: saved) }
        return HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 0) {
                Text(words.name).type(16).foregroundStyle(on ? look.text : look.soft)
                if told { Text(saved ? LF("%@ Key set.", words.about) : words.about).type(13).foregroundStyle(look.soft).fixedSize(horizontal: false, vertical: true).transition(.opacity) }
                if s["key"] as? String != "None" {
                    Button(s["key"] as? String == "Change" ? L("Change key") : L("Add key"), action: ask).type(13, .semibold, most: 19).foregroundStyle(look.text).buttonStyle(Pressed()).padding(.top, 4)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Toggle(words.name, isOn: Binding(get: { on }, set: { turn in
                if turn, s["asksKey"] as? Bool == true { ask() } else { Setting.set("lyricsService:\(id)", turn ? "true" : "false"); changed() }
            })).toggleStyle(NoriToggle(bare: true))
        }
        .padding(.horizontal, Space.groupInset).padding(.vertical, 10).frame(minHeight: 56)
    }
}

/// Pieces laid in lines as wide as there is room for.
struct Wrap: Layout {
    var spacing: CGFloat = 8

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize { place(subviews, in: proposal.width ?? .infinity).size }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (view, at) in zip(subviews, place(subviews, in: bounds.width).points) { view.place(at: CGPoint(x: bounds.minX + at.x, y: bounds.minY + at.y), proposal: .unspecified) }
    }

    private func place(_ views: Subviews, in width: CGFloat) -> (size: CGSize, points: [CGPoint]) {
        var (x, y, line, widest) = (CGFloat(0), CGFloat(0), CGFloat(0), CGFloat(0)), points: [CGPoint] = []
        for v in views {
            let s = v.sizeThatFits(.unspecified)
            if x > 0, x + s.width > width { x = 0; y += line + spacing; line = 0 }
            points.append(CGPoint(x: x, y: y))
            x += s.width + spacing
            (line, widest) = (max(line, s.height), max(widest, x - spacing))
        }
        return (CGSize(width: min(widest, width), height: y + line), points)
    }
}

/// Making a backup, or restoring the one at a file.
enum BackupWay: Equatable { case make, restore(URL) }

/// Backups made and restored, and how the last of each went, which its row says until the app closes.
@MainActor @Observable final class Backups {
    static let shared = Backups()
    /// The password is asked for this one.
    var asked: BackupWay?
    private(set) var made = ""
    private(set) var restored = ""
    private(set) var busy = false
    private(set) var wrong: BackupWay?
    /// The backup's device was paired and this one isn't.
    private(set) var unpaired = false

    /// Goes on with `way` under `password`; `heard` takes how it went, for a page without the rows.
    func go(_ way: BackupWay, _ password: String, heard: @escaping (String) -> Void = { _ in }) {
        guard !busy, !password.isEmpty else { return }
        (busy, wrong) = (true, nil)
        let say = { (words: String) in if way == .make { self.made = words } else { self.restored = words }; heard(words) }
        if way == .make { made = L("Working…") } else { restored = L("Working…") }
        Task {
            do throws(BridgeFailure) {
                switch way {
                case .make:
                    let file = FileManager.default.temporaryDirectory.appendingPathComponent("nori-\(Date().formatted(.iso8601.year().month().day())).noribackup")
                    try await Ask.backupMake(path: file.path, password: password).answer()
                    FilePicker.save(file) { say($0 ? L("Backup saved.") : "") }
                case .restore(let file):
                    let d = try await Ask.backupRestore(path: file.path, password: password).answer() as? [String: Any] ?? [:]
                    Haptics.done()
                    unpaired = d["pairing"] as? Bool ?? false
                    say(([d["warning"] as? Bool == true ? L("Settings were restored, but some favorites could not be saved.") : L("Restored.")]
                        + (d["plugins"] as? [[String: Any]] ?? []).compactMap(back) + (unpaired ? [L("Pairing wasn’t restored.")] : [])).joined(separator: " "))
                    Nori.shared.reopen()
                }
            } catch {
                wrong = way
                say(Say.failure(error, during: Say.failed))
            }
            busy = false
        }
    }

    /// A plugin that didn't come back as it was kept.
    private func back(_ p: [String: Any]) -> String? {
        let id = p["id"] as? String ?? "", detail = p["detail"] as? String ?? ""
        switch p["back"] as? String {
        case "other": return LF("%1$@ came back at %2$@", id, detail)
        case "fromFile": return LF("%1$@ was installed from a file: install it again", id)
        case "unavailable": return LF("Could not restore %1$@. %2$@", id, detail)
        default: return nil
        }
    }
}

/// Asks for the password a new backup is locked with, or the one a backup to restore was.
private struct BackupAsked: ViewModifier {
    let on: Bool
    var heard: (String) -> Void = { _ in }
    @State private var password = ""

    func body(content: Content) -> some View {
        let b = Backups.shared, making = b.asked == .make
        content.alert(making ? L("A password for the backup") : L("The backup's password"), isPresented: Binding(get: { on && b.asked != nil }, set: { if !$0 { b.asked = nil; password = "" } }), presenting: b.asked) { way in
            SecureField(Say.password, text: $password)
            Button(Say.cancel, role: .cancel) {}
            Button(way == .make ? Say.save : L("Open")) { b.go(way, password, heard: heard) }.disabled(password.isEmpty)
        } message: { way in if way == .make { Text(L("Needed to restore it. It can't be recovered.")) } }
    }
}

extension View {
    /// Picks a backup's file, then asks for its password.
    func backupRestore(isPresented: Binding<Bool>) -> some View { modifier(RestoreFrom(open: isPresented)) }
}

private struct RestoreFrom: ViewModifier {
    @Binding var open: Bool
    func body(content: Content) -> some View {
        content.onChange(of: open) { if open { open = false; FilePicker.pick([.data]) { Backups.shared.asked = .restore($0) } } }.modifier(BackupAsked(on: true) { Nori.shared.say($0, long: true) })
    }
}
