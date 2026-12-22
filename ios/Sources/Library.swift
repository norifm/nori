import UIKit

/// The library, as Android's: a strip of chips for its sections and the one chosen below it, the places it
/// keeps (Favorites, Downloads, History) beside its title, and the list's bar of order, filter and Shuffle.
final class LibraryPage: UIViewController {
    /// Each chip with the core's LibrarySection it is, and the page it reads.
    private static let all: [(String, Int, Int32)] = [
        (Say.searchAll, 12, NORI_PAGE_LIBRARY),
        (Say.albumsTitle, 0, NORI_PAGE_ALBUMS),
        (Say.artists, 2, NORI_PAGE_ARTISTS),
        (Say.songsTitle, 3, NORI_PAGE_SONGS),
        (Say.playlists, 4, NORI_PAGE_PLAYLISTS),
        (Say.genres, 7, NORI_PAGE_GENRES),
        (Say.folders, 9, NORI_PAGE_FOLDERS),
        (Say.stations, 10, NORI_PAGE_RADIO),
    ]
    /// The chips the open profile has (a jam guest's: the host's albums, artists, songs and genres).
    private var chips: [(String, Int, Int32)] = []
    private static let kept = "nori.library.section"
    private var shown: PageController?
    /// The title, the chips and the list's bar, on the page's paper; the rows pass under it.
    private var pinned: UIView?
    private var edge: UIView?

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Theme.background
        NotificationCenter.default.addObserver(self, selector: #selector(lay), name: .noriOpened, object: nil)
        lay()
    }

    @objc private func lay() {
        let sections = Core.shared.rules.sections
        chips = LibraryPage.all.filter { sections.contains($0.1) }
        let picked = UserDefaults.standard.integer(forKey: LibraryPage.kept)
        show(chips.firstIndex { $0.2 == Int32(picked) } ?? 0)
    }

    /// Shows chip `i`'s section under the strip and the places.
    private func show(_ i: Int) {
        shown?.willMove(toParent: nil)
        shown?.view.removeFromSuperview()
        shown?.removeFromParent()
        pinned?.removeFromSuperview()
        edge?.removeFromSuperview()
        guard chips.indices.contains(i) else { return }
        let (name, _, kind) = chips[i]
        UserDefaults.standard.set(Int(kind), forKey: LibraryPage.kept)
        // All's Random order shuffles by a seed of each opening: a star or a refresh keeps its order.
        let seed = kind == NORI_PAGE_LIBRARY ? String(UInt64.random(in: 1...UInt64.max)) : ""
        let page = PageController(kind: kind, arg: seed, title: name)
        page.top = { PageController.noHeader }
        // A shelf's section opens as its chip does, with its own order and bar. After the tap is done:
        // the switch lets go of the page whose row was tapped.
        page.opensSection = { [weak self] section in
            guard let self, let at = self.chips.firstIndex(where: { $0.2 == section }) else { return false }
            DispatchQueue.main.async { [weak self] in self?.show(at) }
            return true
        }
        let head = page.sized(self.head(chosen: i, page: page))
        page.additionalSafeAreaInsets.top = head.frame.height
        addChild(page)
        page.view.frame = view.bounds
        page.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(page.view)
        page.didMove(toParent: self)
        page.tableView.tableHeaderView = kind == NORI_PAGE_PLAYLISTS ? page.sized(playlistTools(page))
            : kind == NORI_PAGE_RADIO ? page.sized(stationTools(page)) : PageController.noHeader
        let status = UIApplication.shared.statusBarFrame.height
        let plate = UIView(frame: CGRect(x: 0, y: 0, width: view.bounds.width, height: status + head.frame.height))
        plate.backgroundColor = Theme.background
        plate.autoresizingMask = .flexibleWidth
        head.frame.origin.y = status
        plate.addSubview(head)
        view.addSubview(plate)
        pinned = plate
        let soft = UnderEdge(Theme.background)
        soft.frame = CGRect(x: 0, y: plate.frame.maxY, width: view.bounds.width, height: UnderEdge.height)
        soft.autoresizingMask = .flexibleWidth
        view.addSubview(soft)
        soft.follow(page.tableView)
        edge = soft
        shown = page
    }

