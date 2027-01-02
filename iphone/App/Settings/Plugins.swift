import SwiftUI

/// A plugin as its card has it (crates/ios/src/phone/plugins.rs).
struct Plugin: Identifiable {
    let d: [String: Any]
    init(_ d: [String: Any]) { self.d = d }
    var id: String { d["id"] as? String ?? "" }
    var name: String { d["name"] as? String ?? id }
    var about: String { d["about"] as? String ?? "" }
    var version: String { d["version"] as? String ?? "" }
    var on: Bool { d["enabled"] as? Bool ?? false }
    var stopped: String? { d["stopped"] as? String }
    var rows: [[String: Any]] { d["rows"] as? [[String: Any]] ?? [] }
    /// What it is: what it adds, and its version.
    var line: String { (kinds + [version]).joined(separator: " · ") }

    /// Why it is off though it was on, while it is.
    var stopping: String? {
        switch stopped {
        case "Crashed": L("Off: nori stopped while it ran")
        case "ThisStart": L("Off until nori starts again")
        case "Incompatible": L("This plugin was made for another version of nori.")
        default: nil
        }
    }

    /// What it adds, in words.
    var kinds: [String] {
        let words = ["provider": L("Music source"), "sound-stage": L("Sound"), "lyrics": L("Lyrics"), "automix": L("AutoMix"), "scrobbler": L("Scrobbling"), "device-control": L("Device controls"),
                     "slots": L("Adds to screens"), "deciders": L("Chooses what plays"), "preparation": L("Prepares songs"), "notification": L("Notification buttons")]
        var kinds: [String] = []
        for w in (d["points"] as? [String] ?? []).compactMap({ words[$0] }) where !kinds.contains(w) { kinds.append(w) }
        if !(d["overrides"] as? [String] ?? []).isEmpty { kinds.append(L("Changes playback values")) }
        return kinds
    }

    /// What it may do, a line each.
    var may: [String] {
        var out: [String] = []
        let has = { (k: String) in d[k] as? Bool ?? false }, points = d["points"] as? [String] ?? []
        if points.contains("provider") { out.append(L("Play music as a music source")) }
        if points.contains(where: { $0.contains("sound") || $0.contains("stage") }) { out.append(L("Change the sound")) }
        let net = d["net"] as? [String] ?? []
        if !net.isEmpty { out.append(LF("Reach %@", net.formatted(.list(type: .and)))) }
        if has("server") { out.append(L("Reach your server")) }
        if let any = d["anyHost"] as? Bool { out.append(any ? L("Reach any website") : L("Asks to reach any website")) }
        if has("lan") { out.append(L("Reach devices on your network")) }
        let words = ["PlaybackRead": L("See what plays and the queue"), "PlaybackControl": L("Control playback and the queue"), "LibraryRead": L("Search your library"),
                     "LibraryWrite": L("Change favorites and playlists"), "Subsonic": L("Use your server's API as you"), "Schedule": L("Wake now and then, never while music plays with the screen off")]
        out += (d["permissions"] as? [String] ?? []).compactMap { words[$0] }
        if (d["hooks"] as? [String] ?? []).contains("LyricLine") { out.append(L("Wake the phone at each lyric line while music plays")) }
        let commands = d["commands"] as? [String] ?? []
        if !commands.isEmpty { out.append(LF("Let other apps run: %1$@", commands.joined(separator: ", "))) }
        let changes = d["overrides"] as? [String] ?? []
        if !changes.isEmpty { out.append(LF("Change settings: %@", changes.map(SettingWords.title).formatted(.list(type: .and)))) }
        if let bytes = d["cacheBytes"] as? Int, bytes > 0 { out.append(LF("Keep up to %1$@ of cache", Size.words(bytes))) }
        if let bytes = d["assetBytes"] as? Int, bytes > 0 { out.append(LF("Download %@ of files, on Wi-Fi", Size.words(bytes))) }
        return out
    }

    /// What of it can't work on an iPhone.
    var cannot: [String] {
        [("bluetooth", L("Its Bluetooth features don’t work on an iPhone.")), ("usb", L("Its USB features don’t work on an iPhone."))].filter { d[$0.0] as? Bool == true }.map(\.1)
    }

    static func read() async -> (all: [Plugin], off: Bool) {
        let d = (try? await Ask.plugins.answer()) as? [String: Any] ?? [:]
        return ((d["cards"] as? [[String: Any]] ?? []).map(Plugin.init), d["off"] as? Bool ?? false)
    }
}

/// A plugin's mark on a tile: its icon in the page's ink, or its first letter without one.
struct PluginMark: View {
    let id: String, name: String
    var side: CGFloat = 44
    /// Shown until its icon comes, for what is no plugin yet.
    var glyph: [GlyphPart]?
    @State private var icon: UIImage?
    @State private var none = false
    @Environment(\.look) private var look
    private static let kept = NSCache<NSString, UIImage>()

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 18, style: .continuous).fill(look.veil(0.09))
            if let icon { Image(uiImage: icon).renderingMode(.template).resizable().scaledToFit().frame(width: side * 0.6, height: side * 0.6) } else if let glyph { Glyph(glyph, side / 2) } else if none {
                Text(name.prefix(1).uppercased()).font(.system(size: side * 0.42, weight: .semibold))
            }
        }
        .foregroundStyle(look.text)
        .frame(width: side, height: side)
        .accessibilityHidden(true)
        .task(id: id) {
            guard !id.isEmpty else { return icon = nil }
            if let kept = PluginMark.kept.object(forKey: id as NSString) { icon = kept; return }
            guard let text = (try? await Ask.pluginIcon(id).answer()) as? String, let data = Data(base64Encoded: text), let image = UIImage(data: data) else { return none = true }
            PluginMark.kept.setObject(image, forKey: id as NSString)
            icon = image
        }
    }
}

