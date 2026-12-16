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

/// The core counts listening by period and source. The headline borrows the first ranked cover.
final class StatsPage: CardsPage {
    private var token: UInt64 = 0
    private lazy var sketch = PageSketch(NORI_PAGE_STATS)
    /// How the server account's plays stood when first asked for; they are asked for once a visit of each
    /// profile.
    private var server: String?

    override func viewDidLoad() {
        super.viewDidLoad()
        title = Say.listening
        set([])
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
            return set([padded(EmptyState(title: u?.name ?? Say.noServer, detail: u?.reason ?? Say.noServerDetail), top: 40, bottom: 0)])
        }
        if let code = d["error"] as? Int {
            let said = Say.pageFailure(Int32(code), d["detail"] as? String)
            return set([padded(EmptyState(title: said.title, detail: said.detail), top: 40, bottom: 0)])
        }
        if let s = d["server"] as? String { server = s }
        let periods = d["periods"] as? [String] ?? []
        let sources = d["sources"] as? [String] ?? []
        let period = d["period"] as? String ?? ""
        let source = d["source"] as? String ?? ""
        let fromServer = source == "ServerAccount"
        var views: [UIView] = []

        let whose = ChipStrip()
        whose.set(sources.map(Say.statsChoice), chosen: sources.firstIndex(of: source) ?? 0)
        whose.picked = { [weak self] i in self?.read((period, sources[i])) }
        let when = ChipStrip()
        when.set(periods.map(Say.statsChoice), chosen: periods.firstIndex(of: period) ?? 0)
        when.picked = { [weak self] i in self?.read((periods[i], source)) }
        views += [padded(whose, top: 4, bottom: 4, sides: 0), padded(when, top: 4, bottom: 4, sides: 0)]

        let plays = label(Fonts.title(36), Theme.label)
        plays.text = "\(d["plays"] as? Int ?? 0)"
        let what = label(Fonts.font(16, .medium, .headline), Theme.secondary, lines: 0)
        what.text = Say.statsHeadline(server: fromServer, ms: d["ms"] as? Int ?? 0)
        let head = UIStackView(arrangedSubviews: [plays, what])
        head.axis = .vertical
        if fromServer {
            let note = label(Fonts.font(13, .regular, .footnote), Theme.secondary, lines: 0)
            note.text = Say.statsServerNote(server)
            head.addArrangedSubview(note)
            head.setCustomSpacing(6, after: what)
        }
        let songs = d["songs"] as? [[String: Any]] ?? []
        if let id = songs.compactMap({ $0["c"] as? String }).first(where: { !$0.isEmpty }) {
            let art = CoverView(plate: false)
            let side: CGFloat = 114
            art.widthAnchor.constraint(equalToConstant: side).isActive = true
            art.heightAnchor.constraint(equalToConstant: side).isActive = true
            let fade = CAGradientLayer()
            fade.frame = CGRect(x: 0, y: 0, width: side, height: side)
            fade.startPoint = CGPoint(x: 0, y: 0.5)
            fade.endPoint = CGPoint(x: 1, y: 0.5)
            fade.locations = [0.48, 0.64, 0.88, 1]
            fade.colors = [1, 0.82, 0.14, 0].map { UIColor(white: 0, alpha: $0).cgColor }
            art.layer.mask = fade
            art.show(id, points: side)
            let row = UIStackView(arrangedSubviews: [art, head])
            row.alignment = .center
            row.spacing = 8
            views.append(padded(row, top: 14, bottom: 14))
        } else {
            views.append(padded(head, top: 14, bottom: 14))
        }
        let tiles = (d["tiles"] as? [[String: Any]] ?? []).map { StatPlate(value: $0["n"] as? Int ?? 0, words: Say.statKind($0["k"] as? String ?? "")) }
        for row in [Array(tiles.prefix(3)), Array(tiles.dropFirst(3))] where !row.isEmpty {
            let line = UIStackView(arrangedSubviews: row)
            line.spacing = 8
            line.distribution = .fillEqually
            views.append(padded(line, top: 0, bottom: 8))
        }