    /// The title with its places, the strip of chips and, for a list with orders, its [SortBar]: the
    /// albums' with Favorites where the profile has favorites, Shuffle where the account's own library is.
    private func head(chosen: Int, page: PageController) -> UIView {
        let kind = page.kind
        let strip = ChipStrip(spacing: 6)
        strip.set(chips.map { $0.0 }, chosen: chosen)
        strip.picked = { [weak self] i in self?.show(i) }
        var parts: [UIView] = [PageTitle(Say.library, trailing: places()), strip]
        let favorites = kind == NORI_PAGE_ALBUMS && Core.shared.rules.stars ? page.arg == NORI_ALBUMS_FAVORITES : nil
        let filtered = { [weak page] (on: Bool) in
            page?.arg = on ? NORI_ALBUMS_FAVORITES : ""
            page?.reload()
        }
        let albums: Int32 = kind == NORI_PAGE_ALBUMS ? 1 : 0
        let shuffle: (() -> Void)? = Core.shared.rules.account ? {
            DispatchQueue.global(qos: .userInitiated).async {
                let result: Result<Bool, BridgeFailure> = takeAction(nori_ios_shuffle_library(albums))
                DispatchQueue.main.async {
                    switch result {
                    case .success(false):
                        if let words = Say.note(NORI_NOTE_NOTHING_TO_PLAY, 0) { Toast.show(words) }
                    case .success: break
                    case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotLoadSongs))
                    }
                }
            }
        } : nil
        if let bar = SortBar(kind: kind, favorites: favorites, filtered: filtered, shuffle: shuffle, changed: { [weak self] in self?.shown?.reload() }, asking: { [weak self] in self?.present($0, animated: true) }) { parts.append(bar) }
        let column = UIStackView(arrangedSubviews: parts)
        column.axis = .vertical
        column.spacing = 10
        column.isLayoutMarginsRelativeArrangement = true
        column.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 0, leading: 0, bottom: 10, trailing: 0)
        return column
    }

    /// The first things under Playlists: the smart playlists, where the profile has them, and the imports
    /// of a Spotify playlist or album and of a playlist file, whose songs are found in any profile.
    private func playlistTools(_ page: PageController) -> UIView {
        var rows: [UIView] = []
        if Core.shared.rules.sections.contains(5) {
            rows.append(GroupRow(Say.smartPlaylists, icon: Glyph.draw(Iconoir.magicWand, 20), chevron: true) { [weak self] in
                self?.navigationController?.pushViewController(PageController(kind: NORI_PAGE_SMARTS, title: Say.smartPlaylists), animated: true)
            })
        }
        rows.append(GroupRow(Say.importPlaylist, icon: Glyph.draw(Iconoir.download, 20)) { [weak self, weak page] in
            self?.importFrom(into: page)
        })
        return GroupCard(rows)
    }

    /// The first thing over the radio stations: a new one, by its name and its stream's address.
    private func stationTools(_ page: PageController) -> UIView {
        GroupCard([GroupRow(Say.newStation, icon: Glyph.draw(Iconoir.plus, 20)) { [weak self, weak page] in
            self?.newStation(into: page)
        }])
    }

    private func newStation(into page: PageController?) {
        let ask = UIAlertController(title: Say.newStation, message: nil, preferredStyle: .alert)
        ask.view.tintColor = .black
        ask.addTextField { field in
            field.placeholder = Say.name
            field.autocapitalizationType = .sentences
            field.returnKeyType = .next
        }
        ask.addTextField { field in
            field.placeholder = Say.streamUrl
            field.keyboardType = .URL
            field.autocapitalizationType = .none
            field.autocorrectionType = .no
            field.returnKeyType = .done
        }
        let add = UIAlertAction(title: Say.add, style: .default) { [weak page] _ in
            let (name, url) = (ask.textFields?[0].text ?? "", ask.textFields?[1].text ?? "")
            off({ name.withCString { n in url.withCString { takeAction(nori_ios_station_create(n, $0)) } } }) { [weak page] (result: Result<Bool, BridgeFailure>) in
                switch result {
                case .success: page?.reload()
                case .failure(let error): Toast.show(error.code.map { Say.failure($0, error.detail) } ?? Say.failed)
                }
            }
        }
        add.isEnabled = false
        // Add lights up once both fields make a station.
        for field in ask.textFields ?? [] {
            field.addAction(for: .editingChanged) { [weak ask, weak add] in
                let (name, url) = (ask?.textFields?[0].text ?? "", ask?.textFields?[1].text ?? "")
                add?.isEnabled = name.withCString { n in url.withCString { nori_ios_station_ready(n, $0) } } != 0
            }
        }
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        ask.addAction(add)
        present(ask, animated: true)
    }

    /// Where an import's songs come from: a Spotify link, or a file (an M3U, a Spotify data export).
    private func importFrom(into page: PageController?) {
        let sheet = Sheet(Say.importPlaylist)
        sheet.add(Say.importFromLink, glyph: Glyph.draw(Iconoir.globe, 20)) { [weak self, weak page] in
            self?.importLink(into: page)
        }
        sheet.add(Say.importFromFile, glyph: Glyph.draw(Iconoir.download, 20)) { [weak self, weak page] in
            guard let self else { return }
            ImportFilePicker.pick(from: self) { [weak self, weak page] in
                self?.navigationController?.pushViewController(ImportPage(playlists: page), animated: true)
            }
        }
        sheet.show(from: self)
    }

    /// Asks for a Spotify playlist's or album's link and reviews what it holds; `page`, the playlists, reads
    /// again once one is made.
    private func importLink(into page: PageController?) {
        let ask = UIAlertController(title: Say.importFromSpotify, message: nil, preferredStyle: .alert)
        ask.view.tintColor = .black
        ask.addTextField { field in
            field.placeholder = Say.playlistLink
            field.keyboardType = .URL
            field.autocapitalizationType = .none
            field.autocorrectionType = .no
            field.returnKeyType = .done
        }
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        ask.addAction(UIAlertAction(title: Say.importIt, style: .default) { [weak self, weak page] _ in
            let link = ask.textFields?.first?.text?.trimmingCharacters(in: .whitespaces) ?? ""
            guard !link.isEmpty else { return }
            off({ link.withCString { takeAction(nori_ios_import_link($0)) } }) { [weak self, weak page] (result: Result<[String: Any], BridgeFailure>) in
                switch result {
                case .success(let d) where d["kind"] as? String == "list":
                    self?.navigationController?.pushViewController(ImportPage(playlists: page), animated: true)
                case .success(let d): Toast.show(Say.linkUnread(d["kind"] as? String))
                case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotCreatePlaylist))
                }
            }
        })
        present(ask, animated: true)
    }

    /// The places the library keeps, not kinds of music: a glyph each beside its title, each opening its page.
    private func places() -> [UIView] {
        let rules = Core.shared.rules
        var places: [UIView] = []
        let place = { [weak self] (glyph: [GlyphPart], name: String, page: @escaping () -> UIViewController) in
            let b = GlyphButton(Glyph.draw(glyph, 22), name, side: 40)
            b.addAction { self?.navigationController?.pushViewController(page(), animated: true) }
            places.append(b)
        }
        if rules.sections.contains(1) {
            place(Iconoir.sealOutline, Say.favorites) { PageController(kind: NORI_PAGE_STARRED, title: Say.favorites) }
        }
        if rules.sections.contains(11) {
            place(Iconoir.download, Say.downloads) { DownloadsPage() }
        }
        if rules.sections.contains(6) {
            place(Iconoir.clockRotateRight, Say.history) { HistoryPage() }
        }
        return places
    }
}

