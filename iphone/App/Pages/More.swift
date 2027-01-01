import SwiftUI

/// What this phone played, newest first.
struct HistoryPage: View {
    @State private var page = PageModel(PageRef(kind: NORI_PAGE_HISTORY))
    @Environment(\.push) private var push
    var body: some View {
        PageView(page: page, emptyTitle: L("Nothing played yet, or listening history is off in Settings, under Library and lists."), emptyMark: Iconoir.clockRotateRight) {
            PushedTitle(Say.history)
        } lead: {
            HStack(spacing: 24) {
                Button(L("Listening stats")) { push(.stats) }
                Button(L("Clear history")) {
                    Nori.shared.question = Question(title: L("Clear the history?"), yes: Say.clear, no: Say.cancel, destructive: true) { _ = nori_ios_history_clear(); page.reload() }
                }
                .disabled(page.sections.isEmpty)
            }
            .type(14, .semibold, most: 20).buttonStyle(Pressed()).frame(minHeight: 44).padding(.horizontal, Space.gutter)
        }
    }
}

/// The smart playlists: one's own to edit or delete, then the ready made ones, each to copy.
struct SmartsPage: View {
    let page: PageModel
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    var body: some View {
        let all = page.sections.flatMap(\.items), own = all.filter { !$0.title.isEmpty }, made = all.filter(\.title.isEmpty)
        SettingsScroll {
            PushedTitle(L("Smart"))
            ActionRow(L("New smart playlist"), glyph: Iconoir.plus) { push(.smartEditor("")) }
            ForEach(own) { p in
                line(p, p.title) {
                    word(L("Edit")) { push(.smartEditor(p.id)) }
                    GlyphButton(glyph: Iconoir.xmark, label: Say.deleteNamed(p.title), size: 18, side: 40, quiet: true) { delete(p) }
                }
            }
            SectionTitle(text: L("Ready made"))
            ForEach(made) { p in line(p, Say.smart(p.count)) { word(L("Copy")) { push(.smartEditor(p.id)) }.padding(.trailing, 12) } }
            Text(L("Matched against the synced library: sync it in Settings so every song can be found.")).type(13).foregroundStyle(look.soft).padding(16)
        }
        .onAppear { page.reload() }
    }

    private func line(_ p: Item, _ name: String, @ViewBuilder _ end: () -> some View) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                Button { if let r = Route(p) { push(r) } } label: { Text(name).type(16).foregroundStyle(look.text).lineLimit(1).frame(maxWidth: .infinity, minHeight: 56, alignment: .leading).contentShape(Rectangle()) }.buttonStyle(Pressed())
                end()
            }
            .padding(.leading, Space.gutter).padding(.trailing, 8)
            Hairline().padding(.horizontal, Space.gutter)
        }
    }

    private func word(_ words: String, _ run: @escaping () -> Void) -> some View {
        Button(action: run) { Text(words).type(14, .semibold, most: 20).foregroundStyle(look.text).frame(minHeight: 44).padding(.horizontal, 6).contentShape(Rectangle()) }.buttonStyle(Pressed())
    }

    private func delete(_ p: Item) {
        Nori.shared.question = .deleting(p.title) {
            Task { _ = try? await Ask.smartDelete(p.id).answer(); page.reload() }
        }
    }
}

/// The listening stats: the plays, the numbers under them, the shape of a day, and the top lists.
struct StatsPage: View {
    @State private var page = PageModel(PageRef(kind: NORI_PAGE_STATS))
    /// How the server account's plays stood when first asked for.
    @State private var server: String?
    @Environment(\.look) private var look