/// A plugin's row: its mark, its name over what it does and what it is, and what can be done with it.
private struct PluginLine<End: View>: View {
    let id: String, name: String
    var about = ""
    let line: String
    let open: () -> Void
    @ViewBuilder let end: End
    @Environment(\.look) private var look

    var body: some View {
        HStack(spacing: 12) {
            Button(action: open) {
                HStack(spacing: 12) {
                    PluginMark(id: id, name: name)
                    VStack(alignment: .leading, spacing: 0) {
                        Text(name).type(16).foregroundStyle(look.text).lineLimit(1)
                        if !about.isEmpty { Text(about).type(13).foregroundStyle(look.soft).lineLimit(2).multilineTextAlignment(.leading) }
                        Text(line).type(11, .medium, most: 16).foregroundStyle(look.soft).lineLimit(1)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(Pressed())
            end
        }
        .padding(.vertical, 12)
    }
}

/// The plugins installed, those with an update first, held and moved into the order they are asked in.
struct PluginsPage: View {
    @State private var all: [Plugin] = []
    @State private var off = false
    @State private var read = false
    @State private var offers: [[String: Any]] = []
    @State private var fetching = ""
    @State private var preview: Preview?
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    var body: some View {
        let updates = offers.filter { o in o["state"] as? String == "Update" && all.contains { $0.id == o["id"] as? String && $0.d["held"] as? Bool != true } }
        SettingsScroll {
            PushedTitle(text: SettingWords.plugins) {
                HStack(spacing: 0) {
                    if !all.isEmpty { Toggle(L("All plugins"), isOn: Binding(get: { !off }, set: { on in off = !on; Task { _ = try? await Ask.pluginAllOff(!on).answer(); await load() } })).toggleStyle(NoriToggle(bare: true)) }
                    GlyphButton(glyph: Iconoir.plus, label: L("Get plugins")) { push(.getPlugins) }
                }
            }
            if read, all.isEmpty {
                VStack(alignment: .leading, spacing: 16) {
                    Text(L("Plugins add music sources, sounds and more.")).type(13).foregroundStyle(look.soft)
                    Pill(title: L("Get plugins"), wide: true) { push(.getPlugins) }
                }
                .padding(.horizontal, Space.gutter).padding(.vertical, 12)
            }
            if !updates.isEmpty {
                Group(title: L("Updates")) {
                    ForEach(updates.indices, id: \.self) { i in
                        let o = updates[i], id = o["id"] as? String ?? "", to = (o["versions"] as? [[String: Any]])?.first?["version"] as? String ?? ""
                        PluginLine(id: id, name: o["name"] as? String ?? id, line: "\(o["installed"] as? String ?? "") → \(to)", open: { push(.plugin(id)) }) {
                            Button(fetching == id ? L("Installing…") : SettingWords.update) { fetch(o) }.type(14, .semibold, most: 20).foregroundStyle(look.text).buttonStyle(Pressed()).disabled(!fetching.isEmpty)
                        }
                        .padding(.horizontal, Space.groupInset)
                    }
                }
            }
            if !all.isEmpty {
                Group(title: L("Installed")) {
                    HoldToMove(ids: all.map(\.id), gripped: true, move: { from, to in
                        let id = all[from].id
                        all.move(fromOffsets: [from], toOffset: to > from ? to + 1 : to)
                        Task { _ = try? await Ask.pluginPlace(id, to).answer(); await load() }
                    }) { i in installed(all[i]) }
                    .opacity(off ? 0.38 : 1)
                }
            }
        }
        .task(id: Nori.shared.changes.plugins) { await load() }
        .task { offers = ((try? await Ask(name: .pluginOffers).answer()) as? [String: Any])?["offers"] as? [[String: Any]] ?? [] }
        .sheet(item: $preview, onDismiss: { Task { await load() } }) { InstallSheet(preview: $0) }
    }

    private func installed(_ p: Plugin) -> some View {
        let incompatible = p.stopped == "Incompatible"
        return PluginLine(id: p.id, name: p.name, about: incompatible ? (p.stopping ?? "") : "", line: incompatible ? p.version : (p.stopping ?? p.line), open: { push(.plugin(p.id)) }) {
            HStack(spacing: 4) {
                if all.count > 1 { RowGrip() }
                PluginSwitch(plugin: p) { await load() }.disabled(off)
            }
        }
        .padding(.horizontal, Space.groupInset)
    }

    private func load() async { (all, off) = await Plugin.read(); read = true }

    private func fetch(_ o: [String: Any]) {
        fetching = o["id"] as? String ?? ""
        Task { preview = await Preview.of(o); fetching = "" }
    }
}

/// Turns a plugin on and off, or on again after it was stopped.
struct PluginSwitch: View {
    let plugin: Plugin
    let turned: () async -> Void
    @Environment(\.look) private var look

    var body: some View {
        if plugin.stopped != nil && plugin.stopped != "Incompatible" {
            Button(L("Restart")) { turn(true) }.type(14, .semibold, most: 20).foregroundStyle(look.text).buttonStyle(Pressed()).frame(minHeight: 44)
        } else {
            Toggle(plugin.name, isOn: Binding(get: { plugin.on }, set: { turn($0) })).toggleStyle(NoriToggle(bare: true))
        }
    }

    private func turn(_ on: Bool) { Task { _ = try? await Ask.pluginTurn(plugin.id, on).answer(); await turned() } }
}

/// The repos plugins come from, with what each offers.
struct PluginReposPage: View {
    @State private var repos: [[String: Any]] = []
    @State private var offers: [String: Any]?
    @State private var adding = false
    @State private var renaming: String?
    @State private var typed = ""
    @Environment(\.look) private var look

    var body: some View {
        SettingsScroll {
            PushedTitle(text: L("Repos")) { GlyphButton(glyph: Iconoir.plus, label: L("Add repo")) { typed = ""; adding = true } }
            Group {
                ForEach(repos.indices, id: \.self) { i in
                    let url = repos[i]["url"] as? String ?? "", official = repos[i]["official"] as? Bool ?? false
                    GroupRow(title: PluginReposPage.name(repos[i]), detail: (official ? [count(url)] : [url, count(url)]).joined(separator: "\n"), action: official ? nil : { typed = PluginReposPage.name(repos[i]); renaming = url }) {
                        if !official { Button(Say.remove) { Task { _ = try? await Ask.repoRemove(url).answer(); await read() } }.type(14, .semibold, most: 20).foregroundStyle(Color.wrong).buttonStyle(Pressed()) }
                    }
                }
            }
        }
        .task { await read() }
        .sheet(isPresented: $adding, onDismiss: { Task { await read() } }) { AddRepoSheet().environment(\.look, look) }
        .alert(L("Rename"), isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } }), presenting: renaming) { url in
            TextField(Say.name, text: $typed)
            Button(Say.cancel, role: .cancel) {}
            Button(L("Save")) { Task { _ = try? await Ask.repoRename(url, typed.trimmingCharacters(in: .whitespaces)).answer(); await read() } }
        }
    }

