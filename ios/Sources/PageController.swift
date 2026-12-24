import UIKit

/// Any page the library reads: a list, shelves, a grid, or a collection under its hero; or, made with
/// `given`, sections already in hand (a shelf opened in full).
class PageController: TablePage {
    let kind: Int32
    /// What `kind` reads (`nori_ios_read`); the album grid changes it to filter its albums.
    var arg: String
    private let given: [Section]?
    private(set) var token: UInt64 = 0
    /// The read whose rows show.
    private var listed: UInt64 = 0
    /// The list the rows shown were kept as (`list` of their answer): the rows' taps and menus name their
    /// songs by it, so an answer that comes later never moves a tap to another song.
    private(set) var list: UInt64 = 0
    private(set) var answer: PageAnswer?
    /// Each table section: a list, a shelf (one row), or a grid (two prints a row).
    private var rows: [(section: Section, layout: Layout)] = []
    /// More pages may follow the list (the core's paging, `nori_ios_read_more`).
    private var more = false
    /// What the library waits for (`nori_ios_library_waits`), as the page shows it.
    private var waitsShown: Int32 = 0
    private static let libraryPages: Set<Int32> = [NORI_PAGE_HOME, NORI_PAGE_LIBRARY, NORI_PAGE_STARRED, NORI_PAGE_ALBUMS, NORI_PAGE_ARTISTS, NORI_PAGE_PLAYLISTS, NORI_PAGE_SONGS, NORI_PAGE_GENRES]
    private var libraryWaits: Int32 {
        PageController.libraryPages.contains(kind) && !(kind == NORI_PAGE_HOME && SettingsPage.offline) ? nori_ios_library_waits() : 0
    }
    private let empty = EmptyState(title: "", detail: "")
    /// The colors the page wears: the theme's, or under a hero the season's paper dyed with its cover.
    private(set) var look = Theme.page
    /// What stands over the list on a page without a hero (the library's chips and places).
    var top: (() -> UIView)?
    /// Opens the Library section whose page is the kind given where the page stands among the Library's
    /// chips, false where none is: Library > All's shelves open their sections there, with their bars.
    var opensSection: ((Int32) -> Bool)?

    enum Layout { case list, shelf, grid }