    var body: some View {
        let d = page.raw, periods = d["periods"] as? [String] ?? [], sources = d["sources"] as? [String] ?? []
        let period = d["period"] as? String ?? "", source = d["source"] as? String ?? "", fromServer = source == "ServerAccount"
        SettingsScroll {
            PushedTitle(text: Say.statsTitle) {
                Menu { ForEach(sources, id: \.self) { s in Button { read(period, s) } label: { if s == source { Label(Say.statsChoice(s), systemImage: "checkmark") } else { Text(Say.statsChoice(s)) } } } } label: {
                    HStack(spacing: 2) { Text(Say.statsChoice(source)).type(16); Glyph(Iconoir.navArrowDown, 16).foregroundStyle(look.soft) }.foregroundStyle(look.text).padding(8)
                }
                .opacity(source.isEmpty ? 0 : 1)
            }
            if let f = page.failure { Empty(title: f.title, detail: f.detail, step: Say.tryAgain) { page.reload() } } else if !d.isEmpty {
                if d["dated"] as? Bool != false {
                    HStack(spacing: 0) {
                        ForEach(periods, id: \.self) { p in
                            let on = p == period
                            Button { read(p, source) } label: {
                                Text(Say.statsChoice(p)).type(14, .semibold, most: 20).lineLimit(1).minimumScaleFactor(0.7).foregroundStyle(on ? look.text : look.soft)
                                    .animation(Theme.shared.fade, value: on).underlined(as: p)
                                    .padding(.horizontal, 4).frame(minHeight: 46)
                            }
                            .buttonStyle(Quiet()).accessibilityAddTraits(on ? .isSelected : [])
                            if p != periods.last { Spacer(minLength: 0) }
                        }
                    }
                    .padding(.horizontal, Space.gutter)
                    .travellingLine(under: period)
                }
                let warns = fromServer && server != nil && server != "Current"
                if warns { serverNote }
                let tiles = (d["tiles"] as? [[String: Any]] ?? []).map { (kind: $0["k"] as? String ?? "", n: $0["n"] as? Int ?? 0) }
                let music = tiles.filter { ["Songs", "Artists", "Albums"].contains($0.kind) }, activity = tiles.filter { !["Songs", "Artists", "Albums"].contains($0.kind) }
                let covers = NSOrderedSet(array: (d["songs"] as? [[String: Any]] ?? []).compactMap { $0["c"] as? String }.filter { !$0.isEmpty }).array.compactMap { $0 as? String }.prefix(3)
                HStack(spacing: Space.row) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(LP("stats_plays", d["plays"] as? Int ?? 0, "%d play", "%d plays")).type(28, .bold, .inter, most: 42).tracking(-0.7).lineLimit(2).minimumScaleFactor(0.7).contentTransition(.numericText())
                        let time = Say.statsDuration(d["ms"] as? Int ?? 0, estimated: fromServer)
                        if !time.isEmpty { Text(LF("%1$@ listened", time)).type(15) }
                        ForEach(music, id: \.kind) { t in Text(StatsPage.count(t.kind, t.n)).type(16).foregroundStyle(look.soft) }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    if !covers.isEmpty { TopCovers(covers: Array(covers)).frame(maxWidth: 172) }
                }
                .padding(.horizontal, Space.gutter).padding(.vertical, Space.section)
                .accessibilityElement(children: .combine)
                Hairline().padding(.horizontal, Space.gutter)
                Rankings(data: d, list: page.list, fromServer: fromServer)
                if let hour = d["hour"] as? Int {
                    SectionTitle(text: L("When you listen"))
                    if let day = d["weekday"] as? Int, let name = StatsPage.days[safe: day] {
                        Text(LF("Most plays on %1$@", name)).type(15).foregroundStyle(look.soft).padding(.horizontal, Space.gutter)
                    }
                    Hours(shares: (d["hours"] as? [NSNumber] ?? []).map(\.doubleValue), peak: hour)
                        .padding(.horizontal, Space.gutter).padding(.top, Space.tight)
                        .accessibilityElement(children: .ignore).accessibilityLabel(LF("Most around %lld:00", hour))
                    Text(activity.map { StatsPage.count($0.kind, $0.n) }.joined(separator: "  ·  ")).type(14).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.top, Space.tight)
                }
                if fromServer, !warns { serverNote }
            } else { Sketch(kind: NORI_PAGE_STATS) }
        }
        .onAppear { if !page.answered { page.reload() } }
        .readsAgain(page)
        .onChange(of: page.raw["server"] as? String) { if let s = page.raw["server"] as? String { server = s } }
        .onChange(of: Nori.shared.changes.opened) { server = nil; page.arg = ""; page.reload() }
    }

    private var serverNote: some View { Text(Say.statsServerNote(server)).type(13).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.top, Space.row) }

    private static var days: [String] { [L("Mondays"), L("Tuesdays"), L("Wednesdays"), L("Thursdays"), L("Fridays"), L("Saturdays"), L("Sundays")] }

    /// A number of the stats with what it counts, "42 songs", "1 active day".
    private static func count(_ kind: String, _ n: Int) -> String {
        switch kind {
        case "Songs": return Say.songs(n)
        case "Artists": return LP("stat_artists", n, "%d artist", "%d artists")
        case "Albums": return Say.albums(n)
        case "Skips": return LP("stat_skips", n, "%d skip", "%d skips")
        case "ActiveDays": return LP("stat_active_days", n, "%d active day", "%d active days")
        default: return LP("stat_day_streak", n, "%d-day streak", "%d-day streak")
        }
    }

    private func read(_ period: String, _ source: String) {
        page.arg = "\(period)\n\(source)\n\(source == "ServerAccount" && server == nil ? 1 : 0)"
        page.reload()
    }
}

/// One ranking at a time. Only offer the categories this source can identify.
private struct Rankings: View {
    let data: [String: Any]
    let list: UInt64
    let fromServer: Bool
    @Environment(\.push) private var push
    @Environment(\.look) private var look
    @State private var selected = "songs"
    @State private var expanded = false

