import UIKit

/// Any page the library reads: a list, shelves, a grid, or a collection under its hero; or, made with
/// `given`, sections already in hand (a shelf opened in full).
class PageController: TablePage {
    let kind: Int32
    /// What `kind` reads (`nori_ios_read`); the album grid changes it to filter its albums.
    var arg: String
    private let given: [Section]?
    private(set) var token: UInt64 = 0
    /// The list the rows shown were kept as (`list` of their answer): the rows' taps and menus name their
    /// songs by it, so an answer that comes later never moves a tap to another song.
    private(set) var list: UInt64 = 0
    private(set) var answer: PageAnswer?
    /// Each table section: a list, a shelf (one row), or a grid (two prints a row).
    private var rows: [(section: Section, layout: Layout)] = []
    /// More pages may follow the list (the core's paging, `nori_ios_read_more`).
    private var more = false
    private let empty = EmptyState(title: "", detail: "")
    /// The colors the page wears: the theme's, or under a hero the season's paper dyed with its cover.
    private(set) var look = Theme.page
    /// What stands over the list on a page without a hero (the library's chips and places).
    var top: (() -> UIView)?

    enum Layout { case list, shelf, grid }

    /// Pages drawn under a hero with their cover and name.
    private static let headed: Set<Int32> = [NORI_PAGE_ALBUM, NORI_PAGE_DOWNLOADED_ALBUM, NORI_PAGE_ARTIST, NORI_PAGE_PLAYLIST, NORI_PAGE_MIX, NORI_PAGE_SMART, NORI_PAGE_GENRE]
    /// Pages whose prints stand in a grid rather than on shelves.
    private static let grids: Set<Int32> = [NORI_PAGE_ALBUMS, NORI_PAGE_HOME_ROW]
    /// Under a hero with its cover and name.
    var headed: Bool { PageController.headed.contains(kind) }

    init(kind: Int32, arg: String = "", title: String) {
        self.kind = kind
        self.arg = arg
        given = nil
        super.init(style: .grouped)
        self.title = title
    }

