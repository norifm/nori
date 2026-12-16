import UIKit

/// Listening stats belongs beside the page title. Clearing history takes a separate choice.
final class HistoryPage: PageController {
    init() { super.init(kind: NORI_PAGE_HISTORY, title: Say.history) }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        let stats = GlyphButton(Glyph.draw(Iconoir.statsUpSquare, 22), Say.listeningStats, side: 44)
        stats.tapped = { [weak self] in
            self?.navigationController?.pushViewController(StatsPage(), animated: true)
        }
        let more = GlyphButton(Glyph.moreSmall, Say.more, side: 44)
        more.tapped = { [weak self] in
            guard let self = self else { return }
            let sheet = Sheet(Say.history)
            sheet.add(Say.clearHistory, glyph: Glyph.draw(Iconoir.trash, 20), destructive: true) { [weak self] in
                DispatchQueue.global(qos: .userInitiated).async {
                    let done = nori_ios_history_clear() != 0
                    DispatchQueue.main.async { done ? self?.reload() : Toast.show(Say.failed) }
                }
            }
            sheet.show(from: self)
        }
        nameEnd = [stats, more]
    }
}

/// The core counts listening by period and source. The covers belong to the selected period.
final class StatsPage: CardsPage {
    private var token: UInt64 = 0
    private lazy var sketch = PageSketch(NORI_PAGE_STATS)
    /// How the server account's plays stood when first asked for; they are asked for once a visit of each
    /// profile.
    private var server: String?
    private var sourceMenu: (() -> Void)?
    @objc private func chooseSource() { sourceMenu?() }