    var body: some View {
        let kinds = ["songs", "artists", "albums", "genres"].filter { (data[$0] as? [[String: Any]])?.isEmpty == false }
        if let first = kinds.first {
            let kind = kinds.contains(selected) ? selected : first
            let rows = data[kind] as? [[String: Any]] ?? []
            let pictured = (kind == "songs" || kind == "albums") && rows.contains { !($0["c"] as? String ?? "").isEmpty }
            VStack(alignment: .leading, spacing: 0) {
                Strip(all: kinds, now: kind, words: Say.shelf) { next in
                    selected = next
                    expanded = false
                }
                .padding(.vertical, Space.tight)
                ForEach(rows.indices.prefix(expanded ? rows.count : 5), id: \.self) { i in
                    let row = rows[i], item = Item(row)
                    let subtitle = kind == "artists" ? Say.statsDuration(row["ms"] as? Int ?? 0, estimated: fromServer) : item.subtitle
                    let label = line(item, rank: i + 1, subtitle: subtitle, pictured: pictured)
                    if item.kind == "song", !item.id.isEmpty, list != 0 {
                        Button {
                            if nori_ios_play_ranked_song(list, UInt32(item.index)) == 1 { Nori.shared.playerOpen = true }
                        } label: { label }.buttonStyle(Pressed())
                    } else if !item.id.isEmpty, let route = Route(item) {
                        Button { push(route) } label: { label }.buttonStyle(Pressed())
                    } else {
                        label
                    }
                }
                if rows.count > 5 {
                    Button { expanded.toggle() } label: {
                        Text(expanded ? L("Show less") : L("Show all")).type(14, .semibold, most: 20)
                            .padding(.horizontal, Space.gutter).frame(minHeight: 44).contentShape(Rectangle())
                    }
                    .buttonStyle(Pressed())
                }
            }
            .onChange(of: data["period"] as? String) { expanded = false }
            .onChange(of: fromServer) { expanded = false }
        }
    }