    /// A page of `sections` in hand, its prints in a grid.
    init(title: String, sections: [Section]) {
        kind = 0
        arg = ""
        given = sections
        super.init(style: .grouped)
        self.title = title
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        tableView.backgroundColor = look.page
        tableView.separatorStyle = .none
        tableView.register(ItemCell.self, forCellReuseIdentifier: ItemCell.id)
        tableView.register(BioCell.self, forCellReuseIdentifier: BioCell.id)
        tableView.register(ShelfCell.self, forCellReuseIdentifier: ShelfCell.id)
        tableView.register(PairCell.self, forCellReuseIdentifier: PairCell.id)
        tableView.estimatedRowHeight = 60
        tableView.rowHeight = UITableView.automaticDimension
        tableView.sectionHeaderHeight = UITableView.automaticDimension
        tableView.estimatedSectionHeaderHeight = 60
        tableView.estimatedSectionFooterHeight = 0
        tableView.tableHeaderView = PageController.noHeader
        tableView.tableFooterView = UIView()
        // A page under its hero runs up under the status bar.
        if headed { tableView.contentInsetAdjustmentBehavior = .never }
        if let top { tableView.tableHeaderView = sized(top()) } else { writeHead() }
        let refresh = UIRefreshControl()
        refresh.tintColor = Theme.secondary
        refresh.addTarget(self, action: #selector(reload), for: .valueChanged)
        refreshControl = given == nil && !headed ? refresh : nil
        empty.translatesAutoresizingMaskIntoConstraints = false
        empty.isHidden = true
        view.addSubview(empty)
        // The view is the table, a scroll view: its own edges are the content's, which has no width.
        let frame = tableView.frameLayoutGuide
        NSLayoutConstraint.activate([
            empty.leadingAnchor.constraint(equalTo: frame.leadingAnchor, constant: 32),
            empty.trailingAnchor.constraint(equalTo: frame.trailingAnchor, constant: -32),
            empty.centerYAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerYAnchor, constant: -40),
        ])
        NotificationCenter.default.addObserver(self, selector: #selector(reload), name: .noriOpened, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(nowChanged), name: .noriNow, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(favoritesChanged), name: .noriFavorites, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(paintVisibleRows), name: .noriJam, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(reload), name: .noriDownloads, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(playlistsSynced), name: .noriPlaylists, object: nil)
        tableView.addGestureRecognizer(UILongPressGestureRecognizer(target: self, action: #selector(held(_:))))
        reload()
    }

    /// The table header of a page without one: a grouped table with none leaves a gap at its top.
    static var noHeader: UIView { UIView(frame: CGRect(x: 0, y: 0, width: 0, height: CGFloat.leastNormalMagnitude)) }

    /// A hero carries the page's name, and `top` a page's own head.
    override func writeHead() {
        if !headed && top == nil { super.writeHead() }
    }

    override var ownsStatusBar: Bool { !headed && super.ownsStatusBar }

    private var hero: HeroHeader? { tableView.tableHeaderView as? HeroHeader }

    override var preferredStatusBarStyle: UIStatusBarStyle {
        guard let hero, hero.picture != nil, !hero.stuck else { return Theme.statusBar }
        return .lightContent
    }

    /// Under its hero the list keeps its own insets: room at its foot for the chrome over it.
    override func viewSafeAreaInsetsDidChange() {
        super.viewSafeAreaInsetsDidChange()
        guard headed else { return }
        tableView.contentInset.bottom = view.safeAreaInsets.bottom
        tableView.scrollIndicatorInsets.bottom = view.safeAreaInsets.bottom
    }

    override func scrollViewDidScroll(_ scrollView: UIScrollView) {
        super.scrollViewDidScroll(scrollView)
        if let hero { place(hero) }
    }

    /// The head where the scroll puts it, over the rows the table has just added.
    private func place(_ hero: HeroHeader) {
        if hero.scrolled(tableView.contentOffset.y) { navigationController?.setNeedsStatusBarAppearanceUpdate() }
        tableView.bringSubviewToFront(hero.head)
    }

    /// A long press on a list row: the song menu, or the album's, artist's or playlist's.
    @objc private func held(_ g: UILongPressGestureRecognizer) {
        guard g.state == .began, let path = tableView.indexPathForRow(at: g.location(in: tableView)),
              rows[path.section].layout == .list else { return }
        let item = rows[path.section].section.items[path.row]
        guard !item.disabled else { return }
        guard item.kind == "song" else { return menu(for: item) }
        SongMenu.show(item, token: list, index: item.index, from: self, edited: { [weak self] in self?.reload() }) { [weak self] page in
            self?.navigationController?.pushViewController(page, animated: true)
        }
    }

    deinit {
        if token != 0 { Core.shared.forget(token) }
    }

    /// An answer came while the list was pulled down to refresh.
    private var releaseEndsRefresh = false

    /// Ends the pull-to-refresh, but only once the finger has let go: ended mid-drag (the stored copy
    /// answers at once), UIKit leaves the list held down by the control's height.
    private func finishRefresh() {
        guard let control = refreshControl, control.isRefreshing else { return }
        if tableView.isDragging {
            releaseEndsRefresh = true
        } else {
            control.endRefreshing()
        }
    }

    override func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
        guard releaseEndsRefresh else { return }
        releaseEndsRefresh = false
        refreshControl?.endRefreshing()
    }

    /// Reads the page under a token of its own, the last one forgotten: a slower answer to an earlier read
    /// no longer replaces a newer one.
    func read(_ kind: Int32, _ arg: String) {
        if token != 0 { Core.shared.forget(token) }
        token = Core.shared.read(kind, arg) { [weak self] a in self?.took(a, appending: false) }
    }

    /// Imported playlists synced by themselves: the playlists and a playlist's page read again.
    @objc private func playlistsSynced() {
        if kind == NORI_PAGE_PLAYLISTS || kind == NORI_PAGE_PLAYLIST { reload() }
    }

    @objc func reload() {
        if let given {
            return took(PageAnswer(sections: given), appending: false)
        }
        guard Core.shared.isOpen else {
            finishRefresh()
            showClosed()
            return
        }
        read(kind, arg)
        if answer == nil && sketch == nil { sketchSoon() }
    }

    // MARK: while the first answer comes

    /// The page's placeholders while its first answer is on its way.
    private var sketch: SketchView?
    /// The sketch was seen: what was read fades in over it.
    private var sketchShown = false

    /// Past the core's quick-load time with nothing read yet, the sketch fades in where the rows will stand.
    private func sketchSoon() {
        guard let s = SketchView(kind: kind, look: look) else { return }
        sketch = s
        DispatchQueue.main.asyncAfter(deadline: .now() + s.after) { [weak self] in
            guard let self, self.sketch === s, self.answer == nil else { return }
            let top = self.tableView.tableHeaderView?.frame.maxY ?? 0
            s.frame = CGRect(x: 0, y: top, width: self.tableView.bounds.width, height: self.tableView.bounds.height - top)
            s.alpha = 0
            self.tableView.addSubview(s)
            self.sketchShown = true
            UIView.animate(withDuration: Motion.plain ? 0 : s.ease) { s.alpha = 1 }
        }
    }

    /// No answer will take the sketch's place (a failure says why instead).
    private func dropSketch() {
        sketch?.removeFromSuperview()
        sketch = nil
    }

    /// The first answer is in: it fades in over the sketch as the sketch fades out; read inside the
    /// quick-load time, it is simply there.
    private func sketchDone() {
        guard let s = sketch else { return }
        sketch = nil
        guard sketchShown, !Motion.plain else { return s.removeFromSuperview() }
        tableView.visibleCells.forEach { $0.alpha = 0 }
        tableView.tableHeaderView?.alpha = 0
        UIView.animate(withDuration: s.ease, animations: {
            s.alpha = 0
            self.tableView.visibleCells.forEach { $0.alpha = 1 }
            self.tableView.tableHeaderView?.alpha = 1
        }, completion: { _ in s.removeFromSuperview() })
    }

    func took(_ a: PageAnswer, appending: Bool) {
        finishRefresh()
        if a.raw["closed"] != nil {
            showClosed()
            dropSketch()
            return
        }
        if let code = a.error {
            if rows.isEmpty {
                let said = Say.pageFailure(code, a.detail)
                showEmpty(said.title, said.detail)
            }
            dropSketch()
            return
        }
        more = a.raw["more"] as? Bool ?? false
        if appending {
            // A next page with nothing in it (the list ended at a page's edge) leaves what is shown.
            var extra = a.sections.filter { !$0.items.isEmpty }
            // A page can answer twice (cached, then the server's): it replaces what it sent before. Its first
            // section goes on with the last one shown when it is the same (an artist's shelf over a page's edge).
            if let last = rows.indices.last, let first = extra.first, first.key == rows[last].section.key && first.title == rows[last].section.title {
                let had = rows[last].section
                let from = rows.count == 1 ? min(a.raw["from"] as? Int ?? had.items.count, had.items.count) : had.items.count
                rows[last] = (Section(key: had.key, grid: had.grid, items: Array(had.items.prefix(from)) + extra[0].items, title: had.title, raw: had.raw), rows[last].layout)
                extra.removeFirst()
            }
            rows += extra.map { ($0, layout(for: $0)) }
        } else {
            answer = a
            rows = a.sections.filter { !$0.items.isEmpty }.map { ($0, layout(for: $0)) }
            if !a.head.isEmpty { hero(a) }
        }
        if a.list != 0 { list = a.list }
        if rows.isEmpty && a.head.isEmpty {
            showEmpty(Say.nothingHere, "")
        } else {
            empty.isHidden = true
        }
        paintedCurrent = Core.shared.now.song?.id
        tableView.reloadData()
        tableView.layoutIfNeeded()
        sketchDone()
    }

    // MARK: the hero

    /// The cover whose colors the page wears (`nori_ios_page_tint`), measured once.
    private var measured: String?

    /// Builds the hero from the page's head, in the page's colors; asks for its cover's once.
    private func hero(_ a: PageAnswer) {
        let head = a.head
        let lead = (head["c"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? (head["covers"] as? [String])?.first
        if Theme.coversTint, let lead, nori_ios_page_tint(kind, arg, measured ?? "", lead) != 0 {
            measured = lead
            Core.shared.coverLook(lead) { [weak self] look in
                guard let self, let look else { return }
                self.wear(look)
            }
        }
        let header = HeroHeader(head: head, title: heroTitle(head), subtitle: head["k"] as? String == "artist" ? nil : (head["s"] as? String),
                                line: heroLine(head), look: look, own: ownGlyphs(head), actions: actionGlyphs(head))
        header.play = { [weak self] in self?.heroPressed(shuffle: false) }
        header.shuffle = { [weak self] in self?.heroPressed(shuffle: true) }
        let artist = head["artistId"] as? String ?? ""
        if !artist.isEmpty {
            header.subtitleTapped = { [weak self] in
                self?.navigationController?.pushViewController(PageController(kind: NORI_PAGE_ARTIST, arg: artist, title: head["s"] as? String ?? ""), animated: true)
            }
        }
        self.hero?.head.removeFromSuperview()
        tableView.tableHeaderView = header
        tableView.addSubview(header.head)
        header.paint(hero: heroBits())
        place(header)
        navigationController?.setNeedsStatusBarAppearanceUpdate()
    }

    /// The page's colors came: the page and its rows wear them.
    private func wear(_ l: PageLook) {
        guard l != look else { return }
        look = l
        tableView.backgroundColor = l.page
        (navigationController as? NavController)?.tellPaper()
        if let a = answer { hero(a) }
        tableView.reloadData()
    }

    private func heroTitle(_ head: [String: Any]) -> String {
        switch head["k"] as? String {
        case "mix": return Say.mix(head["n"] as? Int ?? -1)
        case "smart":
            let named = head["t"] as? String ?? ""
            return named.isEmpty ? Say.smart(head["n"] as? Int ?? -1) : named
        default: return head["t"] as? String ?? title ?? ""
        }
    }

    /// The list head's words: "2019 · 8 songs · 36:28"; an artist's "14 releases · 162 songs".
    private func heroLine(_ head: [String: Any]) -> String {
        let n = head["n"] as? Int ?? 0
        let seconds = head["sec"] as? Int ?? 0
        switch head["k"] as? String {
        case "artist":
            let songs = head["albumSongs"] as? Int ?? 0
            let own = head["ns"] as? Int ?? 0
            let bits = [n > 0 ? Say.releases(n) : nil, songs > 0 ? Say.songs(songs) : nil].compactMap { $0 }
            return bits.isEmpty ? (own > 0 ? Say.songs(own) : "") : bits.joined(separator: " · ")
        case "mix", "smart":
            let count = head["count"] as? Int ?? 0
            return count > 0 ? Say.listCaption(count, seconds) : ""
        default:
            let year = head["y"] as? Int ?? 0
            return [year > 0 ? "\(year)" : nil, n > 0 ? Say.songs(n) : nil, seconds > 0 ? Fmt.clock(ms: seconds * 1000) : nil]
                .compactMap { $0 }.joined(separator: " · ")
        }
    }

    /// After Play: the record's seal where seals are kept, or a playlist's pin and a mix's Save as
    /// playlist (the account's).
    private func ownGlyphs(_ head: [String: Any]) -> [UIView] {
        let kind = head["k"] as? String ?? ""
        let item = Item(head)
        guard !item.external else { return [] }
        if kind == "album" || kind == "artist" {
            guard Core.shared.rules.stars else { return [] }
            let on = Core.shared.isFavorite(item)
            let seal = GlyphButton(on ? Glyph.sealedPage : Glyph.sealPage, Say.favorite)
            seal.look = look
            seal.lit = on
            seal.addAction { [weak self] in
                Core.shared.favorite(item, !Core.shared.isFavorite(item))
                if let a = self?.answer { self?.hero(a) }
            }
            return [seal]
        }
        guard Core.shared.rules.account else { return [] }
        if kind == "playlist" {
            // Pinned on this iPod: the server cannot star a playlist. Named by its ref, which says where it is kept.
            let id = item.ref
            let on = id.withCString { nori_ios_playlist_pinned($0) } != 0
            let seal = GlyphButton(on ? Glyph.sealedPage : Glyph.sealPage, Say.favorite)
            seal.look = look
            seal.lit = on
            seal.addAction { [weak self] in
                id.withCString { nori_ios_playlist_pin($0, on ? 0 : 1) }
                NotificationCenter.default.post(name: .noriFavorites, object: nil)
                if let a = self?.answer { self?.hero(a) }
            }
            return [seal]
        }
        // A mix's or a genre's songs kept on the account as a playlist, as Android's pages do.
        if kind == "mix" || kind == "genre", (head["count"] as? Int ?? 0) > 0 {
            let save = GlyphButton(Glyph.draw(Iconoir.plusCircle, 24), Say.saveAsPlaylist)
            save.look = look
            let name = heroTitle(head)
            save.addAction { [weak self] in
                guard let list = self?.list else { return }
                DispatchQueue.global(qos: .userInitiated).async {
                    let result: Result<String, BridgeFailure> = name.withCString { takeAction(nori_ios_save_list(list, $0)) }
                    DispatchQueue.main.async {
                        switch result {
                        case .success(let name): Toast.show(Say.playlistCreated(name))
                        case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotCreatePlaylist))
                        }
                    }
                }
            }
            return [save]
        }
        return []
    }

    /// The list head's glyphs, the core's (`nori_ios_page_actions`): download, add to the queue, a mix's
    /// new draw, an artist's instant mix, an imported playlist's sync.
    private func actionGlyphs(_ head: [String: Any]) -> [UIView] {
        let flag: Int32 = head[kind == NORI_PAGE_PLAYLIST ? "imported" : "refreshable"] as? Bool == true ? 1 : 0
        let (kind, arg, list) = (self.kind, self.arg, self.list)
        guard let lines = takenJSON(arg.withCString { nori_ios_page_actions(list, kind, flag, $0) }) as? [[String: Int]] else { return [] }
        return lines.compactMap { line -> UIView? in
            let b: GlyphButton
            switch line["a"] {
            case 0:
                let act = Int32(line["act"] ?? 0)
                b = GlyphButton(Glyph.draw(act == 2 ? Iconoir.checkCircle : Iconoir.download, 24), Say.downloadEntry(Int(act), line["n"] ?? 0), quiet: true)
                b.addAction { [weak self] in
                    guard let self else { return }
                    PageController.download(act, n: line["n"] ?? 0, from: self) { .success(Int(nori_ios_download_act(list, $0))) }
                }
            case 1:
                b = GlyphButton(Glyph.draw(Iconoir.download, 24), Say.downloadEverything, quiet: true)
                b.addAction { [weak self] in
                    guard let self else { return }
                    PageController.download(0, n: 0, from: self) { act in arg.withCString { takeAction(nori_ios_collection_download_act(kind, $0, act)) } }
                }
            case 2:
                b = GlyphButton(Glyph.queue, Say.addToQueue, quiet: true)
                b.addAction {
                    if kind == NORI_PAGE_ARTIST { arg.withCString { nori_ios_enqueue_collection(kind, $0, 0) } } else { nori_ios_enqueue_list(list, -1, 0) }
                }
            case 3:
                b = GlyphButton(Glyph.draw(Iconoir.refresh, 24), Say.newMix, quiet: true)
                b.addAction { [weak self] in
                    DispatchQueue.global(qos: .userInitiated).async {
                        arg.withCString { nori_ios_mix_refresh($0) }
                        DispatchQueue.main.async { self?.reload() }
                    }
                }
            case 5:
                b = GlyphButton(Glyph.draw(Iconoir.sparks, 24), Say.instantMix, quiet: true)
                b.addAction { arg.withCString { nori_ios_play_artist_mix($0) } }
            case 6:
                b = GlyphButton(Glyph.draw(Iconoir.refreshDouble, 24), Say.sync, quiet: true)
                b.addAction { [weak self] in self?.sync() }
            case 7:
                b = GlyphButton(Glyph.draw(Iconoir.shareIos, 24), Say.share, quiet: true)
                b.addAction { [weak self] in
                    guard let self else { return }
                    SongMenu.share(self.heroTitle(head), line: head["s"] as? String ?? "", cover: head["c"] as? String, from: self) { lasts, downloads in
                        arg.withCString { nori_ios_page_share(kind, $0, lasts, downloads) }
                    }
                }
            default:
                return nil
            }
            b.look = look
            return b
        }
    }

    /// Syncs the imported playlist shown from its link: says what changed, reads the page again, and offers
    /// the songs it could not find to choose songs for.
    private func sync() {
        Toast.show(Say.syncing)
        let list = self.list
        off({ takeAction(nori_ios_playlist_sync(list)) as Result<[String: Any], BridgeFailure> }) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let d) where d["kind"] as? String == "done":
                Toast.show(Say.synced(added: d["added"] as? Int ?? 0, removed: d["removed"] as? Int ?? 0))
                self.reload()
                if (d["ask"] as? Int ?? 0) > 0 { self.navigationController?.pushViewController(ImportPage(playlists: self), animated: true) }
            case .success(let d) where d["kind"] as? String == "unreadable": Toast.show(Say.syncUnreadable)
            case .success: break
            case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotSync))
            }
        }
    }

    /// Runs download act `act` off the main thread, a removal of `n` only after a yes; a removal says how
    /// many and has pages read again.
    static func download(_ act: Int32, n: Int, from host: UIViewController, run: @escaping (Int32) -> Result<Int, BridgeFailure>) {
        guard act == 2 else { return perform(act, run: run) }
        let ask = Sheet(Say.removeDownloadsTitle(n), Say.removeDownloadsNote(n))
        ask.add(Say.remove, glyph: Glyph.draw(Iconoir.trash, 20), destructive: true) { perform(act, run: run) }
        ask.show(from: host)
    }

    private static func perform(_ act: Int32, run: @escaping (Int32) -> Result<Int, BridgeFailure>) {
        DispatchQueue.global(qos: .userInitiated).async {
            let result = run(act)
            DispatchQueue.main.async {
                switch result {
                case .success(let count) where act == 2:
                    Toast.show(Say.downloadsRemoved(count))
                    NotificationCenter.default.post(name: .noriDownloads, object: nil)
                case .success: break
                case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotDownload))
                }
            }
        }
    }

    // MARK: the list

    private func loadMore() {
        guard more else { return }
        Core.shared.readMore(kind, arg, token: token) { [weak self] a in self?.took(a, appending: true) }
    }

    private func layout(for s: Section) -> Layout {
        guard s.grid else { return .list }
        if kind == NORI_PAGE_SEARCH { return answer?.raw["kind"] is String ? .grid : .shelf }
        return (given != nil || PageController.grids.contains(kind)) && s.key != "artistRow" ? .grid : .shelf
    }

    private func showEmpty(_ title: String, _ detail: String, step: (String, () -> Void)? = nil) {
        rows = []
        tableView.reloadData()
        empty.set(title: title, detail: detail, step: step)
        empty.isHidden = false
    }

    /// No session is open: the profile in use that did not open, with Try Again, or else none saved yet.
    private func showClosed() {
        guard let u = Core.shared.unopened else { return showEmpty(Say.noServer, Say.noServerDetail) }
        showEmpty(u.name, u.reason, step: (Say.tryAgain, { Core.shared.retryOpen() }))
    }

    /// The core's word on this page's Play and Shuffle against the queue now (`nori_ios_hero`).
    private func heroBits() -> Int32 {
        let now = Core.shared.now
        return arg.withCString { nori_ios_hero(kind, $0, now.playing ? 1 : 0, now.buffering ? 1 : 0) }
    }

    /// Play or Shuffle pressed: Play pauses/resumes its own queue; Shuffle always starts a fresh shuffled queue.
    private func heroPressed(shuffle: Bool) {
        let press = (heroBits() >> (shuffle ? 4 : 6)) & 3
        switch press {
        case 1: nori_ios_toggle()
        default: play(shuffle: shuffle)
        }
    }

    /// The song the rows were last painted with as playing.
    private var paintedCurrent: String?

    @objc private func nowChanged() {
        (tableView.tableHeaderView as? HeroHeader)?.paint(hero: heroBits())
        let id = Core.shared.now.song?.id
        guard id != paintedCurrent else { return }
        paintedCurrent = id
        paintVisibleRows()
    }

    @objc private func favoritesChanged() {
        if kind == NORI_PAGE_STARRED || kind == NORI_PAGE_HOME {
            reload()
        } else {
            paintVisibleRows()
        }
    }

    /// The visible song rows painted again in place (their playing mark, seal and "Asked"); a reload would
    /// close a row swiped open.
    @objc private func paintVisibleRows() {
        for path in tableView.indexPathsForVisibleRows ?? [] {
            guard rows.indices.contains(path.section), rows[path.section].layout == .list,
                  let cell = tableView.cellForRow(at: path) as? ItemCell else { continue }
            let item = rows[path.section].section.items[path.row]
            cell.show(item, numbered: numbered, current: isCurrent(item), look: look, featured: kind == NORI_PAGE_SEARCH && rows[path.section].section.key == "top")
        }
    }

    private var numbered: Bool { kind == NORI_PAGE_ALBUM || kind == NORI_PAGE_DOWNLOADED_ALBUM }

    func play(shuffle: Bool) {
        if kind == NORI_PAGE_ARTIST {
            arg.withCString { nori_ios_play_collection(kind, $0, shuffle ? 1 : 0) }
        } else {
            nori_ios_play_list(list, 0, shuffle ? 1 : 0)
        }
    }

    override func numberOfSections(in tableView: UITableView) -> Int { rows.count }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        let r = rows[section]
        switch r.layout {
        case .list: return r.section.items.count
        case .shelf: return 1
        case .grid: return (r.section.items.count + 1) / 2
        }
    }

    /// A section's title: none for a page's one list; a shelf's, the row's words, or a source's own.
    private func heading(_ section: Int) -> String? {
        let s = rows[section].section
        if rows.count == 1 && ((headed && !s.grid) || given != nil || (top != nil && s.key != "artistRow")) { return nil }
        if rows.count == 1 && kind != NORI_PAGE_HOME && kind != NORI_PAGE_DOWNLOADS && kind != NORI_PAGE_ALBUMS && kind != NORI_PAGE_ARTIST { return nil }
        if s.key == "release" { return Say.release(s.raw["kind"] as? Int ?? 0) }
        let words = s.title.isEmpty ? Say.shelf(s.key) : s.title
        return words.isEmpty ? nil : words
    }

    /// What a section's arrow opens: a Home row in full, an artist's shelf as a grid, an artist's albums.
    func whole(_ section: Int) -> (() -> Void)? {
        let s = rows[section].section
        let words = heading(section) ?? ""
        let push = { [weak self] (page: UIViewController) in self?.navigationController?.pushViewController(page, animated: true) }
        switch s.key {
        case "artistRow":
            let id = s.raw["artistId"] as? String ?? ""
            return id.isEmpty ? nil : { push(PageController(kind: NORI_PAGE_ARTIST, arg: id, title: words)) }
        case "release", "mixes", "feed":
            return { push(PageController(title: words, sections: [Section(key: s.key, grid: true, items: s.items)])) }
        default:
            guard kind == NORI_PAGE_HOME, s.grid || s.key == "topSongs" else { return nil }
            return { push(PageController(kind: NORI_PAGE_HOME_ROW, arg: s.key, title: words)) }
        }
    }

    override func tableView(_ tableView: UITableView, viewForHeaderInSection section: Int) -> UIView? {
        guard let words = heading(section) else { return nil }
        let header = tableView.dequeueReusableHeaderFooterView(withIdentifier: SectionHeading.id) as? SectionHeading
            ?? SectionHeading(reuseIdentifier: SectionHeading.id)
        header.title.text.text = words
        header.title.text.textColor = look.ink
        header.title.more = whole(section)
        return header
    }

    override func tableView(_ tableView: UITableView, heightForHeaderInSection section: Int) -> CGFloat {
        heading(section) == nil ? .leastNormalMagnitude : UITableView.automaticDimension
    }

    override func tableView(_ tableView: UITableView, heightForFooterInSection section: Int) -> CGFloat {
        .leastNormalMagnitude
    }

    override func tableView(_ tableView: UITableView, heightForRowAt indexPath: IndexPath) -> CGFloat {
        let r = rows[indexPath.section]
        switch r.layout {
        case .list: return UITableView.automaticDimension
        case .shelf: return ShelfCell.height(r.section.items, side: shelfSide(r.section)) + Space.tight
        case .grid: return PairCell.height(in: tableView.bounds.width, mixes: r.section.items.first?.kind == "mix")
        }
    }

    private func shelfSide(_ s: Section) -> CGFloat {
        s.key == "artistRow" || s.key == "artists" ? ShelfCell.small : ShelfCell.print
    }

    func isCurrent(_ item: Item) -> Bool {
        guard let song = Core.shared.now.song else { return false }
        return item.kind == "song" && item.key == song.key
    }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let r = rows[indexPath.section]
        switch r.layout {
        case .shelf:
            let cell = tableView.dequeueReusableCell(withIdentifier: ShelfCell.id, for: indexPath) as! ShelfCell
            cell.show(r.section.items, shelf: r.section.key + "/" + r.section.title, side: shelfSide(r.section), look: look)
            cell.picked = { [weak self] in self?.open($0) }
            cell.held = { [weak self] in self?.menu(for: $0) }
            return cell
        case .grid:
            let cell = tableView.dequeueReusableCell(withIdentifier: PairCell.id, for: indexPath) as! PairCell
            let i = indexPath.row * 2
            cell.show(r.section.items[i], i + 1 < r.section.items.count ? r.section.items[i + 1] : nil, in: tableView.bounds.width, look: look)
            cell.picked = { [weak self] in self?.open($0) }
            cell.held = { [weak self] in self?.menu(for: $0) }
            return cell
        case .list where r.section.items[indexPath.row].kind == "bio":
            let cell = tableView.dequeueReusableCell(withIdentifier: BioCell.id, for: indexPath) as! BioCell
            cell.show(r.section.items[indexPath.row].title, whole: biographyWhole, width: tableView.bounds.width, look: look)
            return cell
        case .list:
            let cell = tableView.dequeueReusableCell(withIdentifier: ItemCell.id, for: indexPath) as! ItemCell
            let item = r.section.items[indexPath.row]
            cell.show(item, numbered: numbered, current: isCurrent(item), look: look, featured: kind == NORI_PAGE_SEARCH && r.section.key == "top")
            return cell
        }
    }

    override func tableView(_ tableView: UITableView, willDisplay cell: UITableViewCell, forRowAt indexPath: IndexPath) {
        guard more, indexPath.section == rows.count - 1,
              indexPath.row >= tableView.numberOfRows(inSection: indexPath.section) - 10 else { return }
        loadMore()
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        let item = rows[indexPath.section].section.items[indexPath.row]
        guard !item.disabled else { return }
        if item.kind == "bio" {
            biographyWhole.toggle()
            tableView.reloadRows(at: [indexPath], with: .automatic)
            return
        }
        open(item)
    }

    /// An artist's biography shows whole (`BioCell`).
    private var biographyWhole = false

    func open(_ item: Item) {
        let push = { (page: UIViewController) in self.navigationController?.pushViewController(page, animated: true) }
        switch item.kind {
        case "song":
            if nori_ios_tap_song(list, Int32(item.index)) == 1 {
                (view.window?.rootViewController as? ShellController)?.openPlayer()
            }
        case "downloadedAlbum": push(PageController(kind: NORI_PAGE_DOWNLOADED_ALBUM, arg: item.ref, title: item.title))
        case "downloadedArtist": push(PageController(kind: NORI_PAGE_DOWNLOADED_ARTIST, arg: item.ref, title: item.title))
        case "downloadedPlaylist": push(PageController(kind: NORI_PAGE_DOWNLOADED_PLAYLIST, arg: item.ref, title: item.title))
        case "album": push(PageController(kind: NORI_PAGE_ALBUM, arg: item.ref, title: item.title))
        case "artist": push(PageController(kind: NORI_PAGE_ARTIST, arg: item.ref, title: item.title))
        case "playlist": push(PageController(kind: NORI_PAGE_PLAYLIST, arg: item.ref, title: item.title))
        case "genre": push(PageController(kind: NORI_PAGE_GENRE, arg: item.id, title: item.title))
        case "mix": push(PageController(kind: NORI_PAGE_MIX, arg: item.id, title: Say.mix(item.count)))
        case "smart":
            let name = item.title.isEmpty ? Say.smart(item.count) : item.title
            push(PageController(kind: NORI_PAGE_SMART, arg: item.id, title: name))
        case "link":
            if let url = URL(string: item.id) { UIApplication.shared.open(url) }
        default:
            break
        }
    }

    override func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        swipe(left: true, at: indexPath)
    }

    override func tableView(_ tableView: UITableView, leadingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        swipe(left: false, at: indexPath)
    }

    /// The one action a sideways swipe on a song row offers: the swipeLeft or swipeRight setting's, or on a
    /// playlist's own page Remove to the left. Never nil, which would give UIKit's own Delete.
    private func swipe(left: Bool, at indexPath: IndexPath) -> UISwipeActionsConfiguration {
        let none = UISwipeActionsConfiguration(actions: [])
        let r = rows[indexPath.section]
        guard r.layout == .list else { return none }
        let item = r.section.items[indexPath.row]
        guard item.kind == "song", !item.disabled else { return none }
        let (index, list) = (Int32(item.index), self.list)
        let action: UIContextualAction
        if left && nori_ios_playlist_edits(list, index) & NORI_EDIT_REMOVE != 0 {
            action = UIContextualAction(style: .destructive, title: Say.remove) { [weak self] _, _, done in
                DispatchQueue.global(qos: .userInitiated).async {
                    let result: Result<Bool, BridgeFailure> = takeAction(nori_ios_playlist_edit(list, index, NORI_EDIT_REMOVE))
                    DispatchQueue.main.async {
                        switch result {
                        case .success: done(true); self?.reload()
                        case .failure(let error): done(false); Toast.show(Say.failure(error, during: Say.couldNotEditPlaylist))
                        }
                    }
                }
            }
        } else {
            let code = nori_ios_row_swipe(left ? 1 : 0, Core.shared.isFavorite(item) ? 1 : 0)
            let starring = code == NORI_SWIPE_FAVORITE || code == NORI_SWIPE_UNFAVORITE
            guard code >= 0, !(item.external && (starring || code == NORI_SWIPE_DOWNLOAD)) else { return none }
            let title: String
            switch code {
            case NORI_SWIPE_QUEUE: title = Say.addToQueue
            case NORI_SWIPE_PLAY_NEXT: title = Say.playNext
            case NORI_SWIPE_FAVORITE: title = Say.favorite
            case NORI_SWIPE_UNFAVORITE: title = Say.unfavorite
            default: title = Say.download
            }
            action = UIContextualAction(style: .normal, title: title) { [weak self] _, _, done in
                guard let self else { return done(false) }
                switch code {
                case NORI_SWIPE_QUEUE, NORI_SWIPE_PLAY_NEXT:
                    nori_ios_enqueue_list(list, index, code == NORI_SWIPE_PLAY_NEXT ? 1 : 0)
                case NORI_SWIPE_FAVORITE, NORI_SWIPE_UNFAVORITE:
                    Core.shared.favorite(item, code == NORI_SWIPE_FAVORITE)
                    self.tableView.reloadRows(at: [indexPath], with: .none)
                default:
                    nori_ios_download_list(list, index)
                }
                done(true)
            }
            action.backgroundColor = look.veil(0.5)
        }
        return UISwipeActionsConfiguration(actions: [action])
    }

    /// A long press on a print: what to do with the whole album, artist or playlist.
    func menu(for item: Item) {
        let kind: Int32
        switch item.kind {
        case "downloadedAlbum": kind = NORI_PAGE_DOWNLOADED_ALBUM
        case "downloadedArtist": kind = NORI_PAGE_DOWNLOADED_ARTIST
        case "downloadedPlaylist": kind = NORI_PAGE_DOWNLOADED_PLAYLIST
        case "album": kind = NORI_PAGE_ALBUM
        case "artist": kind = NORI_PAGE_ARTIST
        case "playlist": kind = NORI_PAGE_PLAYLIST
        default: return
        }
        // Read the songs and playlist permissions off the main thread.
        DispatchQueue.global(qos: .userInitiated).async {
            let offersDownloads = !item.external && Core.shared.rules.downloads
            let menu: Result<[String: Any], BridgeFailure> = offersDownloads || kind == NORI_PAGE_PLAYLIST
                ? item.ref.withCString { takeAction(nori_ios_collection_menu(kind, $0)) }
                : .success([:])
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                let sheet = Sheet(item.title, item.subtitle.isEmpty ? nil : item.subtitle, cover: item.cover)
                if !Core.shared.rules.asks {
                    sheet.add(Say.play, glyph: Glyph.draw(Iconoir.play, 20)) { item.ref.withCString { nori_ios_play_collection(kind, $0, 0) } }
                }
                sheet.add(Say.shuffle, glyph: Glyph.draw(Iconoir.shuffle, 20)) { item.ref.withCString { nori_ios_play_collection(kind, $0, 1) } }
                sheet.add(Say.playNext, glyph: Glyph.draw(Iconoir.playlistPlay, 20)) { item.ref.withCString { nori_ios_enqueue_collection(kind, $0, 1) } }
                sheet.add(Say.addToQueue, glyph: Glyph.draw(Iconoir.playlist, 20)) { item.ref.withCString { nori_ios_enqueue_collection(kind, $0, 0) } }
                switch menu {
                case .success(let actions):
                    if offersDownloads, let entries = actions["downloads"] as? [[String: Int]] {
                        PageController.add(entries, to: sheet, from: self) { act in
                            item.ref.withCString { takeAction(nori_ios_collection_download_act(kind, $0, act)) }
                        }
                    }
                    if actions["editable"] as? Bool == true {
                        sheet.add(Say.deleteNamed(item.title), glyph: Glyph.draw(Iconoir.trash, 20), destructive: true) { [weak self] in self?.delete(playlist: item) }
                    }
                case .failure(let error):
                    Toast.show(Say.failure(error, during: Say.couldNotLoadSongs))
                }
                if kind != NORI_PAGE_PLAYLIST && !item.external && Core.shared.rules.stars {
                    let on = Core.shared.isFavorite(item)
                    sheet.add(on ? Say.removeFromFavorites : Say.addToFavorites, glyph: Glyph.draw(on ? Iconoir.seal : Iconoir.sealOutline, 20)) {
                        Core.shared.favorite(item, !on)
                    }
                }
                sheet.show(from: self)
            }
        }
    }

    /// Download entries (`nori_ios_download_entries`) as lines of `sheet`; `run` does one off the main
    /// thread and answers the songs it touched. A removal says how many and has pages read again.
    static func add(_ entries: [[String: Int]], to sheet: Sheet, from host: UIViewController, run: @escaping (Int32) -> Result<Int, BridgeFailure>) {
        // Two entries: partly downloaded, so removal names how many it gives back.
        let partly = entries.count > 1
        for e in entries {
            guard let act = e["act"], let n = e["n"] else { continue }
            let words = act == 0 ? Say.download : act == 1 ? Say.downloadOther(n) : (partly ? Say.removeDownloaded(n) : Say.removeDownloads)
            sheet.add(words, glyph: Glyph.draw(act == 2 ? Iconoir.trash : Iconoir.download, 20), destructive: act == 2) {
                download(Int32(act), n: n, from: host, run: run)
            }
        }
    }

    /// Asks, then deletes `playlist` on the server and reads this page again.
    private func delete(playlist: Item) {
        let ask = Sheet(Say.deleteNamed(playlist.title) + "?")
        ask.add(Say.deleteNamed(playlist.title), glyph: Glyph.draw(Iconoir.trash, 20), destructive: true) { [weak self] in
            DispatchQueue.global(qos: .userInitiated).async {
                let result: Result<Bool, BridgeFailure> = playlist.ref.withCString { takeAction(nori_ios_playlist_delete($0)) }
                DispatchQueue.main.async {
                    switch result {
                    case .success: self?.reload()
                    case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotDeletePlaylist))
                    }
                }
            }
        }
        ask.show(from: self)
    }
}

extension UIControl {
    /// Runs `run` on a tap; the closure is kept with the control.
    func addAction(_ run: @escaping () -> Void) {
        let target = Action(run)
        objc_setAssociatedObject(self, &Action.key, target, .OBJC_ASSOCIATION_RETAIN)
        addTarget(target, action: #selector(Action.fire), for: self is UISwitch ? .valueChanged : .touchUpInside)
    }
}

private final class Action: NSObject {
    static var key = 0
    private let run: () -> Void
    init(_ run: @escaping () -> Void) { self.run = run }
    @objc func fire() { run() }
}