        if let hour = d["hour"] as? Int {
            views.append(SectionTitle(Say.whenYouListen))
            let hours = (d["hours"] as? [NSNumber] ?? []).map { CGFloat($0.doubleValue) }
            views.append(padded(HourChart(hours), top: 0, bottom: 0))
            let habit = label(Fonts.font(14, .regular, .subheadline), Theme.secondary, lines: 0)
            habit.text = Say.statsHabit(hour: hour, weekday: d["weekday"] as? Int)
            views.append(padded(habit, top: 6, bottom: 0))
        }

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
            for (i, e) in rows.enumerated() {
                views.append(RankRow(rank: i + 1, title: e["t"] as? String ?? "", subtitle: sub(e), count: e["n"] as? Int ?? 0))
            }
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

/// A value and its unit in the listening summary.
private final class StatPlate: UIView {
    init(value: Int, words: String) {
        super.init(frame: .zero)
        let rule = UIView()
        rule.backgroundColor = Theme.hairline
        rule.translatesAutoresizingMaskIntoConstraints = false
        addSubview(rule)
        let number = label(Fonts.digits(22, .semibold), Theme.label)
        number.text = "\(value)"
        number.adjustsFontSizeToFitWidth = true
        number.minimumScaleFactor = 0.7
        let what = label(Fonts.font(12, .medium, .caption1), Theme.secondary)
        what.text = words
        let column = UIStackView(arrangedSubviews: [number, what])
        column.axis = .vertical
        column.spacing = 2
        column.translatesAutoresizingMaskIntoConstraints = false
        addSubview(column)
        NSLayoutConstraint.activate([
            rule.leadingAnchor.constraint(equalTo: leadingAnchor),
            rule.trailingAnchor.constraint(equalTo: trailingAnchor),
            rule.topAnchor.constraint(equalTo: topAnchor),
            rule.heightAnchor.constraint(equalToConstant: hairlineWidth),
            column.leadingAnchor.constraint(equalTo: leadingAnchor),
            column.trailingAnchor.constraint(equalTo: trailingAnchor),
            column.topAnchor.constraint(equalTo: topAnchor, constant: 12),
            column.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -12),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }
}

/// Twenty-four bars, drawn: the shape of a listening day says more than its busiest hour alone. The hours
/// are marked under them.
private final class HourChart: UIView {
    private let hours: [CGFloat]
    private static let tall: CGFloat = 96
    private static let ticks = [0, 6, 12, 18, 23]

    init(_ hours: [CGFloat]) {
        self.hours = hours
        super.init(frame: .zero)
        backgroundColor = .clear
        isOpaque = false
        isAccessibilityElement = false
        heightAnchor.constraint(equalToConstant: HourChart.tall + 20).isActive = true
    }

    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ rect: CGRect) {
        let step = bounds.width / 24
        let w = step * 0.72
        let track = Theme.page.veil(0.12)
        for (h, share) in hours.enumerated() {
            let x = CGFloat(h) * step
            track.setFill()
            UIBezierPath(roundedRect: CGRect(x: x, y: 0, width: w, height: HourChart.tall), cornerRadius: w / 2).fill()
            guard share > 0 else { continue }
            let tall = max(w, HourChart.tall * share)
            Theme.label.setFill()
            UIBezierPath(roundedRect: CGRect(x: x, y: HourChart.tall - tall, width: w, height: tall), cornerRadius: w / 2).fill()
        }
        let attributes: [NSAttributedString.Key: Any] = [.font: Fonts.font(11, .semibold, .caption2), .foregroundColor: Theme.secondary]
        for h in HourChart.ticks {
            let words = NSAttributedString(string: String(format: "%02d", h), attributes: attributes)
            let size = words.size()
            words.draw(at: CGPoint(x: min(bounds.width - size.width, max(0, CGFloat(h) * step + (w - size.width) / 2)), y: HourChart.tall + 4))
        }
    }
}

/// A place in a top list: its rank, what it is and the line under it, and how often it played.
private final class RankRow: UIView {
    init(rank: Int, title: String, subtitle: String, count: Int) {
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