    private func line(_ item: Item, rank: Int, subtitle: String, pictured: Bool) -> some View {
        HStack(spacing: 0) {
            Text("\(rank)").type(15, .regular, .digits, most: 20).foregroundStyle(look.soft).frame(width: 28, alignment: .leading)
            if pictured { Cover(id: item.cover, side: 44).opens(item, radius: Radius.cover).padding(.trailing, Space.row) }
            VStack(alignment: .leading, spacing: 2) {
                Text(item.title).type(16).lineLimit(1)
                if !subtitle.isEmpty { Text(subtitle).type(13).foregroundStyle(look.soft).lineLimit(1) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text("\(item.count)").type(15, .regular, .digits).foregroundStyle(look.soft).padding(.leading, Space.row)
                .accessibilityLabel(LP("stats_plays", item.count, "%d play", "%d plays"))
        }
        .frame(minHeight: pictured ? 60 : 48)
        .padding(.horizontal, Space.gutter)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}

/// The most played sleeves, the first in front, an edge of page between them.
private struct TopCovers: View {
    let covers: [String]
    @Environment(\.look) private var look
    var body: some View {
        GeometryReader { g in
            let step = g.size.width * 0.13, side = g.size.width - step * CGFloat(covers.count - 1) - 16
            ZStack(alignment: .leading) {
                ForEach(covers.indices.reversed(), id: \.self) { i in
                    Cover(id: covers[i], side: side, radius: Radius.card)
                        .overlay(RoundedRectangle(cornerRadius: Radius.card, style: .continuous).strokeBorder(look.paper, lineWidth: 2))
                        .rotationEffect(.degrees((Double(i) - Double(covers.count - 1) / 2) * 11))
                        .padding(.leading, 8 + step * CGFloat(i))
                }
            }
            .frame(maxHeight: .infinity)
        }
        .aspectRatio(1, contentMode: .fit)
        .accessibilityHidden(true)
    }
}

/// The shape of a listening day: a smooth line through its hours over a fading fill, the busiest marked.
private struct Hours: View {
    let shares: [Double]
    let peak: Int
    @Environment(\.look) private var look

    var body: some View {
        VStack(spacing: 0) {
            labels([(peak, String(format: "%02d:00", peak))]) { Text($0).type(14, .semibold, .digits, most: 18).foregroundStyle(look.lit) }.frame(height: 20)
            Canvas { c, size in
                guard shares.count == 24 else { return }
                let step = size.width / 24, x = { (h: Int) in (CGFloat(h) + 0.5) * step }, y = { (h: Int) in size.height * (1 - CGFloat(shares[h])) }
                // Through each hour without adding peaks of its own.
                let slope = { (i: Int) -> CGFloat in
                    guard i > 0, i < 23 else { return 0 }
                    let l = y(i) - y(i - 1), r = y(i + 1) - y(i)
                    return l * r > 0 ? 2 * l * r / (l + r) : 0
                }
                var line = Path()
                line.move(to: CGPoint(x: x(0), y: y(0)))
                for i in 1..<24 {
                    line.addCurve(to: CGPoint(x: x(i), y: y(i)), control1: CGPoint(x: x(i - 1) + step / 3, y: y(i - 1) + slope(i - 1) / 3), control2: CGPoint(x: x(i) - step / 3, y: y(i) - slope(i) / 3))
                }
                var area = line
                area.addLine(to: CGPoint(x: x(23), y: size.height))
                area.addLine(to: CGPoint(x: x(0), y: size.height))
                area.closeSubpath()
                c.fill(area, with: .linearGradient(Gradient(colors: [look.lit.opacity(0.22), look.lit.opacity(0.02)]), startPoint: .zero, endPoint: CGPoint(x: 0, y: size.height)))
                c.stroke(Path { $0.move(to: CGPoint(x: x(peak), y: 0)); $0.addLine(to: CGPoint(x: x(peak), y: size.height)) }, with: .color(look.lit.opacity(0.3)), lineWidth: 1)
                c.stroke(line, with: .color(look.lit), lineWidth: 1.8)
                for (r, ink) in [(6.0, look.paper), (4.0, look.lit)] { c.fill(Path(ellipseIn: CGRect(x: x(peak) - r, y: y(peak) - r, width: r * 2, height: r * 2)), with: .color(ink)) }
            }
            .frame(height: 62)
            .padding(.vertical, 8)
            labels([0, 6, 12, 18, 23].map { ($0, String(format: "%02d", $0)) }) { Text($0).type(11, .semibold, .digits, most: 14).foregroundStyle(look.soft) }.frame(height: 16)
        }
        .accessibilityHidden(true)
    }

    /// Each label over its hour, the first and the last kept inside.
    private func labels(_ all: [(Int, String)], @ViewBuilder _ words: @escaping (String) -> some View) -> some View {
        GeometryReader { g in
            ForEach(all, id: \.0) { h, text in
                words(text).fixedSize().position(x: min(g.size.width - 16, max(12, (CGFloat(h) + 0.5) * g.size.width / 24)), y: g.size.height / 2)
            }
        }
    }
}

/// A smart playlist's rules, order and limit.
struct SmartEditor: View {
    let id: String
    private struct Rule: Identifiable, Equatable {
        let id = UUID()
        var field = "genre", op = "contains", value = ""
        var sent: Input { .object(["field": .text(field), "op": .text(op), "value": .text(value)]) }
    }
    private struct RuleGroup: Identifiable, Equatable {
        let id = UUID()
        var all: Bool
        var rules: [Rule]
        var sent: Input { .object(["all": .bool(all), "rules": .array(rules.map(\.sent))]) }
    }
    /// What the form holds; `id` is the one it saves over, empty for a new one, as a ready made one opened is.
    private struct Draft: Equatable { var id = "", name = "", all = true, rules: [Rule] = [], groups: [RuleGroup] = [], sort = "random", descending = false, limit = "" }
    @State private var draft = Draft()
    @State private var opened = Draft()
    @State private var schema: [String: Any] = [:]
    @State private var read = false
    @State private var unshown = false
    @State private var failure = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look
    @Environment(\.tab) private var tab

    var body: some View {
        SettingsScroll {
            PushedTitle(text: L("Smart playlist")) {
                if read { Button(action: save) { Text(Say.save).type(14, .semibold, most: 20).padding(.horizontal, 12).frame(minHeight: 44).contentShape(Rectangle()) }.buttonStyle(Pressed()) }
            }
            if unshown { Text(L("This playlist has rules within rules, which this editor can’t show.")).type(15).foregroundStyle(look.soft).padding(.horizontal, Space.gutter) } else if read {
                if !failure.isEmpty { Text(failure).type(16).foregroundStyle(Color.wrong).padding(Space.gutter) }
                Group { line($draft.name, Say.name) }.padding(.top, 8)
                Group(title: L("Rules")) {
                    Strip(all: [true, false], now: draft.all, words: { $0 ? L("Match all") : L("Match any") }) { draft.all = $0 }.padding(.vertical, 6)
                    conditions($draft.rules)
                    ForEach($draft.groups) { $group in
                        VStack(spacing: 0) {
                            HStack(spacing: 0) {
                                Strip(all: [true, false], now: group.all, words: { $0 ? L("Match all") : L("Match any") }) { group.all = $0 }
                                GlyphButton(glyph: Iconoir.xmark, label: L("Remove group"), size: 18, side: 48, quiet: true) {
                                    let id = group.id
                                    withAnimation(Theme.shared.motion) { draft.groups.removeAll { $0.id == id } }
                                }
                            }
                            Hairline()
                            conditions($group.rules)
                            GroupRow(L("Add rule"), glyph: Iconoir.plus) { group.rules.append(Rule()) }
                        }
                        .background(look.paper, in: RoundedRectangle(cornerRadius: Radius.card))
                        .overlay(RoundedRectangle(cornerRadius: Radius.card).strokeBorder(look.line, lineWidth: 0.5))
                        .padding(6)
                    }
                    GroupRow(L("Add rule"), glyph: Iconoir.plus) { withAnimation(Theme.shared.motion) { draft.rules.append(Rule(field: "title")) } }
                    GroupRow(L("Add group"), glyph: Iconoir.plus) { withAnimation(Theme.shared.motion) { draft.groups.append(RuleGroup(all: !draft.all, rules: [Rule()])) } }
                }
                Group(title: L("Order")) {
                    HStack(spacing: 0) { Text(Say.sortBy).type(16); Spacer(); pick(SmartWords.field(draft.sort), schema["sorts"] as? [String] ?? [], SmartWords.field) { draft.sort = $0 } }.padding(.leading, Space.groupInset).padding(.trailing, Space.groupInset - 8).frame(minHeight: 52)
                    SwitchRow(title: L("Descending"), on: draft.descending) { draft.descending = $0 }
                    HStack(spacing: 10) {
                        Text(L("Limit")).type(16)
                        TextField("", text: $draft.limit, prompt: Text(L("No limit")).foregroundStyle(look.rest)).type(16).keyboardType(.numberPad).multilineTextAlignment(.trailing).accessibilityLabel(L("Limit"))
                    }
                    .padding(.horizontal, Space.groupInset).frame(minHeight: 52)
                }
            }
        }
        // Changes are not dropped by a stray swipe back: it asks first.
        .onChange(of: draft) { _, _ in failure = "" }
        .onChange(of: draft != opened) { _, changed in Turns.asks[tab] = changed ? leave : nil }
        .onDisappear { Turns.asks[tab] = nil }
        .task {
            guard !read else { return }
            schema = (try? await Ask(name: .smartSchema).answer()) as? [String: Any] ?? [:]
            guard let d = (try? await Ask.smartOpen(id).answer()) as? [String: Any] else { unshown = true; return }
            draft = Draft(id: d["id"] as? String ?? "", name: (d["builtin"] as? Int).map(Say.smart) ?? d["name"] as? String ?? "", all: d["all"] as? Bool ?? true,
                          rules: rules(d), groups: (d["groups"] as? [[String: Any]] ?? []).map { RuleGroup(all: $0["all"] as? Bool ?? true, rules: rules($0)) },
                          sort: d["sort"] as? String ?? "random", descending: d["descending"] as? Bool ?? false, limit: (d["limit"] as? Int).flatMap { $0 > 0 ? String($0) : nil } ?? "")
            (opened, read) = (draft, true)
        }
    }

    private func rules(_ d: [String: Any]) -> [Rule] {
        (d["rules"] as? [[String: String]] ?? []).map { Rule(field: $0["field"] ?? "", op: $0["op"] ?? "", value: $0["value"] ?? "") }
    }

    private func conditions(_ rules: Binding<[Rule]>) -> some View {
        let fields = ["texts", "numbers", "dates", "flags"].flatMap { schema[$0] as? [String] ?? [] }, dates = schema["dates"] as? [String] ?? []
        return ForEach(rules) { $r in
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 0) {
                    pick(SmartWords.field(r.field), fields, SmartWords.field) { f in r.field = f; r.op = ops(f).first ?? "is"; r.value = "" }
                    pick(SmartWords.op(r.op, dates: dates.contains(r.field)), ops(r.field), { SmartWords.op($0, dates: dates.contains(r.field)) }) { r.op = $0 }
                    Spacer(minLength: 0)
                    GlyphButton(glyph: Iconoir.xmark, label: L("Remove rule"), size: 18, side: 48, quiet: true) {
                        let id = r.id
                        withAnimation(Theme.shared.motion) { rules.wrappedValue.removeAll { $0.id == id } }
                    }
                }
                .padding(.leading, Space.groupInset - 8).padding(.trailing, 4).padding(.top, 4)
                if !r.op.hasPrefix("isTrue"), !r.op.hasPrefix("isFalse") {
                    let days = r.op.hasSuffix("Days"), number = days || r.op != "between" && (schema["numbers"] as? [String] ?? []).contains(r.field)
                    line($r.value, r.op == "between" ? L("From and to, like 1990 1999") : days ? L("Days") : L("Value"), numbers: number)
                }
            }
        }
    }

    private func ops(_ field: String) -> [String] { (schema["ops"] as? [String: [String]])?[field] ?? [] }

    private func leave() {
        Nori.shared.question = Question(title: L("Discard changes?"), yes: L("Discard"), no: L("Keep editing"), destructive: true) { Turns.asks[tab] = nil; dismiss() }
    }

    private func line(_ text: Binding<String>, _ hint: String, numbers: Bool = false) -> some View {
        TextField("", text: text, prompt: Text(hint).foregroundStyle(look.rest)).type(16).autocorrectionDisabled().keyboardType(numbers ? .numbersAndPunctuation : .default)
            .padding(.horizontal, Space.groupInset).frame(minHeight: 48).accessibilityLabel(hint)
    }

    private func pick(_ now: String, _ options: [String], _ words: @escaping (String) -> String, _ set: @escaping (String) -> Void) -> some View {
        Menu { ForEach(options, id: \.self) { o in Button(words(o)) { set(o) } } } label: { HStack(spacing: 2) { Text(now).type(16); Glyph(Iconoir.navArrowDown, 16).foregroundStyle(look.soft) }.foregroundStyle(look.text).padding(8) }
    }

    private func save() {
        let name = draft.name.trimmingCharacters(in: .whitespaces)
        let sent: [String: Input] = [
            "id": .text(draft.id), "name": .text(name.isEmpty ? L("Smart playlist") : name), "all": .bool(draft.all),
            "rules": .array(draft.rules.map(\.sent)), "groups": .array(draft.groups.map(\.sent)),
            "sort": .text(draft.sort), "descending": .bool(draft.descending), "limit": .int(Int(draft.limit) ?? 0)
        ]
        Task {
            do throws(BridgeFailure) { _ = try await Ask.smartSave(sent).answer(); Haptics.done(); Nori.shared.playlistsChanged(); Turns.asks[tab] = nil; dismiss() } catch { failure = Say.failure(error, during: Say.failed) }
        }
    }
}

/// A folder of the files' own tree, under a plain heading: its folders, then its songs in the order picked.
struct FolderPage: View {
    let page: PageModel
    @State private var find = ""
    @State private var sheet: PageSheet?
    @Environment(\.push) private var push

