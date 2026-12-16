import UIKit

/// An artist's biography: four lines until a tap shows it whole, with More (Less) under it where it is
/// longer than that.
final class BioCell: UITableViewCell {
    static let id = "bio"
    static let lines = 4
    private let text = label(Fonts.font(15), Theme.label, lines: BioCell.lines)
    private let more = label(Fonts.font(13, .semibold, .footnote), Theme.secondary)

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = .clear
        selectionStyle = .none
        let column = UIStackView(arrangedSubviews: [text, more])
        column.axis = .vertical
        column.spacing = 4
        column.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(column)
        NSLayoutConstraint.activate([
            column.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: Space.gutter),
            column.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -Space.gutter),
            column.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 8),
            column.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -8),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    /// `width`: the table's, which the text is measured against for More.
    func show(_ words: String, whole: Bool, width: CGFloat, look: PageLook) {
        text.text = words
        text.numberOfLines = whole ? 0 : BioCell.lines
        text.textColor = look.ink
        more.textColor = look.quiet
        more.text = whole ? Say.less : Say.more
        let full = (words as NSString).boundingRect(with: CGSize(width: width - 2 * Space.gutter, height: .greatestFiniteMagnitude),
                                                     options: .usesLineFragmentOrigin, attributes: [.font: text.font as Any], context: nil).height
        more.isHidden = full <= text.font.lineHeight * CGFloat(BioCell.lines) + 1
    }
}