    static func name(_ repo: [String: Any]) -> String { repo["name"] as? String ?? (repo["official"] as? Bool == true ? "nori" : repo["url"] as? String ?? "") }

    /// Why a repo could not be read or added.
    static func problem(_ why: String?) -> String { why == "NotFound" ? L("Not found") : why == "NotARepo" ? L("Not a nori repo") : L("No connection") }

    private func count(_ url: String) -> String {
        guard let offers else { return L("Asking the repos…") }
        let of = { (o: [String: Any]) in (o["repo"] as? [String: Any])?["url"] as? String == url }
        if let failed = (offers["failed"] as? [[String: Any]] ?? []).first(where: of) { return PluginReposPage.problem(failed["problem"] as? String) }
        let n = (offers["offers"] as? [[String: Any]] ?? []).filter(of).count
        return LP("plugins_repo_count", n, "%d plugin", "%d plugins")
    }

    private func read() async {
        repos = (try? await Ask(name: .repos).answer()) as? [[String: Any]] ?? []
        offers = (try? await Ask(name: .pluginOffers).answer()) as? [String: Any] ?? [:]
    }
}

/// A repo's address, asked under the warning that it isn't nori's: Add is agreeing. It stays while the repo is
/// looked for, and says why one isn't added.
private struct AddRepoSheet: View {
    @State private var typed = ""
    @State private var looking = false
    @State private var problem = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        SheetPage(title: L("Add repo")) {
            VStack(alignment: .leading, spacing: 14) {
                Text(L("This repo isn’t nori’s. Its plugins can do what their pages say. Add it only if you trust it.")).type(13).foregroundStyle(look.soft).padding(.horizontal, Space.gutter)
                Group { GroupField(title: L("Repo address"), text: $typed, hint: L("user/repo or https://…/index.json"), detail: looking ? L("Looking…") : "", wrong: problem, keyboard: .URL, done: add) }
                Pill(title: Say.add, wide: true, action: add).disabled(typed.trimmingCharacters(in: .whitespaces).isEmpty || looking).padding(.horizontal, Space.gutter)
            }
        }
        .onChange(of: typed) { problem = "" }
    }

    private func add() {
        guard !typed.trimmingCharacters(in: .whitespaces).isEmpty, !looking else { return }
        (looking, problem) = (true, "")
        Task {
            do throws(BridgeFailure) { _ = try await Ask.repoAdd(typed).answer(); dismiss() } catch { problem = PluginReposPage.problem(error.refusal) }
            looking = false
        }
    }
}

/// An install sheet's plugin, before it is installed.
struct Preview: Identifiable {
    let d: [String: Any]
    var card: Plugin { Plugin(d["card"] as? [String: Any] ?? [:]) }
    var signed: Bool { d["signed"] as? Bool ?? false }
    var id: String { card.id + card.version }

    /// What a repo's offer would install, read; nil, having said why, when it can't be.
    @MainActor static func of(_ offer: [String: Any], version: String = "") async -> Preview? {
        let repo = (offer["repo"] as? [String: Any])?["url"] as? String ?? ""
        do { return (try await Ask.pluginPreview(repo: repo, id: offer["id"] as? String ?? "", version: version).answer() as? [String: Any]).map(Preview.init) } catch {
            Nori.shared.say(Say.failure(error, during: Say.failed))
            return nil
        }
    }
}

