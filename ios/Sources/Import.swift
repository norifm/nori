import UIKit

/// An import under review, as Android's: the list's name with Create playlist, how many of its songs were
/// found, then a row per song, the song found or the list's own words with Not found or Left out. A tap
/// offers what may stand in for it, a search for others and Leave out. The review is the core's
/// (`nori_ios_import_review`); its songs are matched a page at a time while the page is open.
final class ImportPage: UIViewController, UITableViewDataSource, UITableViewDelegate {
    private let table = UITableView(frame: .zero, style: .plain)
    private let edge = UnderEdge(Theme.background)
    private var review: [String: Any] = [:]
    private var rows: [[String: Any]] = []
    /// The playlists, read again once one is made; or the playlist whose sync's songs not found it shows.
    private weak var playlists: PageController?
    private var matching = false

    init(playlists: PageController?) {
        self.playlists = playlists
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Theme.background
        table.backgroundColor = .clear
        table.separatorStyle = .none
        table.dataSource = self
        table.delegate = self
        table.register(ItemCell.self, forCellReuseIdentifier: ItemCell.id)
        table.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(table)
        NSLayoutConstraint.activate([
            table.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            table.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            table.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            table.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        edge.pin(in: view, under: view.safeAreaLayoutGuide.topAnchor)
        edge.follow(table)
        show()
        matchMore()
        for back in [Notification.Name.noriNetworkBack, UIApplication.didBecomeActiveNotification] {
            NotificationCenter.default.addObserver(self, selector: #selector(goOn), name: back, object: nil)
        }
    }

    /// Looks on for the songs still to be found, where a failure or a locked screen stopped it.
    @objc private func goOn() {
        if rows.contains(where: { $0["state"] as? Int == 0 }) { matchMore() }
    }

    /// The core's review, drawn again.
    private func show() {
        guard let d = takenJSON(nori_ios_import_review()) as? [String: Any] else { return }
        review = d
        rows = d["rows"] as? [[String: Any]] ?? []
        let name = Say.importName(d["name"] as? String)
        title = name
        let answering = d["answering"] as? Bool == true
        let create = TextAction(answering ? Say.done : Say.createPlaylist) { [weak self] in answering ? self?.done() : self?.create() }
        create.isHidden = !answering && d["ready"] as? Bool != true
        let head = UIStackView(arrangedSubviews: [PageTitle(name), caption(d)])
        head.axis = .vertical
        head.spacing = 4
        let bar = UIStackView(arrangedSubviews: [head, create])
        bar.alignment = .bottom
        bar.isLayoutMarginsRelativeArrangement = true
        bar.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 0, leading: 0, bottom: 10, trailing: Space.tight)
        bar.frame.size = bar.systemLayoutSizeFitting(CGSize(width: view.bounds.width, height: 0), withHorizontalFittingPriority: .required, verticalFittingPriority: .fittingSizeLevel)
        table.tableHeaderView = bar
        table.reloadData()
    }

    /// How far looking for the songs is and about how long the rest takes, with a bar, then how many were
    /// found; and that Spotify gave only part of the list.
    private func caption(_ d: [String: Any]) -> UIView {
        let words = label(Fonts.font(13, .regular, .footnote), Theme.secondary, lines: 0)
        let looked = d["looked"] as? Int ?? 0
        let finding = looked < rows.count
        let found = finding ? Say.importFinding(looked, of: rows.count, secondsLeft: d["left"] as? Int) : Say.importFound(d["found"] as? Int ?? 0, of: rows.count)
        words.text = d["cut"] as? Bool == true ? "\(found) · \(Say.importCut(rows.count))" : found
        let pad = UIStackView(arrangedSubviews: [words])
        pad.axis = .vertical
        pad.spacing = 8
        if finding {
            let bar = UIProgressView(progressViewStyle: .bar)
            bar.progressTintColor = Theme.label
            bar.trackTintColor = Theme.label.withAlphaComponent(0.22)
            bar.progress = Float(looked) / Float(max(rows.count, 1))
            pad.addArrangedSubview(bar)
        }
        pad.isLayoutMarginsRelativeArrangement = true
        pad.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 0, leading: Space.gutter, bottom: 0, trailing: 0)
        return pad
    }

    /// Matches the next page, and the one after, until every song was looked for or the page is gone.
    private func matchMore() {
        guard !matching else { return }
        matching = true
        off({ takeAction(nori_ios_import_match()) as Result<Bool, BridgeFailure> }) { [weak self] result in
            guard let self else { return }
            self.matching = false
            switch result {
            case .success(let more):
                self.show()
                if more, self.view.window != nil { self.matchMore() }
            case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotCreatePlaylist))
            }
        }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        goOn()
    }

    func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int { rows.count }

    func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = tableView.dequeueReusableCell(withIdentifier: ItemCell.id, for: indexPath) as! ItemCell
        cell.show(Item(shown(rows[indexPath.row])), numbered: false)
        return cell
    }

    /// Row `r` as a list row: its song once found, else the list's words and what became of them.
    private func shown(_ r: [String: Any]) -> [String: Any] {
        if let song = r["song"] as? [String: Any] { return song }
        let artist = r["s"] as? String ?? ""
        let state: String
        switch r["state"] as? Int {
        case 2: state = Say.importNotFound
        case 3: state = Say.importLeftOut
        default: state = ""
        }
        return ["k": "entry", "t": r["t"] as? String ?? "", "s": [artist, state].filter { !$0.isEmpty }.joined(separator: " · ")]
    }

    func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        let row = Int32(indexPath.row)
        guard rows[indexPath.row]["state"] as? Int != 0 else { return }
        standIns(row, query: taken(nori_ios_import_query(row)) ?? "")
    }

    /// What may stand in for row `row`'s song, searched by `query`, on a sheet with Search and Leave out.
    private func standIns(_ row: Int32, query: String) {
        off({ query.withCString { takeAction(nori_ios_import_candidates(row, $0)) } as Result<[[String: Any]], BridgeFailure> }) { [weak self] result in
            guard let self else { return }
            let songs: [[String: Any]]
            switch result {
            case .success(let found): songs = found
            case .failure(let error): return Toast.show(Say.failure(error, during: Say.search))
            }
            let sheet = Sheet(self.rows[Int(row)]["t"] as? String, songs.isEmpty ? Say.importNotFound : nil)
            for (i, s) in songs.enumerated() {
                let item = Item(s)
                sheet.add(item.title, subtitle: item.subtitle) { [weak self] in
                    nori_ios_import_choose(row, Int32(i))
                    self?.show()
                }
            }
            sheet.add(Say.search + "…") { [weak self] in self?.searchAgain(row, query: query) }
            sheet.add(Say.leaveOut) { [weak self] in
                nori_ios_import_choose(row, -1)
                self?.show()
            }
            sheet.show(from: self)
        }
    }

    private func searchAgain(_ row: Int32, query: String) {
        let ask = UIAlertController(title: Say.search, message: nil, preferredStyle: .alert)
        ask.view.tintColor = .black
        ask.addTextField { field in
            field.text = query
            field.returnKeyType = .search
        }
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        ask.addAction(UIAlertAction(title: Say.search, style: .default) { [weak self] _ in
            let words = ask.textFields?.first?.text?.trimmingCharacters(in: .whitespaces) ?? ""
            if !words.isEmpty { self?.standIns(row, query: words) }
        })
        present(ask, animated: true)
    }

    /// The songs a sync could not find answered with those chosen; back to the playlist.
    private func done() {
        guard !sending else { return }
        sending = true
        let name = Say.importName(review["name"] as? String)
        off({ takeAction(nori_ios_import_done()) as Result<Int, BridgeFailure> }) { [weak self] result in
            self?.sending = false
            switch result {
            case .success(let added):
                if added > 0 { Toast.show(Say.addedToPlaylist(name)) }
                self?.playlists?.reload()
                self?.navigationController?.popViewController(animated: true)
            case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotSync))
            }
        }
    }

    /// Asks the new playlist's name, the list's to start with, and makes it.
    private func create() {
        let ask = UIAlertController(title: Say.newPlaylist, message: nil, preferredStyle: .alert)
        ask.view.tintColor = .black
        let listed = Say.importName(review["name"] as? String)
        ask.addTextField { field in
            field.text = listed
            field.placeholder = Say.name
            field.returnKeyType = .done
        }
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        ask.addAction(UIAlertAction(title: Say.create, style: .default) { [weak self] _ in
            let name = ask.textFields?.first?.text?.trimmingCharacters(in: .whitespaces) ?? ""
            if !name.isEmpty { self?.create(named: name) }
        })
        present(ask, animated: true)
    }

    /// The playlist is being made, or its songs added: one press does it.
    private var sending = false

    private func create(named name: String) {
        guard !sending else { return }
        sending = true
        off({ name.withCString { takeAction(nori_ios_import_create($0)) } as Result<Bool, BridgeFailure> }) { [weak self] result in
            self?.sending = false
            switch result {
            case .success:
                Toast.show(Say.playlistCreated(name))
                self?.playlists?.reload()
                self?.navigationController?.popViewController(animated: true)
            case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotCreatePlaylist))
            }
        }
    }
}