/// A list row: the cover (or the track number on an album), title and a quiet line; the hairline under
/// it starts at the title, except under a song. The song playing has its title in the accent. A song's marks
/// sit in columns of their own, as Android's rows: its download, then its seal at the edge, each in its
/// place whether or not the other is shown.
final class ItemCell: UITableViewCell {
    static let id = "item"
    let cover = CoverView()
    private let number = label(Fonts.digits(15), Theme.secondary)
    private let title = label(Fonts.font(16), Theme.label)
    private let detail = label(Fonts.font(13, .regular, .footnote), Theme.secondary)
    private let saved = UIImageView()
    private let mark = UIImageView(image: Glyph.sealedRow)
    /// "Asked": a jam guest's request the host has yet to take.
    private let asked = label(Fonts.font(12, .medium, .caption1), Theme.secondary)
    private let bar = UIProgressView(progressViewStyle: .bar)
    private let line = hairlineView()
    private var coverWidth: NSLayoutConstraint!
    private var rowHeight: NSLayoutConstraint!
    private var textStart: NSLayoutConstraint!

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = .clear
        let selected = UIView()
        selected.backgroundColor = Theme.page.veil(0.06)
        selectedBackgroundView = selected
        number.textAlignment = .center
        let text = UIStackView(arrangedSubviews: [title, detail])
        text.axis = .vertical
        text.spacing = 2
        asked.text = Say.asked
        let trail = UIStackView(arrangedSubviews: [asked, saved, mark])
        trail.spacing = 8
        trail.setContentHuggingPriority(.required, for: .horizontal)
        trail.setContentCompressionResistancePriority(.required, for: .horizontal)
        for v in [cover, number, text, trail, bar, line] as [UIView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview(v)
        }
        coverWidth = cover.widthAnchor.constraint(equalToConstant: 44)
        rowHeight = contentView.heightAnchor.constraint(greaterThanOrEqualToConstant: 60)
        textStart = text.leadingAnchor.constraint(equalTo: cover.trailingAnchor, constant: Space.row)
        NSLayoutConstraint.activate([
            cover.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: Space.gutter),
            cover.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
            coverWidth,
            cover.heightAnchor.constraint(equalTo: cover.widthAnchor),
            number.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: Space.gutter - 6),
            number.widthAnchor.constraint(equalToConstant: 30),
            number.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
            textStart,
            text.trailingAnchor.constraint(equalTo: trail.leadingAnchor, constant: -8),
            text.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
            text.topAnchor.constraint(greaterThanOrEqualTo: contentView.topAnchor, constant: 6),
            bar.leadingAnchor.constraint(equalTo: text.leadingAnchor),
            bar.trailingAnchor.constraint(equalTo: text.trailingAnchor),
            bar.topAnchor.constraint(equalTo: text.bottomAnchor, constant: 4),
            bar.heightAnchor.constraint(equalToConstant: 2),
            trail.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -Space.gutter),
            trail.centerYAnchor.constraint(equalTo: contentView.centerYAnchor),
            saved.widthAnchor.constraint(equalToConstant: 15),
            mark.widthAnchor.constraint(equalToConstant: 15),
            rowHeight,
            line.leadingAnchor.constraint(equalTo: text.leadingAnchor),
            line.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -Space.gutter),
            line.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    /// `numbered`: the album page's rows show the track number instead of a cover. `look`: the page's.
    func show(_ item: Item, numbered: Bool, current: Bool = false, look: PageLook = Theme.page, featured: Bool = false) {
        contentView.alpha = item.disabled ? 0.4 : 1
        isUserInteractionEnabled = !item.disabled
        title.numberOfLines = featured ? 2 : 1
        title.font = featured ? Fonts.font(18, .semibold, .headline) : Fonts.font(16, current ? .semibold : .medium)
        rowHeight.constant = featured ? 80 : 60
        let line: String
        switch item.kind {
        case "song" where item.progress != nil:
            let p = item.progress!
            line = Say.downloading(percent: p.percent, speed: p.speed, left: p.left)
        case "song" where item.downloadFailure != nil:
            let failure = item.downloadFailure!
            line = Say.downloadFailure(failure.kind, failure.detail)
        case "song":
            line = numbered ? (item.seconds > 0 ? Fmt.clock(ms: item.seconds * 1000) : "")
                : [item.subtitle, item.seconds > 0 ? Fmt.clock(ms: item.seconds * 1000) : ""].filter { !$0.isEmpty }.joined(separator: " · ")
        case "artist":
            line = item.count > 0 ? Say.albums(item.count) : ""
        case "playlist":
            line = item.count > 0 ? Say.songs(item.count) : item.subtitle
        case "genre":
            line = Say.songs(item.count)
        case "smart":
            line = ""
        default:
            line = item.subtitle
        }
        // With no second line (an album's own tracks) the cloud leads the title instead.
        let name: String = {
            if item.kind == "smart", item.title.isEmpty { return Say.smart(item.count) }
            if item.kind == "link" { return Say.link(item.title) }
            return item.title.isEmpty ? item.id : item.title
        }()
        title.attributedText = remoteText(name, remote: item.external && line.isEmpty, font: title.font,
                                          colour: current ? look.accent : look.ink)
        detail.attributedText = remoteText(line, remote: item.external && !line.isEmpty, font: detail.font, colour: look.quiet)
        number.textColor = current ? look.accent : look.quiet
        self.line.backgroundColor = look.hairline
        self.line.isHidden = featured || item.kind == "song"
        asked.textColor = look.quiet
        asked.isHidden = !Core.shared.isAsked(item)
        let song = item.kind == "song"
        saved.isHidden = !song
        saved.image = item.download == 2 ? Glyph.downloadedRow : item.download == 1 ? Glyph.downloadingRow : nil
        saved.tintColor = look.quiet
        mark.tintColor = look.accent
        mark.isHidden = !song || !asked.isHidden
        mark.alpha = Core.shared.rules.stars && Core.shared.isFavorite(item) ? 1 : 0
        bar.progressTintColor = look.ink
        bar.trackTintColor = look.veil(0.12)
        bar.isHidden = (item.progress?.percent ?? -1) < 0
        bar.progress = Float(max(0, item.progress?.percent ?? 0)) / 100
        detail.isHidden = line.isEmpty
        let bare = numbered || item.kind == "genre" || item.kind == "recent" || item.kind == "link"
        cover.isHidden = bare
        number.isHidden = !numbered
        number.text = item.track > 0 ? "\(item.track)" : ""
        let side: CGFloat = featured ? 64 : 44
        coverWidth.constant = bare ? 24 : side
        cover.layer.cornerRadius = item.kind == "artist" ? side / 2 : Radius.cover
        if !cover.isHidden {
            cover.show(item.cover, points: side)
            cover.showSource(item.mark)
        }
        accessoryType = .none
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        cover.cancel()
    }
}