    override func viewDidLoad() {
        super.viewDidLoad()
        set([PageTitle(Say.listening)])
        sketch?.wait(in: view, below: column, look: Theme.page)
        read(nil)
        NotificationCenter.default.addObserver(self, selector: #selector(opened), name: .noriOpened, object: nil)
    }

    /// Another profile opened: its stats, its server's plays asked for again.
    @objc private func opened() {
        server = nil
        read(nil)
    }

    deinit {
        if token != 0 { Core.shared.forget(token) }
    }

    /// Reads the stats of `choice` (period and source, by the core's names); none: those the page opens on.
    private func read(_ choice: (period: String, source: String)?) {
        if token != 0 { Core.shared.forget(token) }
        let arg = choice.map { "\($0.period)\n\($0.source)\n\($0.source == "ServerAccount" && server == nil ? 1 : 0)" } ?? ""
        token = Core.shared.read(NORI_PAGE_STATS, arg) { [weak self] a in self?.show(a.raw) }
    }

    private func show(_ d: [String: Any]) {
        defer { sketch?.finish(Array(column.arrangedSubviews.dropFirst())) }
        if d["closed"] != nil {
            let u = Core.shared.unopened
            return set([PageTitle(Say.listening), padded(EmptyState(title: u?.name ?? Say.noServer, detail: u?.reason ?? Say.noServerDetail), top: 40, bottom: 0)])
        }
        if let code = d["error"] as? Int {
            let said = Say.pageFailure(Int32(code), d["detail"] as? String)
            return set([PageTitle(Say.listening), padded(EmptyState(title: said.title, detail: said.detail), top: 40, bottom: 0)])
        }
        if let s = d["server"] as? String { server = s }
        let periods = d["periods"] as? [String] ?? []
        let sources = d["sources"] as? [String] ?? []
        let period = d["period"] as? String ?? ""
        let source = d["source"] as? String ?? ""
        let fromServer = source == "ServerAccount"
        var views: [UIView] = []

        let sourceButton = UIButton(type: .system)
        sourceButton.setTitle(Say.statsChoice(source), for: .normal)
        sourceButton.titleLabel?.font = Fonts.font(14, .medium, .subheadline)
        sourceButton.setImage(Glyph.draw(Iconoir.navArrowDown, 16).withRenderingMode(.alwaysTemplate), for: .normal)
        sourceButton.semanticContentAttribute = .forceRightToLeft
        sourceButton.tintColor = Theme.secondary
        sourceButton.heightAnchor.constraint(equalToConstant: 44).isActive = true
        sourceButton.addTarget(self, action: #selector(chooseSource), for: .touchUpInside)
        sourceMenu = { [weak self] in
            guard let self = self else { return }
            let sheet = Sheet(Say.listening)
            for item in sources {
                sheet.add(Say.statsChoice(item), checked: item == source) { [weak self] in self?.read((period, item)) }
            }
            sheet.show(from: self)
        }
        views.append(PageTitle(Say.listening, trailing: [sourceButton]))
        let when = ChipStrip()
        when.set(periods.map(Say.statsChoice), chosen: periods.firstIndex(of: period) ?? 0)
        when.picked = { [weak self] i in self?.read((periods[i], source)) }
        views.append(padded(when, top: 4, bottom: 4, sides: 0))

        let head = UIStackView()
        head.axis = .vertical
        head.spacing = 3
        let plays = label(Fonts.title(28), Theme.label, lines: 2)
        plays.text = Say.statsPlays(d["plays"] as? Int ?? 0)
        plays.adjustsFontSizeToFitWidth = true
        plays.minimumScaleFactor = 0.72
        head.addArrangedSubview(plays)
        if !fromServer {
            let time = label(Fonts.font(15), Theme.label, lines: 0)
            time.text = Say.statsTime(d["ms"] as? Int ?? 0)
            head.addArrangedSubview(time)
        }
        var music: [String] = []
        var activity: [String] = []
        var active = false
        for tile in d["tiles"] as? [[String: Any]] ?? [] {
            guard let kind = tile["k"] as? String, let n = tile["n"] as? Int else { continue }
            let words = Say.statsCount(kind, n)
            if ["Songs", "Artists", "Albums"].contains(kind) {
                music.append(words)
            } else {
                activity.append(words)
                active = active || n > 0
            }
        }
        let songs = d["songs"] as? [[String: Any]] ?? []
        var ids: [String] = []
        for song in songs {
            guard let id = song["c"] as? String, !id.isEmpty, !ids.contains(id) else { continue }
            ids.append(id)
            if ids.count == 3 { break }
        }
        if !music.isEmpty {
            let count = label(Fonts.font(15), Theme.secondary, lines: 0)
            count.text = music.joined(separator: ids.isEmpty ? "  ·  " : "\n")
            head.addArrangedSubview(count)
        }
        let summary = UIStackView(arrangedSubviews: [head])
        summary.alignment = .center
        summary.spacing = Space.row
        if !ids.isEmpty {
            let fan = TopCovers(ids)
            summary.addArrangedSubview(fan)
            let half = fan.widthAnchor.constraint(equalTo: summary.widthAnchor, multiplier: 0.46)
            half.priority = .defaultHigh
            half.isActive = true
        }
        views.append(padded(summary, top: 16, bottom: 18))
        let rule = UIView()
        rule.backgroundColor = Theme.hairline
        rule.heightAnchor.constraint(equalToConstant: hairlineWidth).isActive = true
        views.append(padded(rule, top: 0, bottom: 0))
        var day: [UIView] = []
        if d["hour"] is Int || active {
            day.append(SectionTitle(Say.whenYouListen))
            if let hour = d["hour"] as? Int {
                let hours = (d["hours"] as? [NSNumber] ?? []).map { CGFloat($0.doubleValue) }
                if let weekday = Say.statsDay(d["weekday"] as? Int) {
                    let habit = label(Fonts.font(14, .regular, .subheadline), Theme.secondary, lines: 0)
                    habit.text = weekday
                    day.append(padded(habit, top: 0, bottom: 8))
                }
                day.append(padded(HourChart(hours, peak: hour), top: 0, bottom: 0))
            }
            let details = label(Fonts.font(14), Theme.secondary, lines: 0)
            details.text = activity.joined(separator: "  ·  ")
            day.append(padded(details, top: 6, bottom: 0))
        }
        if songs.isEmpty { views += day }
        let timed = { (e: [String: Any]) in fromServer ? "" : Fmt.clock(ms: e["ms"] as? Int ?? 0) }
        let lists: [(String, String, ([String: Any]) -> String)] = [
            (Say.topSongs, "songs", { $0["s"] as? String ?? "" }),
            (Say.topArtists, "artists", timed),
            (Say.topAlbums, "albums", { _ in "" }),
            (Say.topGenres, "genres", { _ in "" }),
        ]
        for (title, key, sub) in lists {
            let rows = d[key] as? [[String: Any]] ?? []
            guard !rows.isEmpty else { continue }
            views.append(SectionTitle(title))
            let artwork = rows.contains { !(($0["c"] as? String) ?? "").isEmpty }
            for (i, e) in rows.enumerated() {
                views.append(RankRow(rank: i + 1, artist: key == "artists", cover: artwork ? e["c"] as? String ?? "" : nil, title: e["t"] as? String ?? "", subtitle: sub(e), count: e["n"] as? Int ?? 0))
            }
            if key == "songs" { views += day }
        }
        if fromServer {
            let note = label(Fonts.font(13, .regular, .footnote), Theme.secondary, lines: 0)
            note.text = Say.statsServerNote(server)
            let warning = server == "Unavailable" || server == "Unreached"
            views.insert(padded(note, top: 12, bottom: 4), at: warning ? 2 : views.count)
        }
        set(views)
    }

    /// `v` inset by the gutter at its sides.
    private func padded(_ v: UIView, top: CGFloat, bottom: CGFloat, sides: CGFloat = Space.gutter) -> UIView {
        let box = UIView()
        v.translatesAutoresizingMaskIntoConstraints = false
        box.addSubview(v)
        NSLayoutConstraint.activate([
            v.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: sides),
            v.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -sides),
            v.topAnchor.constraint(equalTo: box.topAnchor, constant: top),
            v.bottomAnchor.constraint(equalTo: box.bottomAnchor, constant: -bottom),
        ])
        return box
    }
}