@MainActor enum PluginFiles {
    static func preview(_ url: URL, _ show: @escaping (Preview) -> Void) {
        Task {
            do throws(BridgeFailure) { if let d = try await Ask.pluginPreview(file: url.path).answer() as? [String: Any] { show(Preview(d: d)) } } catch {
                Nori.shared.say(Say.failure(error, during: Say.failed))
            }
        }
    }

    /// A file opened with nori from another app: a plugin's package is offered for install.
    static func open(_ url: URL) {
        let mine = url.startAccessingSecurityScopedResource()
        let copy = FileManager.default.temporaryDirectory.appendingPathComponent(url.lastPathComponent)
        try? FileManager.default.removeItem(at: copy)
        try? FileManager.default.copyItem(at: url, to: copy)
        if mine { url.stopAccessingSecurityScopedResource() }
        preview(copy) { p in
            let sheet = UIHostingController(rootView: InstallSheet(preview: p))
            UIApplication.shared.top?.present(sheet, animated: true)
        }
    }
}

/// What a plugin is and may do, before Install.
struct InstallSheet: View {
    let preview: Preview
    var done: () -> Void = {}
    @State private var repos: [[String: Any]] = []
    @State private var busy = false
    @State private var asking = false
    @State private var failure = ""
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let p = preview.card, look = Theme.shared.look
        SheetPage(title: p.name, detail: ([LF("Version %@", p.version)] + p.kinds + from.map(\.isolatedName) + (preview.signed ? [] : [L("Unsigned")])).joined(separator: " · ")) {
            VStack(alignment: .leading, spacing: 14) {
                if !p.about.isEmpty { Text(p.about).type(15) }
                if !p.may.isEmpty {
                    Text(L("What it may do")).type(13, .semibold).foregroundStyle(look.soft)
                    ForEach(p.may, id: \.self) { line in HStack(alignment: .top, spacing: 10) { Glyph(Iconoir.check, 17).foregroundStyle(look.soft).padding(.top, 2); Text(line).type(15) } }
                }
                ForEach(p.cannot, id: \.self) { line in HStack(alignment: .top, spacing: 10) { Glyph(Iconoir.warningCircle, 17).padding(.top, 2); Text(line).type(15) } }
                if !failure.isEmpty { Text(failure).type(14).foregroundStyle(Color.wrong) }
                Pill(title: busy ? L("Installing…") : L("Install"), wide: true) { if p.d["anyHost"] is Bool { asking = true } else { install() } }.disabled(busy)
            }
            .padding(.horizontal, Space.gutter)
        }
        .task { repos = (try? await Ask(name: .repos).answer()) as? [[String: Any]] ?? [] }
        .wearing(look)
        .environment(\.look, look)
        .asksAnyHost(p.name, isPresented: $asking, allow: install)
    }

    /// The repo it comes from, by its name.
    private var from: [String] { (preview.d["repo"] as? String).map { url in [repos.first { $0["url"] as? String == url }.map(PluginReposPage.name) ?? url] } ?? [] }

    private func install() {
        busy = true
        Task {
            do throws(BridgeFailure) { _ = try await Ask(name: .pluginInstall).answer(); Haptics.done(); dismiss(); done() } catch { failure = Say.failure(error, during: Say.failed) }
            busy = false
        }
    }
}

extension View {
    /// Asks whether plugin `name` may reach any website.
    fileprivate func asksAnyHost(_ name: String, isPresented: Binding<Bool>, allow: @escaping () -> Void) -> some View {
        alert(LF("Let %1$@ reach any website?", name.isolatedName), isPresented: isPresented) {
            Button(Say.cancel, role: .cancel) {}
            Button(L("Allow"), action: allow)
        } message: { Text(L("It can send what it sees to any site, not only those it names.")) }
    }
}