    var body: some View {
        let sorts = page.head["sorts"] as? [String: Any], name = (page.head["t"] as? String ?? page.ref.title).trimmingCharacters(in: .whitespaces)
        PageView(page: page, emptyTitle: L("No folders"), emptyMark: Iconoir.folder, find: find) {
            SectionTitle(text: name.isEmpty ? L("Folder") : name)
                .onLongPressGesture(minimumDuration: 0.4) { Haptics.tap(); sheet = .collection(Item(page.head)) }
            if page.head["findable"] as? Bool == true {
                FindBar(find: $find) {
                    if let sorts { SortChip(orders: sorts) { pick($0, sorts) } }
                }
                .padding(.bottom, 10)
            }
        } lead: { EmptyView() }
        .sheet(item: $sheet) { SheetView(sheet: $0, page: page, push: push) }
    }

    /// Another order in its own way, the same one turned around.
    private func pick(_ name: String, _ sorts: [String: Any]) {
        let again = sorts["now"] as? String == name, turned = again && !page.order.hasSuffix(" turned")
        page.order = name + (turned ? " turned" : "")
        page.again()
    }
}

enum SmartWords {
    static func field(_ f: String) -> String {
        ["title": L("Title"), "album": L("Album"), "artist": L("Artist"), "genre": L("Genre"), "suffix": L("Format"), "year": L("Year"), "duration": L("Length"), "track": L("Track"), "discNumber": L("Disc"), "bitRate": L("Bit rate"),
         "sampleRate": L("Sample rate"), "bitDepth": L("Bit depth"), "size": L("File size"), "userRating": L("Rating"), "playCount": L("Plays"), "skipCount": L("Skips"), "serverPlayCount": L("Plays on the server"), "lastPlayed": L("Last played"),
         "added": L("Added"), "starred": L("Favorite"), "isDownloaded": L("Downloaded"), "excludedFromMixes": L("Left out of mixes"), "random": L("Random")][f] ?? f
    }
    static func op(_ o: String, dates: Bool) -> String {
        if dates { if o == "greater" { return L("is after") }; if o == "less" { return L("is before") } }
        return ["is": L("is"), "isNot": L("is not"), "contains": L("contains"), "notContains": L("doesn't contain"), "startsWith": L("starts with"), "endsWith": L("ends with"), "greater": L("is over"), "less": L("is under"), "between": L("is between"),
                "withinDays": L("in the last"), "notWithinDays": L("not in the last"), "isTrue": L("yes"), "isFalse": L("no")][o] ?? o
    }
}

/// An import under review: each song of the list as found, changed by a tap, then made a playlist; or the songs a sync
/// of an imported playlist could not find, Done adding those chosen to it. One from a link is read here first.
struct ImportPage: View {
    var link = ""
    @State private var d: [String: Any] = [:]
    @State private var failure = ""
    @State private var matching = false
    @State private var choosing: Choice?
    @State private var naming = false
    @State private var name = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look
    private struct Choice: Identifiable { let row: Int; var id: Int { row } }