/// Reserve the rotated corners inside the gutter and put the highest rank in front.
private final class TopCovers: UIView {
    private let covers: [CoverView]

    init(_ ids: [String]) {
        covers = ids.map { id in
            let art = CoverView()
            art.layer.cornerRadius = Radius.card
            art.layer.borderColor = Theme.background.cgColor
            art.layer.borderWidth = 2
            art.show(id, points: 148)
            return art
        }
        super.init(frame: .zero)
        covers.reversed().forEach(addSubview)
        widthAnchor.constraint(lessThanOrEqualToConstant: 172).isActive = true
        heightAnchor.constraint(equalTo: widthAnchor, multiplier: 1 - CGFloat(ids.count - 1) * 0.13).isActive = true
    }

    required init?(coder: NSCoder) { fatalError() }

    override func layoutSubviews() {
        super.layoutSubviews()
        let side = bounds.height * (covers.count == 1 ? 1 : 0.86)
        for (i, art) in covers.enumerated() {
            let place = CGFloat(i) - CGFloat(covers.count - 1) / 2
            art.bounds = CGRect(x: 0, y: 0, width: side, height: side)
            art.center = CGPoint(x: bounds.midX + bounds.width * 0.13 * place, y: bounds.midY)
            art.transform = CGAffineTransform(rotationAngle: place * 11 * .pi / 180)
        }
    }
}

private final class HourChart: UIView {
    private let hours: [CGFloat]
    private let peak: Int