    /// Pages drawn under a hero with their cover and name.
    private static let headed: Set<Int32> = [NORI_PAGE_ALBUM, NORI_PAGE_DOWNLOADED_ALBUM, NORI_PAGE_ARTIST, NORI_PAGE_PLAYLIST, NORI_PAGE_MIX, NORI_PAGE_SMART, NORI_PAGE_GENRE, NORI_PAGE_FOLDER]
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
        NotificationCenter.default.addObserver(self, selector: #selector(downloadsChanged), name: .noriDownloads, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(networkBack), name: .noriNetworkBack, object: nil)
        // The marks are not followed while the screen is off.
        NotificationCenter.default.addObserver(self, selector: #selector(followDownloads), name: UIApplication.didBecomeActiveNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(playlistsSynced), name: .noriPlaylists, object: nil)
        if PageController.libraryPages.contains(kind) {
            NotificationCenter.default.addObserver(self, selector: #selector(filesChanged), name: .noriDevices, object: nil)
        }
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
        let delete = kind == NORI_PAGE_RADIO ? { [weak self] in self?.delete(station: item) ?? () } : nil
        SongMenu.show(item, token: list, index: item.index, from: self, edited: { [weak self] in self?.reload() }, delete: delete) { [weak self] page in
            self?.navigationController?.pushViewController(page, animated: true)
        }
    }

    deinit {
        for read in Set([token, listed]) where read != 0 { Core.shared.forget(read) }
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

    /// An edit retires the previous answer and its callback before the next read's typing delay.
    func clearAnswer() {
        for read in Set([token, listed]) where read != 0 { Core.shared.forget(read) }
        (token, listed) = (0, 0)
        answer = nil
        list = 0
        more = false
        empty.isHidden = true
        if !rows.isEmpty {
            rows = []
            tableView.reloadData()
        }
        sketch?.wait(in: tableView, look: look)
    }

    /// Imported playlists synced by themselves. Refresh pages that show them.
    @objc private func playlistsSynced() {
        if kind == NORI_PAGE_PLAYLISTS || kind == NORI_PAGE_PLAYLIST || kind == NORI_PAGE_LIBRARY { reload() }
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        if waitsShown != libraryWaits || stale { reload() }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        followDownloads()
    }

    /// What the page lists changed while it was out of sight: it is read again as it comes back.
    private var stale = false

    private func refresh() {
        if viewIfLoaded?.window != nil { reload() } else { stale = true }
    }

    /// The page shows why it could not be read, rather than what it holds.
    private var failed = false

    @objc private func networkBack() {
        if failed { refresh() }
    }

    /// A download was started, stopped or removed: a list of what is here is read again, any other has its
    /// marks painted again where it stands.
    @objc private func downloadsChanged() {
        switch kind {
        case NORI_PAGE_DOWNLOADS, NORI_PAGE_DOWNLOADED_ALBUM, NORI_PAGE_DOWNLOADED_ARTIST, NORI_PAGE_DOWNLOADED_PLAYLIST: refresh()
        case NORI_PAGE_HOME where Core.shared.now.offline: refresh()
        default: followDownloads()
        }
    }

    /// Reads the download marks of the page's songs, off the main thread, and paints the rows in sight and the
    /// head by them; again each second while a song of the page is on its way and the page is on a lit screen.
    @objc private func followDownloads() { readMarks(ticking: false) }

    private func readMarks(ticking: Bool) {
        marking?.invalidate()
        marking = nil
        guard list != 0, kind != NORI_PAGE_DOWNLOADS, viewIfLoaded?.window != nil, UIApplication.shared.applicationState == .active else { return }
        let (list, page) = (list, headed ? Int32(1) : 0)
        let count = rows.reduce(0) { most, row in row.section.items.reduce(most) { $1.kind == "song" ? max($0, $1.index + 1) : $0 } }
        PageController.marksQueue.async { [weak self] in
            var read = [UInt8](repeating: 0, count: count)
            let n = nori_ios_list_marks(list, page, 0, Int32(count), &read)
            let going = nori_ios_list_downloading(list) != 0
            DispatchQueue.main.async { self?.took(marks: Array(read.prefix(Int(n))), of: list, going: going, ticking: ticking) }
        }
    }

    private func took(marks now: [UInt8], of list: UInt64, going: Bool, ticking: Bool) {
        guard list == self.list else { return }
        let moved = now != marks
        marks = now
        if moved { paintVisibleRows() }
        if moved || !ticking, headed, let answer, let acts = headActs(answer.head), acts != actsShown { hero(answer) }
        guard going, marking == nil, viewIfLoaded?.window != nil, UIApplication.shared.applicationState == .active else { return }
        marking = Timer.scheduledTimer(timeInterval: 1, target: Weak(self), selector: #selector(Weak.fire), userInfo: nil, repeats: false)
        marking?.tolerance = 0.3
    }

    private static let marksQueue = DispatchQueue(label: "nori.marks", qos: .userInitiated)
    /// The marks as last read, by the songs' places in the list; empty until then, the rows as they came.
    private var marks: [UInt8] = []
    private var marking: Timer?

    /// Fires for a page without keeping it.
    private final class Weak: NSObject {
        weak var page: PageController?
        init(_ page: PageController) { self.page = page }
        @objc func fire() { page?.readMarks(ticking: true) }
    }

    /// `item` with its download mark as it is now.
    private func marked(_ item: Item) -> Item {
        guard item.kind == "song", !item.station, marks.indices.contains(item.index) else { return item }
        var item = item
        item.download = Int(marks[item.index])
        return item
    }

    /// Puts `items` in the rows of section `key` as they show, as many as it had.
    func repaint(section key: String, _ items: [Item]) {
        guard let at = rows.firstIndex(where: { $0.section.key == key }), rows[at].section.items.count == items.count else { return }
        rows[at].section.items = items
        paintVisibleRows()
    }

    @objc private func filesChanged() {
        if viewIfLoaded?.window != nil && waitsShown != libraryWaits { reload() }
    }

    @objc func reload() {
        if let given {
            return took(PageAnswer(sections: given), appending: false)
        }
        // The rows shown stay the last read's until another's take their place: a tap plays from it.
        if token != 0 { if token == listed { Core.shared.mute(token) } else { Core.shared.forget(token) } }
        stale = false
        waitsShown = libraryWaits
        guard Core.shared.isOpen else {
            finishRefresh()
            showClosed()
            sketch?.finish([empty])
            return
        }
        if waitsShown != 0 {
            token = 0
            answer = nil
            list = 0
            more = false
            finishRefresh()
            if waitsShown == 2 {
                showEmpty(Say.jamWaitingToJoin, "")
            } else {
                showEmpty(Say.libraryElsewhere, Say.waitingForFiles, step: (Say.yourDevices, { [weak self] in
                    self?.navigationController?.pushViewController(YourDevicesPage(), animated: true)
                }))
            }
            sketch?.finish([empty])
            return
        }
        token = Core.shared.read(kind, arg) { [weak self] a in self?.took(a, appending: false) }
        if answer == nil {
            empty.isHidden = true
            sketch?.wait(in: tableView, look: look)
        }
    }

    private(set) lazy var sketch = PageSketch(kind)

    func took(_ a: PageAnswer, appending next: Bool) {
        // The first page asked for again takes the place of all of it.
        let appending = next && a.raw["from"] as? Int != 0
        finishRefresh()
        defer { sketch?.finish([hero as UIView?, empty].compactMap { $0 }) }
        if a.raw["closed"] != nil {
            showClosed()
            return
        }
        if let code = a.error {
            if rows.isEmpty {
                let said = Say.pageFailure(code, a.detail)
                showEmpty(said.title, said.detail, step: (Say.tryAgain, { [weak self] in
                    self?.empty.isHidden = true
                    self?.reload()
                }))
                failed = true
            } else {
                // What shows of a list may not be all of it: its end asks again.
                more = true
            }
            return
        }
        failed = false
        if !appending, listed != token {
            if listed != 0 { Core.shared.forget(listed) }
            listed = token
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
        if a.list != 0 {
            if a.list != list { marks = [] }
            list = a.list
        }
        if tableView.isEditing && a.head["reorderable"] as? Bool != true {
            tableView.setEditing(false, animated: false)
        }
        if rows.isEmpty && a.head.isEmpty {
            showEmpty(kind == NORI_PAGE_RADIO ? Say.noStations : Say.nothingHere, "")
        } else {
            empty.isHidden = true
        }
        paintedCurrent = Core.shared.now.song?.id
        tableView.reloadData()
        tableView.layoutIfNeeded()
        followDownloads()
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
        header.held = { [weak self] in self?.menu(for: Item(head)) }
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
        sorts = sortRow(head)
        navigationController?.setNeedsStatusBarAppearanceUpdate()
    }

    /// A playlist's order over its songs (its head's `sorts`), as the Library's lists offer theirs.
    private var sorts: UIView?
    private var movingSong = false
    private static let sortRowHeight: CGFloat = 48

    /// The bar of a playlist's orders, in the page's colors: a pick keeps it for this playlist and reads
    /// the page again in it.
    private func sortRow(_ head: [String: Any]) -> UIView? {
        guard kind == NORI_PAGE_PLAYLIST else { return nil }
        let keep = { [weak self] (name: String) -> [String: Any]? in
            guard let list = self?.list else { return nil }
            return takenJSON(name.withCString { nori_ios_playlist_sort(list, $0) }) as? [String: Any]
        }
        guard let bar = SortBar(orders: head["sorts"] as? [String: Any], reversible: true, keep: keep, look: look,
                                changed: { [weak self] in self?.reload() }, asking: { [weak self] in self?.present($0, animated: true) }) else { return nil }
        let row = UIView()
        bar.translatesAutoresizingMaskIntoConstraints = false
        row.addSubview(bar)
        var end = row.trailingAnchor
        // Keep ordinary swipes and long presses outside the native reorder mode.
        if head["reorderable"] as? Bool == true {
            let grip = GlyphButton(Glyph.draw(Iconoir.menu, 20), Say.reorder)
            grip.look = look
            grip.lit = tableView.isEditing
            grip.tapped = { [weak self, weak grip] in
                guard let self, !self.movingSong else { return }
                self.tableView.setEditing(!self.tableView.isEditing, animated: true)
                grip?.lit = self.tableView.isEditing
            }
            row.addSubview(grip)
            grip.trailingAnchor.constraint(equalTo: row.trailingAnchor).isActive = true
            grip.centerYAnchor.constraint(equalTo: row.centerYAnchor).isActive = true
            end = grip.leadingAnchor
        }
        NSLayoutConstraint.activate([
            bar.leadingAnchor.constraint(equalTo: row.leadingAnchor),
            bar.trailingAnchor.constraint(equalTo: end),
            bar.centerYAnchor.constraint(equalTo: row.centerYAnchor),
        ])
        return row
    }

    /// The playlist's orders stand over its songs.
    private func sorted(_ section: Int) -> UIView? {
        rows[section].section.key == "songs" ? sorts : nil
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

    /// After Play: the record's or playlist's seal where it shows one, or a mix's Save as playlist (the
    /// account's).
    private func ownGlyphs(_ head: [String: Any]) -> [UIView] {
        let kind = head["k"] as? String ?? ""
        let item = Item(head)
        guard !item.external else { return [] }
        // A playlist's seal: saved to the account's library, or sealed on this iPod where the account can't keep it.
        let seals = kind == "playlist" && head["seals"] as? Bool == true
        if kind == "album" || kind == "artist" || seals {
            guard Core.shared.rules.stars || seals else { return [] }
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
    private func headActs(_ head: [String: Any]) -> [[String: Int]]? {
        let flag: Int32 = head[kind == NORI_PAGE_PLAYLIST ? "imported" : "refreshable"] as? Bool == true ? 1 : 0
        return takenJSON(arg.withCString { nori_ios_page_actions(list, kind, flag, $0) }) as? [[String: Int]]
    }

    /// What the head's glyphs were drawn from.
    private var actsShown: [[String: Int]] = []

    private func actionGlyphs(_ head: [String: Any]) -> [UIView] {
        let (kind, arg, list) = (self.kind, self.arg, self.list)
        actsShown = headActs(head) ?? []
        let lines = actsShown
        return lines.compactMap { line -> UIView? in
            let b: GlyphButton
            switch line["a"] {
            case 0:
                let act = Int32(line["act"] ?? 0)
                let icon = act == 2 ? Iconoir.checkCircle : act == 3 ? Iconoir.xmark : Iconoir.download
                b = GlyphButton(Glyph.draw(icon, 24), Say.downloadEntry(Int(act), line["n"] ?? 0), quiet: true)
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
                    let name = self.heroTitle(head)
                    SongMenu.share(name, line: head["s"] as? String ?? "", cover: head["c"] as? String, from: self) { lasts, downloads, inNori in
                        arg.withCString { id in name.withCString { nori_ios_page_share(kind, id, $0, lasts, downloads, inNori) } }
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
                case .success:
                    NotificationCenter.default.post(name: .noriDownloads, object: nil)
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
        // The pages that list favorites or go by them. Any other keeps its rows and where it was scrolled to.
        if kind == NORI_PAGE_STARRED || kind == NORI_PAGE_HOME || kind == NORI_PAGE_LIBRARY || (kind == NORI_PAGE_ALBUMS && arg == NORI_ALBUMS_FAVORITES) {
            refresh()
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
            let item = marked(rows[path.section].section.items[path.row])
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

    /// A section's title: none for a page's one list; a shelf's, the row's words, or a source's own. Library
    /// > All's shelves are each titled, even alone: each is the head of another section.
    private func heading(_ section: Int) -> String? {
        let s = rows[section].section
        let one = rows.count == 1 && kind != NORI_PAGE_LIBRARY
        if one && ((headed && !s.grid) || given != nil || (top != nil && s.key != "artistRow")) { return nil }
        if one && kind != NORI_PAGE_HOME && kind != NORI_PAGE_DOWNLOADS && kind != NORI_PAGE_ALBUMS && kind != NORI_PAGE_ARTIST { return nil }
        if s.key == "release" { return Say.release(s.raw["kind"] as? Int ?? 0) }
        let words = s.title.isEmpty ? Say.shelf(s.key) : s.title
        return words.isEmpty ? nil : words
    }

    /// What a section's arrow opens: a Home row in full, an artist's shelf as a grid, an artist's albums, a
    /// Library > All shelf's section in its own order, a genre's albums or artists as a grid.
    func whole(_ section: Int) -> (() -> Void)? {
        let s = rows[section].section
        let words = heading(section) ?? ""
        let push = { [weak self] (page: UIViewController) in self?.navigationController?.pushViewController(page, animated: true) }
        if kind == NORI_PAGE_LIBRARY, let page = (s.raw["page"] as? Int).map({ Int32($0) }) {
            return { [weak self] in
                if self?.opensSection?(page) != true { push(PageController(kind: page, title: words)) }
            }
        }
        switch s.key {
        case "artistRow":
            let id = s.raw["artistId"] as? String ?? ""
            return id.isEmpty ? nil : { push(PageController(kind: NORI_PAGE_ARTIST, arg: id, title: words)) }
        case "mixes": return nil
        case "release", "feed":
            return { push(PageController(title: words, sections: [Section(key: s.key, grid: true, items: s.items)])) }
        case "albums" where kind == NORI_PAGE_GENRE, "artists" where kind == NORI_PAGE_GENRE:
            return { push(PageController(title: words, sections: [Section(key: s.key, grid: true, items: s.items)])) }
        default:
            guard kind == NORI_PAGE_HOME, s.grid || s.key == "topSongs" else { return nil }
            return { push(PageController(kind: NORI_PAGE_HOME_ROW, arg: s.key, title: words)) }
        }
    }

    override func tableView(_ tableView: UITableView, viewForHeaderInSection section: Int) -> UIView? {
        if let sorts = sorted(section) { return sorts }
        guard let words = heading(section) else { return nil }
        let header = tableView.dequeueReusableHeaderFooterView(withIdentifier: SectionHeading.id) as? SectionHeading
            ?? SectionHeading(reuseIdentifier: SectionHeading.id)
        header.title.text.text = words
        header.title.text.textColor = look.ink
        header.title.more = whole(section)
        return header
    }

    override func tableView(_ tableView: UITableView, heightForHeaderInSection section: Int) -> CGFloat {
        if sorted(section) != nil { return PageController.sortRowHeight }
        return heading(section) == nil ? .leastNormalMagnitude : UITableView.automaticDimension
    }

    override func tableView(_ tableView: UITableView, heightForFooterInSection section: Int) -> CGFloat {
        .leastNormalMagnitude
    }

    override func tableView(_ tableView: UITableView, heightForRowAt indexPath: IndexPath) -> CGFloat {
        let r = rows[indexPath.section]
        switch r.layout {
        case .list: return UITableView.automaticDimension
        case .shelf: return ShelfCell.height(r.section.items, side: shelfSide(r.section)) + Space.tight
        case .grid: return PairCell.height(in: tableView.bounds.width)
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
            let item = marked(r.section.items[indexPath.row])
            cell.show(item, numbered: numbered, current: isCurrent(item), look: look, featured: kind == NORI_PAGE_SEARCH && r.section.key == "top")
            return cell
        }
    }

    override func tableView(_ tableView: UITableView, willDisplay cell: UITableViewCell, forRowAt indexPath: IndexPath) {
        guard more, indexPath.section == rows.count - 1,
              indexPath.row >= tableView.numberOfRows(inSection: indexPath.section) - 10 else { return }
        loadMore()
    }

    override func tableView(_ tableView: UITableView, canMoveRowAt path: IndexPath) -> Bool {
        !movingSong && answer?.head["reorderable"] as? Bool == true && rows[path.section].section.key == "songs"
    }

    override func tableView(_ tableView: UITableView, editingStyleForRowAt path: IndexPath) -> UITableViewCell.EditingStyle {
        tableView.isEditing ? .none : super.tableView(tableView, editingStyleForRowAt: path)
    }

    override func tableView(_ tableView: UITableView, shouldIndentWhileEditingRowAt path: IndexPath) -> Bool {
        false
    }

    override func tableView(_ tableView: UITableView, moveRowAt source: IndexPath, to destination: IndexPath) {
        guard source != destination, source.section == destination.section, !movingSong else { return }
        let heldList = list
        let had = rows[source.section].section
        var items = had.items
        let song = items.remove(at: source.row)
        items.insert(song, at: destination.row)
        rows[source.section].section = Section(key: had.key, grid: had.grid, items: items, title: had.title, raw: had.raw)
        movingSong = true
        DispatchQueue.global(qos: .userInitiated).async {
            let result: Result<Bool, BridgeFailure> = takeAction(nori_ios_playlist_move(heldList, Int32(source.row), Int32(destination.row)))
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.movingSong = false
                guard self.list == heldList else { return }
                if case .failure(let error) = result {
                    self.rows[source.section].section = had
                    self.tableView.reloadData()
                    Toast.show(Say.failure(error, during: Say.couldNotEditPlaylist))
                }
                self.reload()
            }
        }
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
        if item.kind == "more" {
            whole(indexPath.section)?()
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
        case "folder": push(PageController(kind: NORI_PAGE_FOLDER, arg: item.ref, title: item.title))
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
        if left && kind == NORI_PAGE_RADIO {
            action = UIContextualAction(style: .destructive, title: Say.remove) { [weak self] _, _, done in
                self?.delete(station: item)
                done(false)
            }
        } else if left && nori_ios_playlist_edits(list, index) & NORI_EDIT_REMOVE != 0 {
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
            guard code >= 0, !((item.external || item.station) && (starring || code == NORI_SWIPE_DOWNLOAD)) else { return none }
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
                    NotificationCenter.default.post(name: .noriDownloads, object: nil)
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
        let sheet = Sheet(item.title, item.subtitle.isEmpty ? nil : item.subtitle, cover: item.cover)
        let first = {
            if !Core.shared.rules.asks {
                sheet.add(Say.play, glyph: Glyph.draw(Iconoir.play, 20)) { item.ref.withCString { nori_ios_play_collection(kind, $0, 0) } }
            }
            sheet.add(Say.shuffle, glyph: Glyph.draw(Iconoir.shuffle, 20)) { item.ref.withCString { nori_ios_play_collection(kind, $0, 1) } }
            sheet.add(Say.playNext, glyph: Glyph.draw(Iconoir.playlistPlay, 20)) { item.ref.withCString { nori_ios_enqueue_collection(kind, $0, 1) } }
            sheet.add(Say.addToQueue, glyph: Glyph.draw(Iconoir.playlist, 20)) { item.ref.withCString { nori_ios_enqueue_collection(kind, $0, 0) } }
        }
        let last = {
            if kind != NORI_PAGE_PLAYLIST && !item.external && Core.shared.rules.stars {
                let on = Core.shared.isFavorite(item)
                sheet.add(on ? Say.removeFromFavorites : Say.addToFavorites, glyph: Glyph.draw(on ? Iconoir.seal : Iconoir.sealOutline, 20)) {
                    Core.shared.favorite(item, !on)
                }
            }
        }
        // What needs nothing read shows at once; the rest joins it as the songs and what the playlist allows
        // are read, off the main thread.
        first()
        last()
        sheet.show(from: self)
        let offersDownloads = !item.external && Core.shared.rules.downloads
        let album = (kind == NORI_PAGE_ALBUM || kind == NORI_PAGE_DOWNLOADED_ALBUM) && Core.shared.rules.playlists
        guard offersDownloads || album || kind == NORI_PAGE_PLAYLIST else { return }
        DispatchQueue.global(qos: .userInitiated).async {
            let menu: Result<[String: Any], BridgeFailure> = item.ref.withCString { takeAction(nori_ios_collection_menu(kind, $0)) }
            DispatchQueue.main.async { [weak self] in
                guard let self, sheet.presentingViewController != nil else { return }
                switch menu {
                case .success(let actions): sheet.refill {
                    first()
                    if let list = actions["album"] as? UInt64 {
                        sheet.add(Say.addToPlaylist, glyph: Glyph.draw(Iconoir.plusCircle, 20)) { [weak self] in
                            if let self { SongMenu.pickPlaylist(token: list, index: -1, from: self) }
                        }
                    }
                    if offersDownloads, let entries = actions["downloads"] as? [[String: Int]] {
                        PageController.add(entries, to: sheet, from: self) { act in
                            item.ref.withCString { takeAction(nori_ios_collection_download_act(kind, $0, act)) }
                        }
                    }
                    if let text = actions["m3u"] as? String {
                        sheet.add(L("Copy M3U"), glyph: Glyph.draw(Iconoir.playlist, 20)) {
                            UIPasteboard.general.string = text
                        }
                    }
                    if actions["editable"] as? Bool == true {
                        sheet.add(Say.editPlaylist, glyph: Glyph.draw(Iconoir.editPencil, 20)) { [weak self] in
                            let editor = PlaylistEditor(item, picture: actions["picture"] as? Bool == true) { [weak self] in self?.reload() }
                            self?.present(editor, animated: false)
                        }
                        sheet.add(Say.deleteNamed(item.title), glyph: Glyph.draw(Iconoir.trash, 20), destructive: true) { [weak self] in self?.delete(playlist: item) }
                    }
                    last()
                }
                case .failure(let error):
                    Toast.show(Say.failure(error, during: Say.couldNotLoadSongs))
                }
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
            let words = act == 0 ? Say.download : act == 1 ? Say.downloadOther(n) : act == 3 ? Say.downloadEntry(3, n) : (partly ? Say.removeDownloaded(n) : Say.removeDownloads)
            let icon = act == 2 ? Iconoir.trash : act == 3 ? Iconoir.xmark : Iconoir.download
            sheet.add(words, glyph: Glyph.draw(icon, 20), destructive: act == 2) {
                download(Int32(act), n: n, from: host, run: run)
            }
        }
    }

    /// Asks, then deletes `station` off its server and reads this page again.
    private func delete(station: Item) {
        let (list, index) = (self.list, Int32(station.index))
        let ask = Sheet(Say.deleteNamed(station.title) + "?")
        ask.add(Say.deleteNamed(station.title), glyph: Glyph.draw(Iconoir.trash, 20), destructive: true) { [weak self] in
            off({ takeAction(nori_ios_station_delete(list, index)) }) { [weak self] (result: Result<Bool, BridgeFailure>) in
                switch result {
                case .success: self?.reload()
                case .failure(let error): Toast.show(error.code.map { Say.failure($0, error.detail) } ?? Say.failed)
                }
            }
        }
        ask.show(from: self)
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
    /// Runs `run` on a tap, or on `event`; the closure is kept with the control.
    func addAction(for event: UIControl.Event? = nil, _ run: @escaping () -> Void) {
        let target = Action(run)
        objc_setAssociatedObject(self, &Action.key, target, .OBJC_ASSOCIATION_RETAIN)
        addTarget(target, action: #selector(Action.fire), for: event ?? (self is UISwitch ? .valueChanged : .touchUpInside))
    }
}

private final class Action: NSObject {
    static var key = 0
    private let run: () -> Void
    init(_ run: @escaping () -> Void) { self.run = run }
    @objc func fire() { run() }
}

private final class PlaylistEditor: UIViewController, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
    private let item: Item
    private let picture: Bool
    private let saved: () -> Void
    private let name = UITextField()
    private let preview = UIImageView()
    private let card = UIView()
    private lazy var center = card.centerYAnchor.constraint(equalTo: view.centerYAnchor)
    private lazy var save = TextAction(Say.save) { [weak self] in self?.submit() }

    init(_ item: Item, picture: Bool, saved: @escaping () -> Void) {
        self.item = item
        self.picture = picture
        self.saved = saved
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .overFullScreen
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = UIColor.black.withAlphaComponent(0.3)
        let pad: CGFloat = 16
        card.backgroundColor = Theme.background
        card.layer.cornerRadius = Radius.cover + pad
        let heading = label(Fonts.font(18, .semibold), Theme.label)
        heading.text = Say.editPlaylist
        name.text = item.title
        name.textColor = Theme.label
        name.font = Fonts.font(16)
        name.clearButtonMode = .whileEditing
        name.returnKeyType = .done
        name.addTarget(self, action: #selector(update), for: .editingChanged)
        name.addTarget(self, action: #selector(submit), for: .editingDidEndOnExit)
        let parts = UIStackView(arrangedSubviews: [heading])
        parts.axis = .vertical
        parts.spacing = Space.row
        if picture {
            let art = CoverView()
            art.show(item.cover, points: 64)
            art.layer.cornerRadius = Radius.cover
            art.clipsToBounds = true
            art.isUserInteractionEnabled = true
            art.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(pick)))
            preview.contentMode = .scaleAspectFill
            preview.translatesAutoresizingMaskIntoConstraints = false
            art.addSubview(preview)
            NSLayoutConstraint.activate([
                art.widthAnchor.constraint(equalToConstant: 64), art.heightAnchor.constraint(equalTo: art.widthAnchor),
                preview.widthAnchor.constraint(equalTo: art.widthAnchor), preview.heightAnchor.constraint(equalTo: art.heightAnchor),
                preview.centerXAnchor.constraint(equalTo: art.centerXAnchor), preview.centerYAnchor.constraint(equalTo: art.centerYAnchor)
            ])
            let choose = TextAction(Say.choosePicture) { [weak self] in self?.pick() }
            let row = UIStackView(arrangedSubviews: [art, choose, UIView()])
            row.alignment = .center
            parts.addArrangedSubview(row)
        }
        parts.addArrangedSubview(name)
        parts.addArrangedSubview(hairlineView(Theme.hairline))
        let cancel = TextAction(Say.cancel) { [weak self] in self?.dismiss(animated: false) }
        parts.addArrangedSubview(UIStackView(arrangedSubviews: [UIView(), cancel, save]))
        view.addSubview(card)
        card.addSubview(parts)
        card.translatesAutoresizingMaskIntoConstraints = false
        parts.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            card.centerXAnchor.constraint(equalTo: view.centerXAnchor), center,
            card.widthAnchor.constraint(equalTo: view.widthAnchor, constant: -2 * Space.gutter),
            parts.leadingAnchor.constraint(equalTo: card.leadingAnchor, constant: pad), parts.trailingAnchor.constraint(equalTo: card.trailingAnchor, constant: -pad),
            parts.topAnchor.constraint(equalTo: card.topAnchor, constant: pad), parts.bottomAnchor.constraint(equalTo: card.bottomAnchor, constant: -Space.tight),
            name.heightAnchor.constraint(equalToConstant: 36)
        ])
        NotificationCenter.default.addObserver(self, selector: #selector(keyboard(_:)), name: UIResponder.keyboardWillChangeFrameNotification, object: nil)
        update()
    }

    @objc private func keyboard(_ note: Notification) {
        guard let frame = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect else { return }
        let room = min(view.bounds.height, view.convert(frame, from: nil).minY)
        center.constant = max(card.bounds.height / 2, room / 2) - view.bounds.height / 2
    }

    @objc private func update() {
        let text = (name.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        save.isEnabled = !text.isEmpty && (text != item.title || preview.image != nil)
        save.alpha = save.isEnabled ? 1 : 0.4
    }

    @objc private func pick() {
        guard UIImagePickerController.isSourceTypeAvailable(.photoLibrary) else { return Toast.show(Say.pictureError(2)) }
        let picker = UIImagePickerController()
        picker.delegate = self
        picker.sourceType = .photoLibrary
        picker.allowsEditing = true
        present(picker, animated: true)
    }

    func imagePickerControllerDidCancel(_ picker: UIImagePickerController) { picker.dismiss(animated: true) }

    func imagePickerController(_ picker: UIImagePickerController, didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]) {
        picker.dismiss(animated: true)
        guard let image = (info[.editedImage] ?? info[.originalImage]) as? UIImage else { return Toast.show(Say.pictureError(2)) }
        preview.image = image
        update()
    }

    @objc private func submit() {
        guard save.isEnabled, let text = name.text else { return }
        let image = preview.image
        let playlist = item
        view.isUserInteractionEnabled = false
        DispatchQueue.global(qos: .userInitiated).async {
            let data = image?.jpegData(compressionQuality: 0.95) ?? Data()
            let result: Result<Bool, BridgeFailure> = image != nil && data.isEmpty ? .success(false) : data.withUnsafeBytes { bytes in
                takeAction(nori_ios_playlist_save(playlist.ref, playlist.title, text, bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count))
            }
            DispatchQueue.main.async {
                self.view.isUserInteractionEnabled = true
                switch result {
                case .success(true):
                    self.dismiss(animated: false, completion: self.saved)
                    Toast.show(Say.playlistSaved)
                case .success(false): Toast.show(Say.pictureError(2))
                case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotEditPlaylist))
                }
            }
        }
    }
}