/// What the repos offer, a page for each kind, searched; the title holds the repos and installing from a file.
struct GetPluginsPage: View {
    @State private var offers: [[String: Any]] = []
    @State private var categories: [String] = []
    @State private var failed: [[String: Any]] = []
    @State private var repos: [[String: Any]] = []
    @State private var repo = ""
    @State private var category = ""
    @State private var query = ""
    @State private var read = false
    @State private var fetching = ""
    @State private var preview: Preview?
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    var body: some View {
        let words = ["Service": L("Services"), "Device": Say.devices, "Playback": L("Playback"), "Other": Say.more]
        let found = offers.filter { o in repo.isEmpty || (o["repo"] as? [String: Any])?["url"] as? String == repo }.filter { o in query.isEmpty || ["name", "about"].contains { (o[$0] as? String ?? "").localizedStandardContains(query) } }
        let kinds = categories.filter { c in found.contains { $0["category"] as? String == c } }, now = kinds.contains(category) ? category : kinds.first ?? ""
        VStack(alignment: .leading, spacing: 0) {
            PushedTitle(text: L("Get plugins")) {
                HStack(spacing: 0) {
                    GlyphButton(glyph: Iconoir.folderPlus, label: L("Install from file")) { FilePicker.pick([.data]) { PluginFiles.preview($0) { preview = $0 } } }
                    GlyphButton(glyph: Iconoir.server, label: L("Repos")) { push(.pluginRepos) }
                }
            }
            Field(hint: L("Search plugins"), text: $query, glyph: Iconoir.search).padding(.horizontal, Space.gutter).padding(.vertical, 8)
            if repos.count > 1 { Strip(all: [""] + repos.map { $0["url"] as? String ?? "" }, now: repo, words: { url in repos.first { $0["url"] as? String == url }.map(PluginReposPage.name) ?? Say.searchAll }) { r in withAnimation(Theme.shared.fade) { repo = r } } }
            if !failed.isEmpty { ForEach(failed.indices, id: \.self) { i in Text("\(PluginReposPage.name(failed[i]["repo"] as? [String: Any] ?? [:]).isolatedName) · \(PluginReposPage.problem(failed[i]["problem"] as? String))").type(13).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.vertical, 4) } }
            if kinds.count > 1 { Strip(all: kinds, now: now, words: { words[$0] ?? $0 }) { c in withAnimation(Theme.shared.turn) { category = c } }.padding(.vertical, 5) }
            ScrollView(.horizontal, showsIndicators: false) {
                LazyHStack(alignment: .top, spacing: 0) {
                    ForEach(kinds.isEmpty ? [""] : kinds, id: \.self) { kind in
                        ScrollView { VStack(alignment: .leading, spacing: 0) { list(found.filter { $0["category"] as? String == kind }) }.padding(.bottom, Space.section) }
                            .scrollDismissesKeyboard(.interactively).containerRelativeFrame(.horizontal)
                    }
                }
                .scrollTargetLayout()
            }
            .scrollTargetBehavior(.paging)
            .scrollPosition(id: Binding(get: { now }, set: { if let k = $0, !k.isEmpty { category = k } }))
            .scrollDisabled(kinds.count < 2)
        }
        .background(look.paper.ignoresSafeArea())
        .modifier(UnderClock())
        .wearing(look)
        .toolbar(.hidden, for: .navigationBar)
        .preference(key: PaperKey.self, value: look)
        .task(id: Nori.shared.changes.plugins) { await load() }
        .sheet(item: $preview, onDismiss: { Task { await load() } }) { InstallSheet(preview: $0) }
    }

    @ViewBuilder private func list(_ shown: [[String: Any]]) -> some View {
            if shown.isEmpty { Text(read ? L("No plugins found") : L("Asking the repos…")).type(13).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.vertical, 16) }
            ForEach(shown.indices, id: \.self) { i in
                let o = shown[i], id = o["id"] as? String ?? "", state = o["state"] as? String ?? "", version = (o["versions"] as? [[String: Any]])?.first?["version"] as? String ?? ""
                VStack(spacing: 0) {
                    PluginLine(id: id, name: o["name"] as? String ?? id, about: o["about"] as? String ?? "", line: "\(version) · \(PluginReposPage.name(o["repo"] as? [String: Any] ?? [:]).isolatedName)",
                               open: { push(.plugin(id)) }) {
                        if state == "Installed" { Text(L("Installed")).type(13).foregroundStyle(look.soft) } else {
                            Button(fetching == id ? L("Installing…") : state == "Update" ? SettingWords.update : L("Install")) { fetch(o) }.type(14, .semibold, most: 20).foregroundStyle(look.text).buttonStyle(Pressed()).disabled(!fetching.isEmpty)
                        }
                    }
                    .padding(.horizontal, Space.gutter)
                    Hairline().padding(.leading, Space.gutter + 56).padding(.trailing, Space.gutter)
                }
            }
    }

    private func load() async {
        let d = (try? await Ask(name: .pluginOffers).answer()) as? [String: Any] ?? [:]
        repos = (try? await Ask(name: .repos).answer()) as? [[String: Any]] ?? []
        (offers, categories, failed, read) = (d["offers"] as? [[String: Any]] ?? [], d["categories"] as? [String] ?? [], d["failed"] as? [[String: Any]] ?? [], true)
    }

    private func fetch(_ o: [String: Any]) {
        fetching = o["id"] as? String ?? ""
        Task { preview = await Preview.of(o); fetching = "" }
    }
}

/// A plugin's page, installed or only offered by a repo: what it is, the way to install or update it, its rows, its
/// readme, what it may do and the versions its repo offers; or a page of its rows (`sub`).
struct PluginPage: View {
    let id: String
    let sub: String?
    @State private var plugin: Plugin?
    @State private var offer: [String: Any]?
    @State private var repos: [[String: Any]] = []
    @State private var readme: [[String: Any]] = []
    @State private var preview: Preview?
    @State private var fetching = false
    @State private var asking = false
    @State private var assets: [[String: Any]] = []
    @Environment(\.push) private var push
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    private var versions: [[String: Any]] { offer?["versions"] as? [[String: Any]] ?? [] }
    private var newest: String? { versions.first?["version"] as? String }

    var body: some View {
        SettingsScroll {
            if let sub {
                PushedTitle(plugin?.rows.first { $0["id"] as? String == sub }?["label"] as? String ?? plugin?.name ?? "")
                if let p = plugin { PluginRows(plugin: id, rows: p.rows.filter { $0["page"] as? String == sub }) { Task { await read() } } }
            } else if plugin != nil || offer != nil { whole } else { PushedTitle("") }
        }
        .task(id: Nori.shared.changes.plugins) { await read() }
        // What it changes in the sound is heard at once.
        .onAppear { nori_ios_sound_page(3, 1) }
        .onDisappear { nori_ios_sound_page(3, 0) }
        .task {
            guard sub == nil else { return }
            repos = (try? await Ask(name: .repos).answer()) as? [[String: Any]] ?? []
            await look()
            readme = (try? await Ask.pluginReadme(id).answer()) as? [[String: Any]] ?? []
        }
        .sheet(item: $preview, onDismiss: { Task { await read(); await look() } }) { InstallSheet(preview: $0) }
    }