    init(_ hours: [CGFloat], peak: Int) {
        self.hours = hours
        self.peak = peak
        super.init(frame: .zero)
        isOpaque = false
        isAccessibilityElement = true
        accessibilityLabel = Say.statsHour(peak)
        heightAnchor.constraint(equalToConstant: 114).isActive = true
    }

    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ rect: CGRect) {
        guard hours.count == 24, hours.indices.contains(peak) else { return }
        let step = bounds.width / 24
        func x(_ h: Int) -> CGFloat { (CGFloat(h) + 0.5) * step }
        let bottom: CGFloat = 92
        func y(_ h: Int) -> CGFloat { bottom - 66 * hours[h] }
        // Zero slopes at extrema keep the curve within the observed values.
        func slope(_ i: Int) -> CGFloat {
            guard i > 0, i < 23 else { return 0 }
            let a = y(i) - y(i - 1), b = y(i + 1) - y(i)
            return a * b > 0 ? 2 * a * b / (a + b) : 0
        }
        let path = UIBezierPath()
        path.move(to: CGPoint(x: x(0), y: y(0)))
        for i in 1...23 {
            path.addCurve(to: CGPoint(x: x(i), y: y(i)),
                controlPoint1: CGPoint(x: x(i - 1) + step / 3, y: y(i - 1) + slope(i - 1) / 3),
                controlPoint2: CGPoint(x: x(i) - step / 3, y: y(i) - slope(i) / 3))
        }
        Theme.accent.setStroke()
        path.lineWidth = 2
        path.stroke()
        path.addLine(to: CGPoint(x: x(23), y: bottom))
        path.addLine(to: CGPoint(x: x(0), y: bottom))
        Theme.accent.withAlphaComponent(0.10).setFill()
        path.fill()
        let guide = UIBezierPath()
        guide.move(to: CGPoint(x: x(peak), y: y(peak)))
        guide.addLine(to: CGPoint(x: x(peak), y: bottom))
        Theme.accent.withAlphaComponent(0.3).setStroke()
        guide.stroke()
        let hour = NSAttributedString(string: String(format: "%02d:00", peak),
            attributes: [.font: Fonts.digits(13, .semibold), .foregroundColor: Theme.accent])
        hour.draw(at: CGPoint(x: min(bounds.width - hour.size().width, max(0, x(peak) - hour.size().width / 2)), y: 0))
        Theme.accent.setFill()
        UIBezierPath(ovalIn: CGRect(x: x(peak) - 3, y: y(peak) - 3, width: 6, height: 6)).fill()
        let attributes: [NSAttributedString.Key: Any] = [.font: Fonts.digits(11), .foregroundColor: Theme.secondary]
        for h in [0, 6, 12, 18, 23] {
            let words = NSAttributedString(string: String(format: "%02d", h), attributes: attributes)
            words.draw(at: CGPoint(x: min(bounds.width - words.size().width, max(0, x(h) - words.size().width / 2)), y: bottom + 5))
        }
    }
}

/// A place in a top list: its rank, what it is and the line under it, and how often it played.
private final class RankRow: UIView {
    init(rank: Int, artist: Bool, cover: String?, title: String, subtitle: String, count: Int) {
        super.init(frame: .zero)
        let number = label(Fonts.digits(15, .semibold), Theme.secondary)
        number.text = "\(rank)"
        number.textAlignment = .center
        let name = label(Fonts.font(16), Theme.label)
        name.text = title
        let under = label(Fonts.font(13, .regular, .footnote), Theme.secondary)
        under.text = subtitle
        under.isHidden = subtitle.isEmpty
        let text = UIStackView(arrangedSubviews: [name, under])
        text.axis = .vertical
        text.spacing = 2
        let plays = label(Fonts.digits(14), Theme.secondary)
        plays.text = "\(count)"
        plays.setContentHuggingPriority(.required, for: .horizontal)
        plays.setContentCompressionResistancePriority(.required, for: .horizontal)
        let row = UIStackView(arrangedSubviews: [number, text, plays])
        if let cover = cover {
            let art = CoverView()
            art.layer.cornerRadius = artist ? 21 : Radius.cover
            art.widthAnchor.constraint(equalToConstant: 42).isActive = true
            art.heightAnchor.constraint(equalToConstant: 42).isActive = true
            if !cover.isEmpty { art.show(cover, points: 42) }
            row.insertArrangedSubview(art, at: 1)
        }
        row.alignment = .center
        row.spacing = Space.row
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        NSLayoutConstraint.activate([
            number.widthAnchor.constraint(equalToConstant: 24),
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Space.gutter - 4),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -Space.gutter),
            row.topAnchor.constraint(equalTo: topAnchor),
            row.bottomAnchor.constraint(equalTo: bottomAnchor),
            heightAnchor.constraint(greaterThanOrEqualToConstant: 52),
        ])
        isAccessibilityElement = true
        accessibilityLabel = [title, subtitle, "\(count)"].filter { !$0.isEmpty }.joined(separator: ", ")
    }

    required init?(coder: NSCoder) { fatalError() }
}