    var body: some View {
        let rows = d["rows"] as? [[String: Any]] ?? [], looked = d["looked"] as? Int ?? 0, answering = d["answering"] as? Bool ?? false
        let called = Say.importName(d["name"] as? String)
        SettingsScroll {
            if d.isEmpty {
                if failure.isEmpty { Sketch(kind: NORI_PAGE_SONGS) } else { Empty(title: failure).padding(.top, 80) }
            } else {
                PushedTitle(text: called) {
                    WordButton(title: answering ? Say.done : L("Create playlist")) { if answering { finish() } else { name = called; naming = true } }.disabled(!answering && d["ready"] as? Bool != true)
                }
                VStack(alignment: .leading, spacing: 0) {
                    if looked < rows.count {
                        Text(Say.importFinding(looked, of: rows.count, secondsLeft: d["left"] as? Int)).type(13).monospacedDigit().foregroundStyle(look.soft)
                        Bar(share: Double(looked) / Double(max(1, rows.count))).padding(.vertical, 8)
                    } else { Text(Say.importFound(d["found"] as? Int ?? 0, of: rows.count)).type(13).foregroundStyle(look.soft) }
                    if d["cut"] as? Bool == true { Text(Say.importCut(rows.count)).type(13).foregroundStyle(look.soft) }
                }
                .padding(.horizontal, Space.gutter)
                LazyVStack(spacing: 0) {
                    ForEach(rows.indices, id: \.self) { i in ImportRow(row: rows[i]).held(tap: { if rows[i]["state"] as? Int != 0 { choosing = Choice(row: i) } }) }
                }
                .padding(.top, 8)
            }
        }
        .onAppear(perform: open)
        .sheet(item: $choosing, onDismiss: read) { StandIns(row: Int32($0.row), title: rows[safe: $0.row]?["t"] as? String ?? "", artist: rows[safe: $0.row]?["s"] as? String ?? "") }
        .alert(Say.newPlaylist, isPresented: $naming) {
            TextField(Say.name, text: $name)
            Button(Say.cancel, role: .cancel) {}
            Button(Say.create, action: create)
        }
    }

    private func open() {
        guard d.isEmpty, failure.isEmpty else { return }
        guard !link.isEmpty else { read(); return match() }
        let link = link
        off({ takeAction(nori_ios_import_link(link)) }) { (r: Result<[String: Any], BridgeFailure>) in
            switch r {
            case .success(let d) where d["kind"] as? String == "list": read(); match()
            case .success(let d): failure = Say.linkUnread(d["kind"] as? String)
            case .failure(let e): failure = Say.failure(e, during: Say.couldNotCreatePlaylist)
            }
        }
    }