    @ViewBuilder private var whole: some View {
        let p = plugin, name = p?.name ?? offer?["name"] as? String ?? id
        HStack(spacing: 14) {
            PluginMark(id: id, name: name, side: 64)
            VStack(alignment: .leading, spacing: 0) {
                Text(name).type(24, .bold, .title, most: 34, leading: 1.33).tracking(-0.2).lineLimit(2).accessibilityAddTraits(.isHeader)
                Text(standing).type(13).foregroundStyle(look.soft)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if let p {
                PluginSwitch(plugin: p) { await read() }
                Menu { Button(Say.remove, role: .destructive) { remove(p) } } label: { Glyph(Iconoir.moreHoriz, 20).foregroundStyle(look.soft).frame(width: 40, height: 44).contentShape(Rectangle()) }.accessibilityLabel(Say.more)
            }
        }
        .foregroundStyle(look.text)
        .padding(.leading, Space.gutter).padding(.trailing, p == nil ? Space.gutter : Space.tight).padding(.top, 16)
        VStack(alignment: .leading, spacing: 12) {
            if let about = [p?.about, offer?["about"] as? String].compactMap({ $0 }).first(where: { !$0.isEmpty }) { Text(about).type(15).foregroundStyle(look.text) }
            if let said = Nori.shared.pluginNotice, said.plugin == id { Text(said.words).type(13).foregroundStyle(said.problem ? Color.wrong : look.soft) }
            if p == nil, let newest { Pill(title: fetching ? L("Installing…") : L("Install"), wide: true) { fetch(newest) }.disabled(fetching) }
            if p != nil, offer?["state"] as? String == "Update", let newest { Pill(title: fetching ? L("Installing…") : LF("Update to %1$@", newest), wide: true) { fetch(newest) }.disabled(fetching) }
        }
        .padding(.horizontal, Space.gutter).padding(.vertical, 10)
        if let p {
            if p.d["anyHost"] as? Bool == false { Group { GroupRow(L("Allow any website"), glyph: Iconoir.globe, arrow: true) { asking = true } }.asksAnyHost(p.name, isPresented: $asking) { Task { _ = try? await Ask.pluginAllowAnyHost(id).answer(); await read() } } }
            PluginRows(plugin: id, rows: p.rows.filter { $0["page"] as? String == nil }) { Task { await read() } }
            if !assets.isEmpty {
                Group {
                    ForEach(assets.indices, id: \.self) { GroupRow(asset(assets[$0])) }
                    if assets.contains(where: { $0["state"] as? String == "waiting" }) { GroupRow(L("Download on mobile data")) { Task { _ = try? await Ask(name: .pluginMobileAssets, fields: ["id": .text(id)]).answer(); await read() } } }
                }
                .padding(.top, Space.section)
            }
        }
        if !readme.isEmpty { Readme(blocks: readme).transition(.opacity) }
        if let p, !(p.may + p.cannot).isEmpty {
            Group(title: L("What it may do")) { ForEach(p.may + p.cannot, id: \.self) { Text($0).type(15).foregroundStyle(look.text).padding(.horizontal, Space.groupInset).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading) } }
        }
        if offer != nil || p?.d["repo"] is String {
            let now = p?.version ?? newest
            Group(title: L("Versions")) {
                if let p, p.d["repo"] is String { SwitchRow(title: L("Keep this version"), on: p.d["held"] as? Bool ?? false) { on in Task { _ = try? await Ask.pluginHold(id, on).answer(); await read() } } }
                ForEach(versions.indices, id: \.self) { i in
                    let v = versions[i]["version"] as? String ?? ""
                    GroupRow(title: v, value: versions[i]["released"] as? String) {
                        if v != now { Button(L("Install")) { fetch(v) }.type(14, .semibold, most: 20).foregroundStyle(look.text).buttonStyle(Pressed()).disabled(fetching).padding(.leading, 12) }
                    }
                }
                if let source = (offer?["source"] as? String).flatMap(URL.init(string:)) { GroupRow(L("Source"), value: source.host, arrow: true) { UIApplication.shared.open(source) } }
            }
        }
    }

    /// Its version, what it adds and where it came from; or why it is off.
    private var standing: String {
        let from = plugin?.d["repo"] as? String ?? (plugin == nil ? (offer?["repo"] as? [String: Any])?["url"] as? String : nil)
        let called = from.map { url in repos.first { $0["url"] as? String == url }.map(PluginReposPage.name) ?? url }
        let parts = [plugin?.stopping, plugin?.version ?? newest] + (plugin?.kinds ?? []) + [called, plugin != nil && from == nil ? L("Installed from a file") : nil]
        return parts.compactMap { $0 }.map(\.isolatedName).joined(separator: " · ")
    }

    private func read() async {
        let now = await Plugin.read().all.first { $0.id == id }
        withAnimation(plugin == nil ? nil : Theme.shared.fade) { plugin = now }
        assets = (try? await Ask(name: .pluginAssets, fields: ["id": .text(id)]).answer()) as? [[String: Any]] ?? []
    }