/// A long list's bar, as Android's: the order it is in and which way that runs (`{now, all, ways}`, the
/// core's, in its order), which opens the others on a sheet (`asking` puts it up); with `favorites`, a
/// Favorites filter apart from them, its seal lit while on, that `filtered` follows; Shuffle at the end
/// (`shuffle`). Under a hero it wears the page's `look`.
final class SortBar: UIView {
    private let all: [String]
    private var ways: [Int]
    private var now: Int
    /// Picking the order already chosen turns it around.
    private let reversible: Bool
    /// Keeps the order named; the orders after it, where their ways may have turned.
    private let keep: (String) -> [String: Any]?
    private let look: PageLook?
    private static let orderInset: CGFloat = 8
    private let order = Chip("", inset: SortBar.orderInset)
    private var filter: Chip?
    private let filtered: (Bool) -> Void
    private let shuffle: (() -> Void)?
    private let changed: () -> Void
    private let asking: (UIViewController) -> Void

    /// A Library list's bar: page `kind`'s orders (`nori_ios_sorts`).
    convenience init?(kind: Int32, favorites: Bool?, filtered: @escaping (Bool) -> Void, shuffle: (() -> Void)?, changed: @escaping () -> Void, asking: @escaping (UIViewController) -> Void) {
        let reversible = kind == NORI_PAGE_LIBRARY || kind == NORI_PAGE_ALBUMS
        let keep = { (name: String) -> [String: Any]? in
            name.withCString { nori_ios_sort(kind, $0) }
            return reversible ? takenJSON(nori_ios_sorts(kind)) as? [String: Any] : nil
        }
        self.init(orders: takenJSON(nori_ios_sorts(kind)) as? [String: Any], reversible: reversible, keep: keep, favorites: favorites,
                  filtered: filtered, shuffle: shuffle, changed: changed, asking: asking)
    }