    private func read() { d = takenValue(nori_ios_import_review()) as? [String: Any] ?? [:] }

    private func match() {
        guard !matching else { return }
        matching = true
        off({ takeAction(nori_ios_import_match()) }) { (r: Result<Bool, BridgeFailure>) in
            matching = false
            read()
            switch r {
            case .success(let more): if more { match() }
            case .failure(let e): Nori.shared.say(Say.failure(e, during: Say.couldNotCreatePlaylist))
            }
        }
    }

    private func create() {
        let typed = name.trimmingCharacters(in: .whitespaces)
        guard !typed.isEmpty else { return }
        off({ takeAction(nori_ios_import_create(typed)) }) { (r: Result<Bool, BridgeFailure>) in
            switch r {
            case .success: Nori.shared.say(Say.playlistCreated(typed)); Nori.shared.playlistsChanged(); dismiss()
            case .failure(let e): Nori.shared.say(Say.failure(e, during: Say.couldNotCreatePlaylist))
            }
        }
    }

    private func finish() {
        let name = Say.importName(d["name"] as? String)
        off({ takeAction(nori_ios_import_done()) }) { (r: Result<Int, BridgeFailure>) in
            switch r {
            case .success(let n): if n > 0 { Nori.shared.say(Say.addedToPlaylist(name)) }; Nori.shared.playlistsChanged(); dismiss()
            case .failure(let e): Nori.shared.say(Say.failure(e, during: Say.couldNotSync))
            }
        }
    }
}

/// A song of the list: the one found, or the list's own words, quiet, with what became of it.
private struct ImportRow: View {
    let row: [String: Any]
    @Environment(\.look) private var look

    var body: some View {
        let song = (row["song"] as? [String: Any]).map(Item.init), line = song?.subtitle ?? row["s"] as? String ?? ""
        let state = [2: Say.importNotFound, 3: L("Left out")][row["state"] as? Int ?? 0]
        HStack(spacing: 0) {
            Cover(id: song?.cover ?? "", side: 44).overlay(alignment: .bottomTrailing) { if let mark = song?.mark { SourceMark(mark: mark) } }.padding(.trailing, 12)
            VStack(alignment: .leading, spacing: 0) {
                Text(song?.title ?? row["t"] as? String ?? "").type(16).lineLimit(1).foregroundStyle(song == nil ? look.soft : look.text)
                if !line.isEmpty { ItemWords(text: line, external: song?.external ?? false, size: 13).foregroundStyle(look.soft) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.trailing, 8)
            if let state { Text(state).type(13).foregroundStyle(look.soft) }
        }
        .padding(.horizontal, Space.gutter)
        .padding(.vertical, 9)
        .contentShape(Rectangle())
    }
}

/// What may stand in for a row's song: the profile's search, its words changeable, and leaving the song out.
private struct StandIns: View {
    let row: Int32
    let title: String, artist: String
    @State private var query = ""
    @State private var songs: [[String: Any]]?
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        SheetPage(title: title) {
            if !artist.isEmpty { Text(artist).type(14).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.bottom, 10) }
            Field(hint: Say.search, text: $query, glyph: Iconoir.search, submit: .search, onSubmit: search).padding(.horizontal, Space.gutter)
            // One height whatever it holds, the placeholders or one song or twenty: the sheet never jumps.
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    if let songs {
                        if songs.isEmpty { Empty(title: Say.importNotFound) }
                        ForEach(songs.indices, id: \.self) { i in ImportRow(row: ["song": songs[i], "state": 1]).held(tap: { choose(Int32(i)) }) }
                    } else { Sketch(kind: NORI_PAGE_SEARCH) }
                    SheetRow(title: L("Leave out"), glyph: Iconoir.xmark) { choose(-1) }.padding(.horizontal, Space.gutter - Space.groupInset)
                }
            }
            .frame(height: (UIApplication.shared.window?.bounds.height ?? 800) * 0.6)
            .padding(.top, 8)
        }
        .onAppear { query = taken(nori_ios_import_query(row)) ?? ""; search() }
    }

    private func choose(_ song: Int32) {
        // Else the keyboard stays up over the page.
        UIApplication.shared.window?.endEditing(true)
        nori_ios_import_choose(row, song)
        dismiss()
    }

    private func search() {
        let (row, q) = (row, query.trimmingCharacters(in: .whitespaces))
        songs = nil
        off({ takeAction(nori_ios_import_candidates(row, q)) }) { (r: Result<[[String: Any]], BridgeFailure>) in if case .success(let found) = r { songs = found } else { songs = [] } }
    }
}

/// The playlists a picked file holds, to choose the one to import.
struct FileLists: View {
    let lists: [[String: Any]]
    let pick: (Int) -> Void
    var body: some View {
        SheetPage(title: L("Playlists in this file")) {
            Group { ForEach(lists.indices, id: \.self) { i in GroupRow(Say.importName(lists[i]["name"] as? String), detail: Say.songs(lists[i]["songs"] as? Int ?? 0), arrow: true) { pick(i) } } }
        }
    }
}