    /// A file of its and where it stands.
    private func asset(_ a: [String: Any]) -> String {
        let name = a["name"] as? String ?? ""
        switch a["state"] as? String {
        case "waiting": return LF("%1$@ · waiting for Wi-Fi", name.isolatedName)
        case "fetching": return LF("%1$@ · downloading, %2$lld%%", name.isolatedName, a["share"] as? Int ?? 0)
        case "ready": return LF("%1$@ · downloaded", name.isolatedName)
        case "failed": return LF("%1$@ · couldn’t download", name.isolatedName)
        default: return LF("%1$@ · %2$@, not downloaded", name.isolatedName, Size.words(a["size"] as? Int ?? 0))
        }
    }

    private func look() async {
        let all = ((try? await Ask(name: .pluginOffers).answer()) as? [String: Any])?["offers"] as? [[String: Any]] ?? []
        offer = all.first { $0["id"] as? String == id }
    }

    private func fetch(_ version: String) {
        guard let offer else { return }
        fetching = true
        Task { preview = await Preview.of(offer, version: version); fetching = false }
    }

    private func remove(_ p: Plugin) {
        Nori.shared.question = Question(title: LF("Remove %@?", p.name.isolatedName), text: L("Its own settings go with it."), yes: Say.remove, no: Say.cancel, destructive: true) {
            Task { _ = try? await Ask.pluginUninstall(id).answer(); dismiss() }
        }
    }
}

/// A plugin's rows in groups, each under the section row before it; with a `title`, on a page that isn't the
/// plugin's own, every label starts with it.
struct PluginRows: View {
    let plugin: String
    let rows: [[String: Any]]
    var title: String?
    var flat = false
    let reload: () -> Void

    var body: some View {
        ForEach(groups, id: \.0) { _, title, part in
            let content = ForEach(part.indices, id: \.self) { PluginRowView(plugin: plugin, row: part[$0], reload: reload) }
            if flat { content } else { Group(title: title) { content } }
        }
    }

    private var groups: [(Int, String?, [[String: Any]])] {
        var out: [(Int, String?, [[String: Any]])] = [(0, title, [])]
        for r in rows {
            if r["kind"] as? String == "Section" {
                let label = r["label"] as? String ?? ""
                out.append((out.count, title.map { "\($0.isolatedName) · \(label.isolatedName)" } ?? label, []))
            } else { out[out.count - 1].2.append(r) }
        }
        return out.filter { !$0.2.isEmpty }
    }
}

/// A plugin's readme under its label.
private struct Readme: View {
    let blocks: [[String: Any]]
    @Environment(\.look) private var look
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            GroupLabel(text: L("About"))
            VStack(alignment: .leading, spacing: 8) {
                ForEach(blocks.indices, id: \.self) { i in
                    let text = blocks[i]["text"] as? String ?? ""
                    switch blocks[i]["kind"] as? String {
                    case "heading": Text(text).type((blocks[i]["level"] as? Int ?? 2) <= 2 ? 16 : 14, .semibold).padding(.top, 6)
                    case "item": HStack(alignment: .top, spacing: 8) { Text("•"); Text(text) }.type(15)
                    case "code": ScrollView(.horizontal, showsIndicators: false) { Text(text).font(.system(.footnote, design: .monospaced)).padding(10) }.background(look.veil(0.06), in: RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
                    default: Text(text).type(15)
                    }
                }
            }
            .foregroundStyle(look.text)
            .padding(.horizontal, Space.gutter)
        }
    }
}

/// One row of a plugin's page, by its kind.
private struct PluginRowView: View {
    let plugin: String
    let row: [String: Any]
    let reload: () -> Void
    @State private var typed: String?
    @State private var level: Double?
    @State private var picking = false
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    private var id: String { row["id"] as? String ?? "" }
    private var label: String { row["label"] as? String ?? "" }
    private var hint: String? { row["hint"] as? String }
    private var glyph: [GlyphPart]? { (row["glyph"] as? String).map(Glyph.plugin) }
    private var value: [String: Any] { row["value"] as? [String: Any] ?? [:] }
    private var options: [String] { row["options"] as? [String] ?? [] }
    private func number(_ k: String, _ other: Double) -> Double { (row[k] as? NSNumber)?.doubleValue ?? other }

    var body: some View {
        let off = row["enabled"] as? Bool == false
        // Rows and switches dim themselves; the rest is dimmed here.
        content.disabled(off).opacity(off && ["Segments", "Flags", "Level", "Text", "Secret", "Note", "Meter"].contains(row["kind"] as? String ?? "") ? 0.38 : 1)
    }