    init?(orders: [String: Any]?, reversible: Bool, keep: @escaping (String) -> [String: Any]?, look: PageLook? = nil, favorites: Bool? = nil,
          filtered: @escaping (Bool) -> Void = { _ in }, shuffle: (() -> Void)? = nil, changed: @escaping () -> Void, asking: @escaping (UIViewController) -> Void) {
        guard let d = orders, let all = d["all"] as? [String], !all.isEmpty else { return nil }
        self.all = all
        ways = d["ways"] as? [Int] ?? []
        now = all.firstIndex { $0 == d["now"] as? String } ?? 0
        self.reversible = reversible
        self.keep = keep
        self.look = look
        self.filtered = filtered
        self.shuffle = shuffle
        self.changed = changed
        self.asking = asking
        super.init(frame: .zero)
        order.accessibilityTraits = [.button, .selected]
        order.addTarget(self, action: #selector(choose), for: .touchUpInside)
        var parts: [UIView] = [order]
        if let on = favorites {
            let f = Chip(Say.favorites, chosen: on)
            f.imageEdgeInsets = UIEdgeInsets(top: 0, left: -3, bottom: 0, right: 3)
            f.titleEdgeInsets = UIEdgeInsets(top: 0, left: 3, bottom: 0, right: -3)
            f.addTarget(self, action: #selector(flip), for: .touchUpInside)
            filter = f
            seal()
            parts.append(f)
        }
        parts.append(UIView())
        if shuffle != nil {
            let s = UIButton(type: .system)
            s.setImage(Glyph.shuffle, for: .normal)
            s.tintColor = Theme.label
            s.accessibilityLabel = Say.shuffle
            s.addTarget(self, action: #selector(shuffled), for: .touchUpInside)
            parts.append(s)
        }
        let row = UIStackView(arrangedSubviews: parts)
        row.spacing = 8
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Space.gutter - SortBar.orderInset),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -Space.gutter),
            row.topAnchor.constraint(equalTo: topAnchor),
            row.bottomAnchor.constraint(equalTo: bottomAnchor),
            heightAnchor.constraint(equalToConstant: 34),
        ])
        name()
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Show a direction only for orders that have one.
    private func name() {
        let font = Fonts.font(14, .medium, .subheadline)
        let ink = look?.ink ?? Theme.label
        let words = NSMutableAttributedString(string: Say.sort(all[now]), attributes: [.font: font, .foregroundColor: ink])
        let way = ways[safe: now] ?? 0
        if way != 0 {
            let arrow = NSTextAttachment()
            arrow.image = Glyph.draw(way > 0 ? Iconoir.arrowUp : Iconoir.arrowDown, 14).tinted(ink)
            arrow.bounds = CGRect(x: 0, y: (font.capHeight - 14) / 2, width: 14, height: 14)
            words.append(NSAttributedString(string: " "))
            words.append(NSAttributedString(attachment: arrow))
        }
        order.setAttributedTitle(words, for: .normal)
        order.accessibilityLabel = "\(Say.sortBy) \(Say.sort(all[now]))"
    }

    private func seal() {
        guard let f = filter else { return }
        f.setImage(Glyph.draw(f.chosen ? Iconoir.seal : Iconoir.sealOutline, 16).tinted(f.chosen ? Theme.accent : Theme.secondary), for: .normal)
    }

    @objc private func choose() {
        let sheet = UIAlertController(title: Say.sortBy, message: nil, preferredStyle: .actionSheet)
        for (i, name) in all.enumerated() {
            let action = UIAlertAction(title: Say.sort(name), style: .default) { [weak self] _ in
                guard let self = self else { return }
                guard i != self.now || self.reversible else { return }
                self.now = i
                if let d = self.keep(name), let ways = d["ways"] as? [Int] {
                    self.ways = ways
                }
                self.name()
                self.changed()
            }
            action.setValue(i == now, forKey: "checked")
            sheet.addAction(action)
        }
        sheet.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        sheet.popoverPresentationController?.sourceView = order
        sheet.popoverPresentationController?.sourceRect = order.bounds
        asking(sheet)
    }

    @objc private func flip() {
        guard let f = filter else { return }
        f.chosen.toggle()
        f.layer.borderWidth = hairlineWidth
        seal()
        filtered(f.chosen)
    }

    @objc private func shuffled() { shuffle?() }
}