/// Picks a playlist file (an M3U, or a Spotify data export's zip or JSON) and hands its lists on: none is
/// said, one is reviewed, several are offered on a sheet.
final class ImportFilePicker: NSObject, UIDocumentPickerDelegate {
    private weak var host: UIViewController?
    private let review: () -> Void
    /// Kept while the picker is up: it holds its delegate weakly.
    private static var shown: ImportFilePicker?

    private init(host: UIViewController, review: @escaping () -> Void) {
        self.host = host
        self.review = review
    }

    static func pick(from host: UIViewController, review: @escaping () -> Void) {
        let picker = UIDocumentPickerViewController(documentTypes: ["public.data", "public.content"], in: .import)
        let me = ImportFilePicker(host: host, review: review)
        shown = me
        picker.delegate = me
        host.present(picker, animated: true)
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        defer { ImportFilePicker.shown = nil }
        guard let url = urls.first, let data = try? Data(contentsOf: url) else { return Toast.show(Say.importFileEmpty) }
        let name = url.lastPathComponent
        let lists = data.withUnsafeBytes { bytes in
            name.withCString { takenJSON(nori_ios_import_file($0, bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count)) }
        } as? [[String: Any]] ?? []
        guard let host else { return }
        switch lists.count {
        case 0: Toast.show(Say.importFileEmpty)
        case 1: if nori_ios_import_list(0) { review() }
        default:
            let sheet = Sheet(Say.playlistsInFile)
            for (i, l) in lists.enumerated() {
                sheet.add(Say.importName(l["name"] as? String), subtitle: Say.songs(l["songs"] as? Int ?? 0)) { [review] in
                    if nori_ios_import_list(Int32(i)) { review() }
                }
            }
            sheet.show(from: host)
        }
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        ImportFilePicker.shown = nil
    }
}