/// `text`, led by the cloud when the item is a provider's (not in the library yet). The cloud comes first
/// so the text, not the mark, is what gets cut short.
func remoteText(_ text: String, remote: Bool, font: UIFont, colour: UIColor) -> NSAttributedString {
    let out = NSMutableAttributedString()
    if remote {
        let mark = NSTextAttachment()
        let side = font.pointSize + 1
        mark.image = Glyph.cloud(side)
        mark.bounds = CGRect(x: 0, y: (font.capHeight - side) / 2, width: side, height: side)
        out.append(NSAttributedString(attachment: mark))
        if !text.isEmpty { out.append(NSAttributedString(string: " ")) }
    }
    out.append(NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: colour]))
    return out
}

/// A print on a shelf or in a grid: an album, playlist, song or artist (round), its name and a quiet line;
/// or a mix's card.
final class CardCell: UICollectionViewCell {
    static let id = "card"
    let cover = CoverView()
    private let title = label(Fonts.font(14, .semibold, .subheadline), Theme.label)
    private let detail = label(Fonts.font(12.5, .regular, .caption1), Theme.secondary)
    private var mix: MixCard?
    private var mixKey = ""

    override init(frame: CGRect) {
        super.init(frame: frame)
        cover.layer.cornerRadius = Radius.cover
        for v in [cover, title, detail] {
            v.translatesAutoresizingMaskIntoConstraints = false
            contentView.addSubview(v)
        }
        NSLayoutConstraint.activate([
            cover.topAnchor.constraint(equalTo: contentView.topAnchor),
            cover.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            cover.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            cover.heightAnchor.constraint(equalTo: cover.widthAnchor),
            title.topAnchor.constraint(equalTo: cover.bottomAnchor, constant: 7),
            title.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            title.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            detail.topAnchor.constraint(equalTo: title.bottomAnchor, constant: 1),
            detail.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            detail.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func show(_ item: Item, width: CGFloat, look: PageLook) {
        contentView.alpha = item.disabled ? 0.4 : 1
        // A page answers twice as it opens (stored, then the server's): the same card stays, its covers
        // going on loading.
        let key = "\(item.id) \(item.count) \(item.covers) \(width)"
        if item.kind == "mix", mix != nil, mixKey == key { return }
        mix?.removeFromSuperview()
        mix = nil
        mixKey = key
        if item.kind == "mix" {
            let card = MixCard(item, width: width)
            card.frame = CGRect(x: 0, y: 0, width: width, height: MixCard.height(width))
            contentView.addSubview(card)
            mix = card
            cover.cancel()
            cover.isHidden = true
            title.text = nil
            detail.text = nil
            return
        }
        cover.isHidden = false
        title.text = item.title
        title.textColor = look.ink
        let line: String
        switch item.kind {
        case "artist": line = item.count > 0 ? Say.albums(item.count) : ""
        case "playlist": line = item.count > 0 ? Say.songs(item.count) : item.subtitle
        case "album" where item.subtitle.isEmpty: line = item.year > 0 ? "\(item.year)" : ""
        default: line = item.subtitle
        }
        detail.attributedText = remoteText(line, remote: item.external, font: detail.font, colour: look.quiet)
        title.textAlignment = item.kind == "artist" ? .center : .natural
        detail.textAlignment = title.textAlignment
        cover.layer.cornerRadius = item.kind == "artist" ? width / 2 : Radius.card
        cover.show(item.cover, points: width)
        cover.showSource(item.mark)
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        cover.cancel()
    }
}

/// A mix's covers as one square: four in a mosaic, or its one when it has fewer.
final class Collage: UIView {
    private var views: [CoverView] = []

    init(covers all: [String], side: CGFloat, placeholder: UIImageView? = nil) {
        super.init(frame: .zero)
        clipsToBounds = true
        // One mark for the whole mix, even when every request fails offline.
        if let placeholder {
            placeholder.center = CGPoint(x: side / 2, y: side / 2)
            addSubview(placeholder)
        }
        let covers = Array(all.prefix(all.count >= 4 ? 4 : 1))
        let half = covers.count == 4
        for (i, id) in covers.enumerated() {
            // No plates of their own: each picture fades in over what is behind the collage, with no seams between.
            let v = CoverView(plate: false)
            v.layer.cornerRadius = 0
            v.translatesAutoresizingMaskIntoConstraints = false
            addSubview(v)
            let f: CGFloat = half ? 0.5 : 1
            NSLayoutConstraint.activate([
                v.widthAnchor.constraint(equalTo: widthAnchor, multiplier: f),
                v.heightAnchor.constraint(equalTo: heightAnchor, multiplier: f),
                half && i % 2 == 1 ? v.trailingAnchor.constraint(equalTo: trailingAnchor) : v.leadingAnchor.constraint(equalTo: leadingAnchor),
                half && i >= 2 ? v.bottomAnchor.constraint(equalTo: bottomAnchor) : v.topAnchor.constraint(equalTo: topAnchor),
            ])
            v.show(id, points: half ? side / 2 : side) { [weak placeholder] in
                placeholder?.removeFromSuperview()
            }
            views.append(v)
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func removeFromSuperview() {
        views.forEach { $0.cancel() }
        super.removeFromSuperview()
    }
}

/// A mix on Home: a portrait card on the season's paper dyed with the mix's color (the core's
/// `mix_card_colours`), its covers a square on top running into that paper, and its name low on the paper,
/// over the end of the fade, in the card's own ink.
final class MixCard: UIView {
    static func height(_ width: CGFloat) -> CGFloat { width + 30 }

    init(_ item: Item, width: CGFloat) {
        super.init(frame: .zero)
        var dyed = NoriPalette()
        var light = Theme.look.light, dark = Theme.look.dark
        nori_ios_mix_card(item.id, &light, &dark, Theme.look.dark_theme, &dyed)
        let page = UIColor(argb: dyed.page), ink = UIColor(argb: dyed.ink)
        let seal = item.count == 0
        backgroundColor = seal ? UIColor(argb: 0xfffaf3e6) : page
        layer.cornerRadius = Radius.tile
        clipsToBounds = true
        let stamp = UIImageView(image: Glyph.draw(seal ? Iconoir.seal : Iconoir.sparks, width * (seal ? 0.46 : 0.32)))
        stamp.tintColor = seal ? UIColor(argb: 0xffbd3b24) : ink
        let art = Collage(covers: seal ? [] : item.covers, side: width, placeholder: stamp)
        art.frame = CGRect(x: 0, y: 0, width: width, height: width)
        // The covers rubbed out into the card's paper below their middle.
        let fade = CAGradientLayer()
        fade.frame = art.bounds
        fade.colors = [1, 0.84, 0.16, 0].map { UIColor.black.withAlphaComponent($0).cgColor }
        fade.locations = [0.52, 0.65, 0.87, 1]
        art.layer.mask = fade
        let name = label(Fonts.title(18, .headline), seal ? UIColor(argb: 0xff52281d) : ink, lines: 2)
        name.text = Say.mix(item.count)
        name.adjustsFontSizeToFitWidth = true
        name.minimumScaleFactor = 0.8
        let high = name.sizeThatFits(CGSize(width: width - 2 * Space.row, height: .greatestFiniteMagnitude)).height
        name.frame = CGRect(x: Space.row, y: MixCard.height(width) - Space.row - high, width: width - 2 * Space.row, height: high)
        for v in [art, name] { addSubview(v) }
        isUserInteractionEnabled = false
        isAccessibilityElement = true
        accessibilityLabel = name.text
        // The mix's page wears its first cover's colors, so the card takes them too once they are known.
        if !seal, Theme.coversTint, let first = item.covers.first {
            Core.shared.coverLook(first) { [weak self, weak name] look in
                guard let look else { return }
                let fade = Motion.plain ? 0 : 0.26
                UIView.animate(withDuration: fade) { self?.backgroundColor = look.page }
                if let name { UIView.transition(with: name, duration: fade, options: .transitionCrossDissolve, animations: { name.textColor = look.ink }) }
            }
        }
    }

    required init?(coder: NSCoder) { fatalError() }
}

/// A horizontal shelf of prints in one table row.
final class ShelfCell: UITableViewCell, UICollectionViewDataSource, UICollectionViewDelegateFlowLayout {
    static let id = "shelf"
    /// A print on a shelf; an album on an artist's shelf in the library is a little smaller.
    static let print: CGFloat = 128
    static let small: CGFloat = 112
    private static let words: CGFloat = 44
    static let mixWidth: CGFloat = 142

    /// The row's height for `items` printed `side` wide.
    static func height(_ items: [Item], side: CGFloat = print) -> CGFloat {
        items.allSatisfy { $0.kind == "mix" } && !items.isEmpty ? MixCard.height(mixWidth) : side + words
    }

    private let strip: UICollectionView
    private let layout: UICollectionViewFlowLayout
    private var stripHeight: NSLayoutConstraint!
    private var items: [Item] = []
    private var shelf = ""
    private var side = ShelfCell.print
    private var look = Theme.page
    var picked: ((Item) -> Void)?
    var held: ((Item) -> Void)?

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        let layout = UICollectionViewFlowLayout()
        self.layout = layout
        layout.scrollDirection = .horizontal
        layout.minimumLineSpacing = Space.row
        layout.sectionInset = UIEdgeInsets(top: 0, left: Space.gutter, bottom: 0, right: Space.gutter)
        strip = UICollectionView(frame: .zero, collectionViewLayout: layout)
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = .clear
        selectionStyle = .none
        strip.backgroundColor = .clear
        strip.showsHorizontalScrollIndicator = false
        strip.register(CardCell.self, forCellWithReuseIdentifier: CardCell.id)
        strip.dataSource = self
        strip.delegate = self
        strip.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(strip)
        stripHeight = strip.heightAnchor.constraint(equalToConstant: ShelfCell.print + ShelfCell.words)
        NSLayoutConstraint.activate([
            strip.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            strip.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            strip.topAnchor.constraint(equalTo: contentView.topAnchor),
            stripHeight,
            contentView.bottomAnchor.constraint(equalTo: strip.bottomAnchor),
        ])
        strip.addGestureRecognizer(UILongPressGestureRecognizer(target: self, action: #selector(pressed(_:))))
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Shows `items` as shelf `shelf`. The same shelf's newer answer moves the covers it kept to their
    /// places and lets the others come and go (Android's `itemMotion`); another shelf starts afresh.
    func show(_ items: [Item], shelf: String, side: CGFloat = ShelfCell.print, look: PageLook) {
        let old = self.items
        let same = shelf == self.shelf && side == self.side && look == self.look
        self.items = items
        self.shelf = shelf
        self.side = side
        self.look = look
        let height = ShelfCell.height(items, side: side)
        stripHeight.constant = height
        let mixes = items.first?.kind == "mix"
        layout.itemSize = CGSize(width: mixes ? ShelfCell.mixWidth : side, height: height)
        guard same, !Motion.plain, let moves = ShelfCell.moves(from: old.map(\.id), to: items.map(\.id)) else {
            strip.reloadData()
            if !same { strip.setContentOffset(.zero, animated: false) }
            return
        }
        if old.map(\.id) == items.map(\.id) {
            refreshVisible()
            return
        }
        strip.performBatchUpdates({
            strip.deleteItems(at: moves.gone.map { IndexPath(item: $0, section: 0) })
            strip.insertItems(at: moves.new.map { IndexPath(item: $0, section: 0) })
            for (from, to) in moves.kept where from != to {
                strip.moveItem(at: IndexPath(item: from, section: 0), to: IndexPath(item: to, section: 0))
            }
        }, completion: { [weak self] _ in self?.refreshVisible() })
    }

    /// The cards on screen drawn again from `items`: a kept card's words may have changed.
    private func refreshVisible() {
        for path in strip.indexPathsForVisibleItems where path.item < items.count {
            let item = items[path.item]
            (strip.cellForItem(at: path) as? CardCell)?.show(item, width: item.kind == "mix" ? ShelfCell.mixWidth : side, look: look)
        }
    }

    /// How the ids `from` become `to`: the old places gone, the new places added, and each kept id's old
    /// and new place. Nil when either repeats an id, which a move can't follow.
    static func moves(from: [String], to: [String]) -> (gone: [Int], new: [Int], kept: [(Int, Int)])? {
        let was = Dictionary(from.enumerated().map { ($1, $0) }, uniquingKeysWith: { a, _ in a })
        let now = Dictionary(to.enumerated().map { ($1, $0) }, uniquingKeysWith: { a, _ in a })
        guard was.count == from.count, now.count == to.count else { return nil }
        let gone = from.indices.filter { now[from[$0]] == nil }
        let new = to.indices.filter { was[to[$0]] == nil }
        let kept = from.indices.compactMap { i in now[from[i]].map { (i, $0) } }
        return (gone, new, kept)
    }

    func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int { items.count }

    func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
        let cell = collectionView.dequeueReusableCell(withReuseIdentifier: CardCell.id, for: indexPath) as! CardCell
        let item = items[indexPath.item]
        cell.show(item, width: item.kind == "mix" ? ShelfCell.mixWidth : side, look: look)
        return cell
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        if !items[indexPath.item].disabled { picked?(items[indexPath.item]) }
    }

    @objc private func pressed(_ g: UILongPressGestureRecognizer) {
        guard g.state == .began, let path = strip.indexPathForItem(at: g.location(in: strip)) else { return }
        if !items[path.item].disabled { held?(items[path.item]) }
    }
}

/// A section's title over its rows, as `SectionTitle` draws it; with an arrow, it opens the section in full.
final class SectionHeading: UITableViewHeaderFooterView {
    static let id = "heading"
    let title = SectionTitle()

    override init(reuseIdentifier: String?) {
        super.init(reuseIdentifier: reuseIdentifier)
        backgroundView = UIView()
        title.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(title)
        NSLayoutConstraint.activate([
            title.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            title.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            title.topAnchor.constraint(equalTo: contentView.topAnchor),
            title.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }
}

/// Two prints side by side, for the grids.
final class PairCell: UITableViewCell {
    static let id = "pair"
    private let left = CardButton()
    private let right = CardButton()
    var picked: ((Item) -> Void)?
    var held: ((Item) -> Void)?

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = .clear
        selectionStyle = .none
        let row = UIStackView(arrangedSubviews: [left, right])
        row.axis = .horizontal
        row.alignment = .fill
        row.distribution = .fillEqually
        row.spacing = Space.row
        row.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: Space.gutter),
            row.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -Space.gutter),
            row.topAnchor.constraint(equalTo: contentView.topAnchor),
            row.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -Space.row),
        ])
        for b in [left, right] {
            b.addTarget(self, action: #selector(tapped(_:)), for: .touchUpInside)
            b.addGestureRecognizer(UILongPressGestureRecognizer(target: self, action: #selector(pressed(_:))))
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    static func width(in row: CGFloat) -> CGFloat { (row - Space.gutter * 2 - Space.row) / 2 }

    /// The row's height: a print and its words, or a mix's card.
    static func height(in row: CGFloat, mixes: Bool) -> CGFloat {
        let side = width(in: row)
        return (mixes ? MixCard.height(side) : side + 44) + Space.row
    }

    func show(_ a: Item, _ b: Item?, in row: CGFloat, look: PageLook) {
        let side = PairCell.width(in: row)
        left.show(a, width: side, look: look)
        // Keep both columns in the stack when the last print stands alone.
        right.alpha = b == nil ? 0 : 1
        if let b { right.show(b, width: side, look: look) }
    }

    @objc private func tapped(_ b: CardButton) {
        if let item = b.item { picked?(item) }
    }

    @objc private func pressed(_ g: UILongPressGestureRecognizer) {
        guard g.state == .began, let item = (g.view as? CardButton)?.item else { return }
        held?(item)
    }
}

/// A print that is a button, in a grid.
final class CardButton: UIControl {
    private let card = CardCell(frame: .zero)
    private(set) var item: Item?

    override init(frame: CGRect) {
        super.init(frame: frame)
        card.isUserInteractionEnabled = false
        card.translatesAutoresizingMaskIntoConstraints = false
        addSubview(card)
        NSLayoutConstraint.activate([
            card.leadingAnchor.constraint(equalTo: leadingAnchor),
            card.trailingAnchor.constraint(equalTo: trailingAnchor),
            card.topAnchor.constraint(equalTo: topAnchor),
            card.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    override var isHighlighted: Bool {
        didSet { alpha = isHighlighted ? 0.6 : 1 }
    }

    func show(_ item: Item, width: CGFloat, look: PageLook) {
        self.item = item
        isUserInteractionEnabled = !item.disabled
        card.show(item, width: width, look: look)
        accessibilityLabel = item.kind == "mix" ? Say.mix(item.count) : item.title
        isAccessibilityElement = true
        accessibilityTraits = .button
    }
}