    @ViewBuilder private var content: some View {
        switch row["kind"] as? String {
        case "Switch": SwitchRow(title: label, detail: hint, on: value["switch"] as? Bool ?? false) { set(["switch": .bool($0)]) }
        case "Choice":
            let now = value["choice"] as? Int
            // A long list is searched.
            if options.count >= 10 {
                GroupRow(label, detail: now.flatMap { options[safe: $0] }, glyph: glyph, arrow: true) { picking = true }
                    .sheet(isPresented: $picking) { PluginChoice(title: label, hint: hint, options: options, now: now) { set(["choice": .int($0)]) }.environment(\.look, look) }
            } else {
                Menu { ForEach(options.indices, id: \.self) { i in Button { set(["choice": .int(i)]) } label: { if i == now { Label(options[i], systemImage: "checkmark") } else { Text(options[i]) } } } } label: {
                    GroupRow(label, detail: hint, value: now.flatMap { options[safe: $0] }, glyph: glyph, arrow: true).contentShape(Rectangle())
                }
            }
        case "Segments": chips(many: false) { value["choice"] as? Int == $0 } pick: { set(["choice": .int($0)]) }
        case "Flags":
            let on = (value["flags"] as? NSNumber)?.uint64Value ?? 0
            chips(many: true) { on & (1 << UInt64($0)) != 0 } pick: { i in Task { _ = try? await Ask.pluginFlag(plugin, id, i).answer(); reload() } }
        case "Level":
            let now = level ?? (value["level"] as? NSNumber)?.doubleValue ?? number("min", 0)
            VStack(alignment: .leading, spacing: 2) {
                Text("\(label.isolatedName) · \(shown(now))").type(13)
                if let hint { Text(hint).type(13).foregroundStyle(look.soft) }
                NoriSlider(value: now, range: number("min", 0)...max(number("max", 1), number("min", 0) + 0.001), step: max(0.0001, number("step", 0.01))) { level = $0 } ended: { if let level { set(["level": .real(level)]) } }.accessibilityLabel(label)
            }
            .padding(.horizontal, Space.groupInset).padding(.top, 10)
        case "Meter":
            let now = (value["level"] as? NSNumber)?.doubleValue, low = number("min", 0), high = number("max", 1)
            VStack(spacing: 0) {
                GroupRow(label, detail: hint, value: now.map(shown), glyph: glyph)
                if let now { WorkBar(share: min(1, max(0, (now - low) / max(0.0001, high - low)))).padding(.leading, glyph != nil ? Space.groupInset * 2 + 20 : Space.groupInset).padding(.trailing, Space.groupInset).padding(.bottom, 12) }
            }
        case "Text", "Secret":
            let kept = value["text"] as? String ?? "", text = Binding(get: { typed ?? kept }, set: { typed = $0 }), save = { if let typed, typed != kept { set(["text": .text(typed)]) } }
            VStack(alignment: .leading, spacing: 2) {
                Text(label).type(13).foregroundStyle(look.soft)
                SwiftUI.Group {
                    let hole = Text(L("Not set")).foregroundStyle(look.soft.opacity(0.6))
                    if row["kind"] as? String == "Secret" { SecureField("", text: text, prompt: hole) } else { TextField("", text: text, prompt: hole) }
                }
                .type(16).textInputAutocapitalization(.never).autocorrectionDisabled().submitLabel(.done).onSubmit(save).accessibilityLabel(label).frame(minHeight: 24)
                if let hint { Text(hint).type(13).foregroundStyle(look.soft) }
                if let typed, typed != kept { Button(L("Save"), action: save).type(14, .semibold, most: 20).foregroundStyle(look.text).buttonStyle(Pressed()).frame(minHeight: 40) }
            }
            .padding(.horizontal, Space.groupInset).padding(.vertical, 10)
        case "Action": GroupRow(label, detail: hint, glyph: glyph) { Ask.pluginAct(plugin, id).go() }
        case "Status": GroupRow(label, detail: hint, value: value["text"] as? String, glyph: glyph)
        case "Note": Text(label).type(13).foregroundStyle(look.soft).padding(.horizontal, Space.groupInset).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading)
        case "Link":
            let url = (row["url"] as? String).flatMap(URL.init(string:))
            GroupRow(label, detail: hint, value: url?.host, glyph: glyph, arrow: true) { if let url { UIApplication.shared.open(url) } }
        case "Page": GroupRow(label, detail: hint, glyph: glyph, arrow: true) { push(.pluginPage(plugin, id)) }
        default: EmptyView()
        }
    }

    private func shown(_ v: Double) -> String { String(format: "%.\(row["decimals"] as? Int ?? 0)f", v) + ((row["unit"] as? String).map { " " + $0 } ?? "") }

    private func chips(many: Bool, _ on: @escaping (Int) -> Bool, pick: @escaping (Int) -> Void) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(label).type(16)
            if let hint { Text(hint).type(13).foregroundStyle(look.soft) }
            Choices(all: Array(options.indices), words: { options[$0] }, on: on, many: many, pick: pick).padding(.top, 10)
        }
        .padding(.horizontal, Space.groupInset).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
    }

    private func set(_ v: [String: Input]) { Task { _ = try? await Ask.pluginSet(plugin, id, v).answer(); (level, typed) = (nil, nil); reload() } }
}

/// A long list of a row's options, searched.
private struct PluginChoice: View {
    let title: String, hint: String?, options: [String], now: Int?
    let pick: (Int) -> Void
    @State private var query = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let words = query.trimmingCharacters(in: .whitespaces), shown = options.indices.filter { words.isEmpty || options[$0].localizedStandardContains(words) }
        SheetPage(title: title) {
            if let hint { Text(hint).type(13).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.bottom, 10) }
            Field(hint: L("Filter values"), text: $query, glyph: Iconoir.search).padding(.horizontal, Space.gutter).padding(.bottom, 8)
            Group {
                if shown.isEmpty { GroupRow(Say.nothingMatches) }
                ForEach(shown, id: \.self) { i in SheetRow(title: options[i], checked: i == now) { pick(i); dismiss() } }
            }
        }
    }
}