/// About's own rows: what this is, what it is made of, and whose that is. A tap on the first copies it for a report.
struct AboutRows: View {
    /// The app itself and its report, which stand over the core's own rows; the rest under them.
    let first: Bool
    @Environment(\.push) private var push
    @Environment(\.look) private var look
    @State private var log: URL?

    var body: some View {
        let build = "\(AboutRows.model) · iOS \(UIDevice.current.systemVersion)"
        if first { Group(title: "nori") {
            GroupRow("nori \(AboutRows.version)", detail: build, value: L("Copy")) { UIPasteboard.general.string = AboutRows.header + "\n" + AboutRows.hood.map { "\($0.name): \($0.words)" }.joined(separator: "\n"); Haptics.tap() }
            if let ends = SignatureNotice.expiry() { GroupRow(L("Signed until"), value: ends.formatted(date: .abbreviated, time: .shortened)) }
            GroupRow(L("Report a problem"), detail: L("Shares the app's log of the last day, what is playing and the settings you changed, to attach to an issue")) {
                Task {
                    guard let path = try? await Ask(name: .report, fields: ["header": .text(AboutRows.header)]).answer() as? String else { return Nori.shared.say(L("The report could not be written")) }
                    log = URL(fileURLWithPath: path)
                }
            }
        }
        .sheet(item: $log) { ActivityView(items: [$0]) } } else {
        Group(title: L("Under the hood")) { ForEach(AboutRows.hood, id: \.name) { GroupRow($0.name, detail: $0.words) } }
        Group(title: L("Open source")) {
            GroupRow(L("nori is free software"), detail: L("AGPL-3.0 license · Copyright (c) 2026 norifm"), value: "AGPL-3.0")
            GroupRow(Say.licences, detail: L("The libraries, fonts and data this app is made of, and their terms")) { push(.licences) }
        } }
    }

    /// What it is made of, each library by its version.
    private static var hood: [(name: String, words: String)] {
        let versions = Dictionary((Bundle.main.infoDictionary?["NoriLibraries"] as? String ?? "").split(separator: " ").compactMap { p in
            let two = p.split(separator: "=")
            return two.count == 2 ? (String(two[0]), " " + two[1]) : nil
        }, uniquingKeysWith: { a, _ in a })
        return [(SettingWords.page("Playing").name, LF("Symphonia%1$@ decodes, Audio Unit plays · equalizer, crossfeed and limiter in the Rust core", versions["symphonia"] ?? "")),
                (L("Library and search"), LF("SQLite with full-text search through rusqlite%1$@ · the Rust core, built in", versions["rusqlite"] ?? "")),
                (SettingWords.title("autoMix"), LF("Beat and key analysis on this device with RustFFT%1$@ · tempo changes by Signalsmith Stretch, ported to Rust", versions["rustfft"] ?? "")),
                (L("Interface"), L("SwiftUI · covers fetched, kept and decoded by the Rust core"))]
    }

    /// The version with the build's number and, of one not for release, what it is.
    static var version: String {
        let build = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? ""
        #if DEBUG
        return "\(String(cString: nori_ios_version())) (\(build), debug)"
        #else
        return "\(String(cString: nori_ios_version())) (\(build))"
        #endif
    }
    static var platform: String { "iOS \(UIDevice.current.systemVersion), Apple \(model)" }
    /// What a report starts with, and Copy takes.
    static var header: String { "nori \(version)\n\(platform)\n\(TimeZone.current.identifier), \(Say.lang)" }

    /// The iPhone's model as Apple names it to apps, "iPhone17,2".
    private static let model: String = {
        if let simulated = ProcessInfo.processInfo.environment["SIMULATOR_MODEL_IDENTIFIER"] { return simulated }
        var u = utsname()
        uname(&u)
        return withUnsafeBytes(of: &u.machine) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
    }()
}

struct LicencesPage: View {
    @Environment(\.push) private var push
    var body: some View {
        let d = takenValue(nori_ios_credits()) as? [String: Any] ?? [:]
        SettingsScroll {
            PushedTitle(Say.licences)
            ForEach([(L("Rust core"), "core"), (L("Fonts and data"), "data")], id: \.1) { title, key in
                let rows = d[key] as? [[String: Any]] ?? []
                Group(title: title) {
                    ForEach(rows.indices, id: \.self) { i in
                        let c = rows[i], name = c["name"] as? String ?? ""
                        GroupRow(name, detail: c["what"] as? String, value: c["licence"] as? String) { push(.licence("\(name)\n\(c["copyright"] as? String ?? "")", c["file"] as? String ?? "")) }
                    }
                }
            }
        }
    }
}

struct LicencePage: View {
    /// Its name, then its copyright on the next line.
    let name: String
    let file: String
    var body: some View {
        let lines = name.split(separator: "\n", maxSplits: 1).map(String.init)
        let text = file.isEmpty ? L("No license text to reproduce.") : Bundle.main.path(forResource: file, ofType: "txt", inDirectory: "licences").flatMap { try? String(contentsOfFile: $0, encoding: .utf8) } ?? L("The license text could not be read.")
        SettingsScroll {
            PushedTitle(lines.first ?? "")
            Text((lines.count > 1 ? lines[1] + "\n\n" : "") + text).font(.system(.footnote, design: .monospaced)).textSelection(.enabled).padding(.horizontal, Space.gutter)
        }
    }
}
