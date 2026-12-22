import UIKit

/// Settings, as Android's: its groups on one card, each with its icon and a line of what is in it; a group
/// opens its rows on grouped cards under small capitals. The rows are the core's settings
/// (`nori_ios_settings`), the ones this client shows (`Say.settings`), changed through `nori_ios_set`.
final class SettingsPage: CardsPage {
    private let find = searchField(placeholder: Say.search)
    private let results = GroupCard()
    private var server = Say.none
    private var values: [String: [String: Any]] = [:]
    private var facts: [String: Any] = [:]

    static let offlineChanged = Notification.Name("noriOfflineChanged")
    static var canChangeOfflineMode: Bool { Core.shared.isOpen && !Core.shared.now.jam }
    static var offline: Bool {
        get { value("offlineMode") == "true" }
        set {
            _ = "offlineMode".withCString { n in (newValue ? "true" : "false").withCString { nori_ios_set(n, $0) } }
            NotificationCenter.default.post(name: offlineChanged, object: nil)
        }
    }

    /// A setting's value, from the open session.
    static func value(_ name: String) -> String? {
        guard let rows = takenJSON(nori_ios_settings()) as? [[String: Any]],
              let row = rows.first(where: { $0["name"] as? String == name }) else { return nil }
        return row["value"] as? String
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        find.addTarget(self, action: #selector(lay), for: .editingChanged)
        find.addTarget(self, action: #selector(finishSearch), for: .editingDidEndOnExit)
        let field = UIStackView(arrangedSubviews: [find])
        field.isLayoutMarginsRelativeArrangement = true
        field.layoutMargins = UIEdgeInsets(top: 0, left: Space.groupMargin, bottom: Space.tight, right: Space.groupMargin)
        set([field, results])
        NotificationCenter.default.addObserver(self, selector: #selector(load), name: .noriOpened, object: nil)
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        load()
    }

    @objc private func load() {
        let dir = dataDirectory().path
        DispatchQueue.global(qos: .userInitiated).async {
            let active = dir.withCString { takenJSON(nori_ios_active($0)) } as? [String: Any] ?? [:]
            let label = (active["label"] as? String).flatMap { $0.isEmpty ? nil : $0 }
                ?? (active["kind"] as? String).map { Say.provider($0).name } ?? ""
            DispatchQueue.main.async {
                self.server = label.isEmpty ? Say.none : label
                self.lay()
            }
        }
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        finishSearch()
    }

    @objc private func finishSearch() { find.resignFirstResponder() }

    @objc private func lay() {
        find.rightViewMode = (find.text ?? "").isEmpty ? .never : .always
        let term = (find.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        func matches(_ text: String) -> Bool { term.isEmpty || text.localizedStandardContains(term) }
        let open = Core.shared.isOpen
        let push = { [weak self] (page: UIViewController) in self?.navigationController?.pushViewController(page, animated: true) }
        var rows: [GroupRow] = []
        let offlineMatch = !term.isEmpty && Self.canChangeOfflineMode && matches(Say.offlineMode)
        if matches(Say.servers) || matches(server) || offlineMatch {
            rows.append(GroupRow(Say.servers, subtitle: offlineMatch ? Say.offlineMode : server,
                                 icon: Glyph.draw(Iconoir.server, 20), chevron: true) { push(ServersPage()) })
        }
        if open {
            let sections = Say.settings
            for g in SettingsGroup.all {
                let labels = sections.filter { g.sections.contains($0.id) }.flatMap { $0.rows.map { $0.label } } + g.links
                let match = term.isEmpty ? nil : labels.first(where: matches)
                guard match != nil || matches(g.title) || matches(g.summary) else { continue }
                rows.append(GroupRow(g.title, subtitle: match ?? g.summary, icon: Glyph.draw(g.icon, 20), chevron: true) {
                    push(g.id == "look" ? AppearancePage() : SettingsGroupPage(g))
                })
            }
        } else if matches(Say.appearance) || matches(Say.lookSummary) {
            rows.append(GroupRow(Say.appearance, subtitle: Say.lookSummary, icon: Glyph.draw(Iconoir.palette, 20), chevron: true) { push(AppearancePage()) })
        }
        // A build with a support service offers the Support page last.
        if matches(Say.supportTitle) && nori_ios_support_offered() != 0 {
            rows.append(GroupRow(Say.supportTitle, icon: Glyph.draw(Iconoir.seal, 20), chevron: true) { push(SupportPage()) })
        }
        results.set(rows.isEmpty ? [GroupRow(Say.nothingMatches)] : rows)
    }
}

/// One group of the settings: its title, its line on the root, its icon, and its sections (`Say.settings`'
/// ids) in order, as `settings_pages.rs` has them for the other clients, less what the iPod can't do.
struct SettingsGroup {
    let id: String
    let title: String
    let summary: String
    let icon: [GlyphPart]
    let sections: [String]

    var links: [String] {
        switch id {
        case "sound": return [Say.equalizer, Say.devices]
        case "look": return [Say.language, Say.season, Say.homeRows]
        case "library": return [Say.refreshIndex]
        case "devices": return [Say.yourDevices, Say.syncPair, Say.syncServer, Say.joinJam]
        case "about": return [Say.version, Say.freeSoftware, Say.licences]
        default: return []
        }
    }

    // Resolve the titles and summaries in the current app language.
    static var all: [SettingsGroup] {
        [
            SettingsGroup(id: "playing", title: Say.groupPlaying, summary: Say.groupPlayingSummary, icon: Iconoir.play,
                          sections: ["Between", "Autoplay", "Queue"]),
            SettingsGroup(id: "sound", title: Say.sound, summary: Say.groupSoundSummary, icon: Iconoir.controlSlider,
                          sections: ["Equalizer", "Effects", "Volume", "Output"]),
            SettingsGroup(id: "look", title: Say.appearance, summary: Say.lookSummary, icon: Iconoir.palette, sections: []),
            SettingsGroup(id: "lyrics", title: Say.lyrics, summary: Say.groupLyricsSummary, icon: Iconoir.quoteMessage, sections: ["Display", "Sources"]),
            SettingsGroup(id: "library", title: Say.library, summary: Say.groupLibrarySummary, icon: Iconoir.albumList,
                          sections: ["Lists", "Search", "Online"]),
            SettingsGroup(id: "devices", title: Say.devices, summary: Say.joinJam, icon: Iconoir.computer, sections: ["Devices"]),
            SettingsGroup(id: "downloads", title: Say.downloads, summary: Say.streamed, icon: Iconoir.download, sections: ["Downloads", "Storage"]),
            SettingsGroup(id: "about", title: Say.about, summary: Say.groupAboutSummary, icon: Iconoir.infoCircle, sections: []),
        ]
    }
}

/// A group's page: its sections as grouped cards under small capitals.
final class SettingsGroupPage: CardsPage {
    private let group: SettingsGroup
    private var values: [String: [String: Any]] = [:]
    private var facts: [String: Any] = [:]

    init(_ group: SettingsGroup) {
        self.group = group
        super.init(nibName: nil, bundle: nil)
        title = group.title
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        load()
    }

    private func load() {
        DispatchQueue.global(qos: .userInitiated).async {
            let rows = takenJSON(nori_ios_settings()) as? [[String: Any]] ?? []
            let facts = takenJSON(nori_ios_facts()) as? [String: Any] ?? [:]
            DispatchQueue.main.async {
                self.values = Dictionary(rows.compactMap { r in (r["name"] as? String).map { ($0, r) } }, uniquingKeysWith: { a, _ in a })
                self.facts = facts
                self.lay()
            }
        }
    }

    private func lay() {
        var views: [UIView] = []
        let push = { [weak self] (page: UIViewController) in self?.navigationController?.pushViewController(page, animated: true) }
        if group.id == "about" {
            views.append(GroupCard([
                GroupRow(Say.version, value: String(cString: nori_ios_version())),
                GroupRow(Say.freeSoftware, value: "AGPL-3.0"),
                GroupRow(Say.licences, chevron: true) { push(CreditsPage()) },
            ]))
        }
        let sections = Say.settings
        for s in group.sections.compactMap({ id in sections.first { $0.id == id } }) {
            var rows = s.rows.filter { values[$0.name] != nil }.map { row($0.name, $0.label) }
            // The iPod's own rows in a section: a page it opens, an action or a figure.
            switch s.id {
            case "Equalizer":
                let eq = (values["eq"]?["value"] as? String) == "true" ? Say.on : Say.off
                rows.append(GroupRow(Say.equalizer, value: eq, chevron: true) { push(EqualizerPage()) })
                rows.append(GroupRow(Say.devices, chevron: true) { push(SoundPage()) })
            case "Search":
                rows.append(GroupRow(Say.refreshIndex, value: Say.songs(facts["songs"] as? Int ?? 0)) {
                    if Core.shared.rules.settings.contains(1) { nori_ios_sync() }
                })
            case "Devices":
                let sync = SyncView.read()
                rows.insert(GroupRow(Say.yourDevices, value: Say.yourDevicesCount(sync.paired, sync.devices.count), chevron: true) { push(YourDevicesPage()) }, at: 0)
                rows.append(GroupRow(Say.joinJam, chevron: true) { [weak self] in
                    guard let self else { return }
                    JamJoin.ask(from: self)
                })
            case "Storage":
                rows.append(GroupRow(Say.streamed, value: Fmt.bytes(facts["stream"] as? Int ?? 0)))
            default:
                break
            }
            guard !rows.isEmpty else { continue }
            views.append(GroupLabel(s.section))
            views.append(GroupCard(rows))
        }
        set(views)
    }

    /// Whether a setting applies now, as `settings_pages.rs` decides for the other clients: a row that waits
    /// on another stays in view, dimmed, and keeps its value.
    private func live(_ name: String) -> Bool {
        let value = { (name: String) in self.values[name]?["value"] as? String ?? "" }
        let on = { (name: String) in !["", "0", "false", "off"].contains(value(name).lowercased()) }
        switch name {
        // Automix plans its own transitions, so the plain crossfade gives way to it.
        case "crossfadeSec": return !on("autoMix")
        case "crossfadeKeepAlbums": return on("autoMix") || on("crossfadeSec")
        case "autoFillBasis", "autoFillRemote", "autoFillLive": return on("autoFill")
        case "loudnessLevel": return on("replayGain")
        case "lyricsPreferWords": return on("lyricsOnline")
        default: return true
        }
    }

    /// One setting's row: a switch, or its value and a sheet of the others.
    private func row(_ name: String, _ label: String) -> GroupRow {
        let spec = values[name] ?? [:]
        let value = spec["value"] as? String ?? ""
        let detail = Say.settingDetail(name)
        let r: GroupRow
        if spec["kind"] as? String == "switch" {
            let toggle = UISwitch()
            toggle.isOn = value == "true"
            toggle.onTintColor = Theme.switchOn
            toggle.addAction { [weak self] in self?.set(name, toggle.isOn ? "true" : "false") }
            toggle.isEnabled = live(name)
            r = GroupRow(label, subtitle: detail, trailing: toggle)
        } else {
            r = GroupRow(label, subtitle: detail, value: Say.choice(name, value), chevron: true) { [weak self] in self?.choose(name, label, spec) }
        }
        r.title.numberOfLines = 2
        r.isEnabled = live(name)
        return r
    }

    private func choose(_ name: String, _ label: String, _ spec: [String: Any]) {
        guard let kind = spec["kind"] as? String else { return }
        let current = spec["value"] as? String ?? ""
        let options: [String]
        if kind == "choice" {
            options = spec["options"] as? [String] ?? []
        } else {
            let lo = spec["min"] as? Double ?? 0, hi = spec["max"] as? Double ?? 0
            let step = max(1, ((hi - lo) / 8).rounded())
            options = stride(from: lo, through: hi, by: step).map { $0 == $0.rounded() ? "\(Int($0))" : "\($0)" }
        }
        let sheet = Sheet(label)
        for o in options {
            sheet.add(Say.choice(name, o), checked: o == current) { [weak self] in self?.set(name, o) }
        }
        sheet.show(from: self)
    }

    private func set(_ name: String, _ value: String) {
        _ = name.withCString { n in value.withCString { v in nori_ios_set(n, v) } }
        load()
        // The player offers the devices only while remote control is on.
        if name == "remoteControl" { Core.shared.refresh() }
    }
}

/// Appearance, as Android's: the season tiles, each its season's paper with its kanji in its accent and its
/// name under it, the one worn ringed in that accent, and following the calendar under them; then Theme with
/// the four modes and the language; then Layout with Home's rows. The core owns the settings and the colors;
/// a change builds the interface again in them.
final class AppearancePage: CardsPage {
    override func viewDidLoad() {
        super.viewDidLoad()
        title = Say.appearance
        lay()
    }

    private func lay() {
        let langChips = ChipStrip(spacing: 2, fit: true)
        let currentLang = SettingsPage.value("language") ?? "SYSTEM"
        langChips.set(Say.languageCodes.map(Say.languageChoice), chosen: Say.languageCodes.firstIndex(of: currentLang) ?? 0)
        langChips.picked = { [weak self] i in
            let v = Say.languageCodes[i]
            _ = "language".withCString { n in v.withCString { val in nori_ios_set(n, val) } }
            Say.refreshLanguage()
            (UIApplication.shared.delegate as? AppDelegate)?.restyle(showing: AppearancePage())
            _ = self
        }
        let rows = GroupCard([GroupRow(Say.homeRows, chevron: true) { [weak self] in
            self?.navigationController?.pushViewController(HomeRowsPage(), animated: true)
        }])
        let picked: (String, String) -> Void = { [weak self] mode, season in self?.change(mode: mode, season: season) }
        let theme = GroupCard([
            AppearancePage.chipRow(Say.appearance, AppearancePage.modeChips(picked)),
            AppearancePage.chipRow(Say.language, langChips, divider: false),
        ])
        set([GroupLabel(Say.season)] + AppearancePage.seasons(picked)
            + [GroupLabel(Say.themeSection), theme, GroupLabel(Say.layoutSection), rows])
    }

    /// The `theme` setting's chips, then the season's tiles (the one worn ringed) and following the calendar
    /// under them: the first run's last question. `picked` takes the settings' new values.
    static func controls(_ picked: @escaping (_ mode: String, _ season: String) -> Void) -> [UIView] {
        [GroupLabel(Say.appearance), modeRow(modeChips(picked)), GroupLabel(Say.season)] + seasons(picked)
    }

    /// The `theme` setting's chips, the mode worn chosen.
    private static func modeChips(_ picked: @escaping (_ mode: String, _ season: String) -> Void) -> ChipStrip {
        let modes = ChipStrip(spacing: 2, fit: true)
        modes.set(Theme.modes.map(Say.mode), chosen: Theme.modes.firstIndex(of: Theme.mode) ?? 0)
        modes.picked = { i in picked(Theme.modes[i], Theme.season) }
        return modes
    }

    /// The season's tiles (the one worn ringed) and following the calendar on a card under them.
    private static func seasons(_ picked: @escaping (_ mode: String, _ season: String) -> Void) -> [UIView] {
        let following = Theme.season == "FOLLOW"
        let now = Theme.calendar()
        let worn = following ? Int(now.season) : Theme.seasons.firstIndex(of: Theme.season) ?? 0
        let tiles = UIStackView(arrangedSubviews: Theme.tiles().enumerated().map { i, p in
            SeasonTile(i, p, chosen: i == worn) { picked(Theme.mode, Theme.seasons[i]) }
        })
        tiles.distribution = .fillEqually
        tiles.spacing = 10
        tiles.isLayoutMarginsRelativeArrangement = true
        tiles.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 0, leading: Space.groupMargin, bottom: 0, trailing: Space.groupMargin)
        let follow = UISwitch()
        follow.isOn = following
        follow.onTintColor = Theme.switchOn
        // Off keeps the season the calendar has now.
        follow.addAction { picked(Theme.mode, follow.isOn ? "FOLLOW" : Theme.seasons[Int(now.season)]) }
        let followCard = GroupCard([GroupRow(Say.followSeasons, trailing: follow)])
        let gap = UIView()
        gap.heightAnchor.constraint(equalToConstant: 10).isActive = true
        return [tiles, gap, followCard]
    }

    /// The `theme` and `season` settings set; true when the colors moved and the interface wants building again.
    static func wear(mode: String, season: String) -> Bool {
        _ = "theme".withCString { n in mode.withCString { v in nori_ios_set(n, v) } }
        _ = "season".withCString { n in season.withCString { v in nori_ios_set(n, v) } }
        return Theme.keep(mode: mode, season: season)
    }

    /// A choice on a card's row, as Android's chip rows: its name, then its chips under it, with a divider
    /// under the row where another follows.
    private static func chipRow(_ name: String, _ chips: ChipStrip, divider under: Bool = true) -> UIView {
        let title = label(Fonts.font(16), Theme.label)
        title.text = name
        title.numberOfLines = 2
        let row = UIView()
        let divider = hairlineView()
        divider.isHidden = !under
        for v in [title, chips, divider] as [UIView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            row.addSubview(v)
        }
        NSLayoutConstraint.activate([
            title.leadingAnchor.constraint(equalTo: row.leadingAnchor, constant: Space.groupInset),
            title.trailingAnchor.constraint(equalTo: row.trailingAnchor, constant: -Space.groupInset),
            title.topAnchor.constraint(equalTo: row.topAnchor, constant: 14),
            chips.leadingAnchor.constraint(equalTo: row.leadingAnchor, constant: 8),
            chips.trailingAnchor.constraint(equalTo: row.trailingAnchor, constant: -8),
            chips.topAnchor.constraint(equalTo: title.bottomAnchor, constant: 8),
            chips.bottomAnchor.constraint(equalTo: row.bottomAnchor, constant: -12),
            divider.leadingAnchor.constraint(equalTo: title.leadingAnchor),
            divider.trailingAnchor.constraint(equalTo: row.trailingAnchor, constant: -Space.groupInset),
            divider.bottomAnchor.constraint(equalTo: row.bottomAnchor),
        ])
        return row
    }

    /// The modes' chips on a card, the same room above and below them.
    private static func modeRow(_ chips: ChipStrip) -> UIView {
        let holder = UIView()
        chips.translatesAutoresizingMaskIntoConstraints = false
        holder.addSubview(chips)
        NSLayoutConstraint.activate([
            chips.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: 8),
            chips.trailingAnchor.constraint(equalTo: holder.trailingAnchor, constant: -8),
            chips.topAnchor.constraint(equalTo: holder.topAnchor, constant: 12),
            chips.bottomAnchor.constraint(equalTo: holder.bottomAnchor, constant: -12),
        ])
        return GroupCard([holder])
    }

    private func change(mode: String, season: String) {
        guard AppearancePage.wear(mode: mode, season: season) else { return lay() }
        (UIApplication.shared.delegate as? AppDelegate)?.restyle(showing: AppearancePage())
    }
}

/// Which rows Home shows and in what order, as Android's: each shown row with its switch, held anywhere and
/// dragged to move, then the ones left out. Which rows are left out and where one goes are the core's.
final class HomeRowsPage: CardsPage {
    private let card = GroupCard()
    private var names: [String] = []
    private var from = 0
    private var to = 0

    override func viewDidLoad() {
        super.viewDidLoad()
        title = Say.homeRows
        let hold = UILongPressGestureRecognizer(target: self, action: #selector(held(_:)))
        card.addGestureRecognizer(hold)
        lay()
    }

    private func lay() {
        let d = takenJSON(nori_ios_home_rows()) as? [String: [String]] ?? [:]
        names = d["shown"] ?? []
        let row = { (name: String, on: Bool) -> GroupRow in
            let toggle = UISwitch()
            toggle.isOn = on
            toggle.onTintColor = Theme.switchOn
            toggle.addAction { [weak self] in
                name.withCString { nori_ios_home_row_set($0, toggle.isOn ? 1 : 0) }
                self?.changed()
            }
            return GroupRow(Say.homeRow(name), trailing: toggle)
        }
        card.set(names.map { row($0, true) } + (d["hidden"] ?? []).map { row($0, false) })
        set([GroupLabel(Say.holdToMove), card])
    }

    private func changed() {
        lay()
        NotificationCenter.default.post(name: .noriFavorites, object: nil)
    }

    /// The row under the finger follows it; those it passes step out of its way; let go, the core moves it.
    @objc private func held(_ g: UILongPressGestureRecognizer) {
        let rows = card.rows.arrangedSubviews
        let y = g.location(in: card.rows).y
        switch g.state {
        case .began:
            guard let i = rows.firstIndex(where: { $0.frame.contains(CGPoint(x: 1, y: y)) }), i < names.count else {
                g.state = .failed
                return
            }
            from = i
            to = i
            scrolls = false
            card.rows.bringSubviewToFront(rows[i])
            rows[i].backgroundColor = Theme.row
            rows[i].transform = CGAffineTransform(scaleX: 1.02, y: 1.02)
        case .changed:
            guard from < rows.count else { return }
            let held = rows[from], side = held.bounds.height
            held.transform = CGAffineTransform(translationX: 0, y: y - (CGFloat(from) + 0.5) * side).scaledBy(x: 1.02, y: 1.02)
            to = max(0, min(names.count - 1, Int(y / side)))
            UIView.animate(withDuration: Motion.plain ? 0 : 0.18) {
                for (i, r) in rows.enumerated() where i != self.from && i < self.names.count {
                    let shift = i > self.from && i <= self.to ? -side : i < self.from && i >= self.to ? side : 0
                    r.transform = CGAffineTransform(translationX: 0, y: shift)
                }
            }
        case .ended, .cancelled, .failed:
            scrolls = true
            if g.state == .ended, from != to {
                nori_ios_home_row_move(Int32(from), Int32(to))
                changed()
            } else {
                lay()
            }
        default:
            break
        }
    }
}

/// A season's tile: its paper with its kanji in its accent, and its name under it; the one worn ringed in
/// its accent, the others edged with a hairline.
final class SeasonTile: UIControl {
    private let picked: () -> Void

    init(_ season: Int, _ p: NoriPalette, chosen: Bool, picked: @escaping () -> Void) {
        self.picked = picked
        super.init(frame: .zero)
        let accent = UIColor(argb: p.accent)
        let paper = UIView()
        paper.backgroundColor = UIColor(argb: p.page)
        paper.layer.cornerRadius = Radius.tile
        paper.layer.borderWidth = chosen ? 2 : hairlineWidth
        paper.layer.borderColor = (chosen ? accent : Theme.hairline).cgColor
        let kanji = UIImageView(image: Glyph.seasons[season])
        kanji.tintColor = accent
        kanji.translatesAutoresizingMaskIntoConstraints = false
        paper.addSubview(kanji)
        let name = UILabel()
        name.text = Say.seasons[season].0
        name.font = Fonts.font(12, .medium, .caption1)
        name.textColor = chosen ? Theme.label : Theme.secondary
        let column = UIStackView(arrangedSubviews: [paper, name])
        column.axis = .vertical
        column.alignment = .center
        column.spacing = 6
        column.isUserInteractionEnabled = false
        column.translatesAutoresizingMaskIntoConstraints = false
        addSubview(column)
        NSLayoutConstraint.activate([
            column.topAnchor.constraint(equalTo: topAnchor),
            column.bottomAnchor.constraint(equalTo: bottomAnchor),
            column.leadingAnchor.constraint(equalTo: leadingAnchor),
            column.trailingAnchor.constraint(equalTo: trailingAnchor),
            paper.widthAnchor.constraint(equalTo: column.widthAnchor),
            paper.heightAnchor.constraint(equalToConstant: 72),
            kanji.centerXAnchor.constraint(equalTo: paper.centerXAnchor),
            kanji.centerYAnchor.constraint(equalTo: paper.centerYAnchor),
        ])
        addTarget(self, action: #selector(tap), for: .touchUpInside)
        isAccessibilityElement = true
        accessibilityLabel = Say.seasons[season].0
        accessibilityTraits = chosen ? [.button, .selected] : .button
    }

    required init?(coder: NSCoder) { fatalError() }

    @objc private func tap() { picked() }
}

/// The equalizer's curve, a point on it for each band: drawn from the core's samples, touched to choose
/// a band and drag it (a graphic one only up and down), or on a parametric curve to add a band there.
final class EqCurveView: UIView {
    var eq: [String: Any] = [:] { didSet { setNeedsDisplay() } }
    var chosen = -1 { didSet { setNeedsDisplay() } }
    /// A band touched (its index), dragged to a place across (0..1) and a gain, or a band to add there.
    var touched: ((Int) -> Void)?
    var dragged: ((Int, Float, Float) -> Void)?
    var added: ((Float, Float) -> Void)?
    private var held = -1

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = false
        contentMode = .redraw
        layer.cornerRadius = Radius.card
        isAccessibilityElement = true
        accessibilityLabel = Say.equalizer
    }

    required init?(coder: NSCoder) { fatalError() }

    private var on: Bool { eq["on"] as? Bool ?? false }
    private var reach: CGFloat { CGFloat(eq["reach"] as? Double ?? 15) }
    private var points: [[String: Any]] { eq["points"] as? [[String: Any]] ?? [] }
    private var plot: CGRect { bounds.insetBy(dx: 12, dy: 14) }

    private func xOf(_ x: Double) -> CGFloat { plot.minX + CGFloat(x) * plot.width }
    private func yOf(_ db: Double) -> CGFloat { plot.midY - CGFloat(db) / reach * plot.height / 2 }

    private func trace(_ samples: [Double], closed: Bool) -> UIBezierPath {
        let path = UIBezierPath()
        guard samples.count > 1 else { return path }
        for (i, db) in samples.enumerated() {
            let p = CGPoint(x: plot.minX + CGFloat(i) / CGFloat(samples.count - 1) * plot.width, y: yOf(min(max(db, -Double(reach)), Double(reach))))
            i == 0 ? path.move(to: p) : path.addLine(to: p)
        }
        if closed {
            path.addLine(to: CGPoint(x: plot.maxX, y: yOf(0)))
            path.addLine(to: CGPoint(x: plot.minX, y: yOf(0)))
            path.close()
        }
        return path
    }

    override func draw(_ rect: CGRect) {
        Theme.row.setFill()
        UIBezierPath(roundedRect: bounds, cornerRadius: Radius.card).fill()
        let ink = on ? Theme.accent : Theme.secondary
        Theme.hairline.setStroke()
        for db in [-12.0, 0, 12] {
            let line = UIBezierPath()
            line.move(to: CGPoint(x: plot.minX, y: yOf(db)))
            line.addLine(to: CGPoint(x: plot.maxX, y: yOf(db)))
            line.lineWidth = db == 0 ? 1 : hairlineWidth
            line.stroke()
        }
        let small: [NSAttributedString.Key: Any] = [.font: Fonts.digits(10), .foregroundColor: Theme.secondary]
        for mark in eq["marks"] as? [[String: Any]] ?? [] {
            let x = xOf(mark["x"] as? Double ?? 0)
            let line = UIBezierPath()
            line.move(to: CGPoint(x: x, y: plot.minY))
            line.addLine(to: CGPoint(x: x, y: plot.maxY))
            line.lineWidth = hairlineWidth
            line.stroke()
            ((mark["label"] as? String ?? "") as NSString).draw(at: CGPoint(x: x + 3, y: plot.maxY - 12), withAttributes: small)
        }
        let each = eq["each"] as? [[Double]] ?? []
        if chosen >= 0, chosen < each.count, on {
            ink.withAlphaComponent(0.22).setFill()
            trace(each[chosen], closed: true).fill()
        }
        let curve = eq["curve"] as? [Double] ?? []
        ink.withAlphaComponent(0.12).setFill()
        trace(curve, closed: true).fill()
        ink.setStroke()
        let line = trace(curve, closed: false)
        line.lineWidth = 2
        line.lineJoinStyle = .round
        line.stroke()
        for (i, pt) in points.enumerated() {
            let lit = on && (i == chosen || i == held)
            let r: CGFloat = lit ? 7 : 5
            let c = CGPoint(x: xOf(pt["x"] as? Double ?? 0), y: yOf(pt["db"] as? Double ?? 0))
            let dot = UIBezierPath(ovalIn: CGRect(x: c.x - r, y: c.y - r, width: r * 2, height: r * 2))
            (lit ? Theme.accent : Theme.label).setFill()
            dot.fill()
        }
    }

    /// Where `p` is on the curve: across (0..1) and dB, held to the curve's reach.
    private func place(_ p: CGPoint) -> (Float, Float) {
        let across = Float(min(max((p.x - plot.minX) / plot.width, 0), 1))
        let db = Float(min(max((plot.midY - p.y) / (plot.height / 2) * reach, -reach), reach))
        return (across, (db * 2).rounded() / 2)
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard on, let p = touches.first?.location(in: self) else { return }
        let near = points.enumerated().map { (i, pt) -> (Int, CGFloat) in
            (i, hypot(xOf(pt["x"] as? Double ?? 0) - p.x, yOf(pt["db"] as? Double ?? 0) - p.y))
        }.min { $0.1 < $1.1 }
        if let (i, d) = near, d < 28 {
            held = i
            touched?(i)
        } else if !(eq["graphic"] as? Bool ?? true) {
            let (across, db) = place(p)
            added?(across, db)
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard held >= 0, let p = touches.first?.location(in: self) else { return }
        let (across, db) = place(p)
        dragged?(held, across, db)
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) { held = -1; setNeedsDisplay() }
    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) { held = -1; setNeedsDisplay() }
}

/// The equalizer: graphic or parametric, its curve to touch, the chosen band in words and, for a
/// parametric band, its kind, side and width. While it is in sight and touched, the output runs its
/// short buffer so a change is heard at once.
final class EqualizerPage: UIViewController {
    private let toggle = UISwitch()
    private let stack = UIStackView()
    private let curve = EqCurveView()
    private let modeStrip = ChipStrip(spacing: 8, fit: true)
    private let words = label(Fonts.digits(13), Theme.secondary, lines: 2)
    private lazy var filter = GroupRow(Say.bandFilter, chevron: true) { [weak self] in self?.chooseFilter() }
    private lazy var channel = GroupRow(Say.bandChannel, chevron: true) { [weak self] in self?.chooseChannel() }
    private lazy var choices = GroupCard([filter, channel])
    private let remove = PillButton(Say.removeBand, nil, prominent: false)
    private let narrower = PillButton(Say.narrower, nil, prominent: false)
    private let wider = PillButton(Say.wider, nil, prominent: false)
    private lazy var bandRow = UIStackView(arrangedSubviews: [narrower, wider])
    private var eq: [String: Any] = [:]
    private var chosen = -1

    override func viewDidLoad() {
        super.viewDidLoad()
        title = Say.equalizer
        view.backgroundColor = Theme.background
        toggle.onTintColor = Theme.switchOn
        toggle.addTarget(self, action: #selector(switched), for: .valueChanged)
        stack.axis = .vertical
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        let scroll = UIScrollView()
        scroll.translatesAutoresizingMaskIntoConstraints = false
        scroll.delaysContentTouches = false
        let name = PageTitle(title ?? "", trailing: [toggle])
        name.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(name)
        view.addSubview(scroll)
        scroll.addSubview(stack)
        NSLayoutConstraint.activate([
            name.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            name.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            name.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            scroll.topAnchor.constraint(equalTo: name.bottomAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: scroll.leadingAnchor, constant: Space.gutter),
            stack.trailingAnchor.constraint(equalTo: scroll.trailingAnchor, constant: -Space.gutter),
            stack.topAnchor.constraint(equalTo: scroll.topAnchor, constant: 16),
            stack.bottomAnchor.constraint(equalTo: scroll.bottomAnchor, constant: -16),
            stack.widthAnchor.constraint(equalTo: scroll.widthAnchor, constant: -Space.gutter * 2),
        ])
        let edge = UnderEdge(Theme.background)
        edge.pin(in: view, under: name.bottomAnchor)
        edge.follow(scroll)
        guard takenJSON(nori_ios_equalizer()) is [String: Any] else {
            stack.addArrangedSubview(EmptyState(title: Say.noServer, detail: Say.noServerDetail))
            toggle.isEnabled = false
            return
        }
        modeStrip.set([Say.graphic, Say.parametric], chosen: 0)
        modeStrip.picked = { [weak self] i in self?.mode(i == 0 ? "GRAPHIC" : "PARAMETRIC") }
        let presets = PillButton(Say.presets, nil, prominent: false)
        presets.addTarget(self, action: #selector(presetsTapped), for: .touchUpInside)
        stack.addArrangedSubview(modeStrip)
        curve.heightAnchor.constraint(equalToConstant: 200).isActive = true
        curve.touched = { [weak self] i in self?.choose(i) }
        curve.dragged = { [weak self] i, across, db in self?.drag(i, across, db) }
        curve.added = { [weak self] across, db in self?.add(across, db) }
        stack.addArrangedSubview(curve)
        stack.addArrangedSubview(words)
        bandRow.spacing = 8
        bandRow.distribution = .fillEqually
        stack.addArrangedSubview(choices)
        remove.addTarget(self, action: #selector(removeTapped), for: .touchUpInside)
        remove.setTitleColor(.systemRed, for: .normal)
        narrower.addTarget(self, action: #selector(narrowerTapped), for: .touchUpInside)
        wider.addTarget(self, action: #selector(widerTapped), for: .touchUpInside)
        stack.addArrangedSubview(bandRow)
        stack.addArrangedSubview(remove)
        stack.addArrangedSubview(presets)
        paint()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        nori_ios_sound_page(0, 1)
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        nori_ios_sound_page(0, 0)
    }

    private var bands: [[String: Any]] { eq["bands"] as? [[String: Any]] ?? [] }
    private var isGraphic: Bool { eq["graphic"] as? Bool ?? true }

    /// Everything as the settings now hold them.
    private func paint() {
        guard let now = takenJSON(nori_ios_equalizer()) as? [String: Any] else { return }
        eq = now
        if chosen >= bands.count { chosen = -1 }
        let on = eq["on"] as? Bool ?? false
        toggle.isOn = on
        modeStrip.select(isGraphic ? 0 : 1, animated: true)
        curve.eq = eq
        curve.chosen = chosen
        if chosen >= 0 {
            let b = bands[chosen]
            words.text = Say.eqBand(b["label"] as? String ?? "", b["value"] as? String ?? "", kind: isGraphic ? nil : b["kind"] as? Int,
                                    width: b["width"] as? String ?? "", side: b["channel"] as? Int ?? 0, usesGain: b["usesGain"] as? Bool ?? true)
            words.textColor = on ? Theme.accent : Theme.label
        } else {
            words.text = isGraphic ? Say.eqHintGraphic : Say.eqHintParametric
            words.textColor = Theme.secondary
        }
        let editing = !isGraphic && chosen >= 0 && on
        choices.isHidden = !editing
        bandRow.isHidden = !editing
        remove.isHidden = !editing
        if editing {
            for (row, value) in [(filter, Say.bandKind(bands[chosen]["kind"] as? Int ?? 0)),
                                 (channel, Say.bandSide(bands[chosen]["channel"] as? Int ?? 0))] {
                row.value.isHidden = false
                row.value.text = value
                row.accessibilityValue = value
            }
        }
    }

    private func choose(_ i: Int) {
        chosen = i
        paint()
    }

    /// Band `i` set as `pos`, `gain` and what else it has, or as its editor changed it.
    private func set(_ i: Int, pos: Float? = nil, gain: Float? = nil, q: Float? = nil, kind: Int? = nil, channel: Int? = nil) {
        guard i >= 0, i < bands.count, i < (eq["points"] as? [[String: Any]] ?? []).count else { return }
        let b = bands[i]
        let point = (eq["points"] as? [[String: Any]] ?? [])[i]
        let changed = nori_ios_eq_point(UInt32(i), pos ?? Float(point["x"] as? Double ?? 0), gain ?? Float(b["gain"] as? Double ?? 0),
                                        q ?? Float(b["q"] as? Double ?? 1), Int32(kind ?? b["kind"] as? Int ?? 0), Int32(channel ?? b["channel"] as? Int ?? 0))
        if changed == 1 { paint() }
    }

    private func drag(_ i: Int, _ across: Float, _ db: Float) {
        chosen = i
        let gain = (bands[safe: i]?["usesGain"] as? Bool ?? true) ? db : nil
        set(i, pos: isGraphic ? nil : across, gain: gain)
    }

    private func add(_ across: Float, _ db: Float) {
        if nori_ios_eq_band(0, across, db) == 1 {
            chosen = bands.count
            paint()
        }
    }

    @objc private func switched() {
        _ = "eq".withCString { n in (toggle.isOn ? "true" : "false").withCString { v in nori_ios_set(n, v) } }
        paint()
    }

    private func mode(_ value: String) {
        chosen = -1
        _ = "eqMode".withCString { n in value.withCString { v in nori_ios_set(n, v) } }
        paint()
    }

    @objc private func narrowerTapped() { width(by: 1.25) }
    @objc private func widerTapped() { width(by: 0.8) }

    private func width(by factor: Double) {
        guard let q = bands[safe: chosen]?["q"] as? Double else { return }
        set(chosen, q: Float(q * factor))
    }

    private func chooseFilter() {
        guard let b = bands[safe: chosen] else { return }
        let i = chosen
        let sheet = Sheet(Say.bandFilter)
        for k in 0..<10 {
            sheet.add(Say.bandKind(k), checked: b["kind"] as? Int == k) { [weak self] in self?.set(i, kind: k) }
        }
        sheet.show(from: self)
    }

    private func chooseChannel() {
        guard let b = bands[safe: chosen] else { return }
        let i = chosen
        let sheet = Sheet(Say.bandChannel)
        for c in 0..<3 {
            sheet.add(Say.bandSide(c), checked: b["channel"] as? Int == c) { [weak self] in self?.set(i, channel: c) }
        }
        sheet.show(from: self)
    }

    @objc private func removeTapped() {
        guard bands.indices.contains(chosen) else { return }
        let i = chosen
        let sheet = Sheet(words.text ?? Say.removeBand)
        sheet.add(Say.removeBand, destructive: true) { [weak self] in
            if nori_ios_eq_band(UInt32(i), -1, 0) == 1 {
                self?.chosen = -1
                self?.paint()
            }
        }
        sheet.show(from: self)
    }

    @objc private func presetsTapped() {
        guard let kinds = takenJSON(nori_ios_presets()) as? [Int] else { return }
        let sheet = Sheet(Say.presets)
        for (i, kind) in kinds.enumerated() {
            sheet.add(Say.preset(kind)) { [weak self] in
                if nori_ios_preset(UInt32(i)) == 1 { self?.chosen = -1; self?.paint() }
            }
        }
        sheet.show(from: self)
    }
}
