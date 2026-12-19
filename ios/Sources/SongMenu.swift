import UIKit

/// The song menu the core lays out (`nori_ios_song_menu`) and what each line does. Lines that reach the
/// server run off the main thread and say how it went.
enum SongMenu {
    /// Shows song `index` of list `token`'s menu over `host`, laid out as Android's: the song with its seal
    /// and details, its names opening their pages, its format with the bare glyphs, then the lines in two
    /// groups. `player`: opened from the player card; `go` opens a page (album, artist); `edited`: the song
    /// moved in or left its playlist.
    static func show(_ song: Item, token: UInt64, index: Int, from host: UIViewController, player: Bool = false,
                     edited: (() -> Void)? = nil, go: @escaping (UIViewController) -> Void) {
        let starred: Int32 = Core.shared.isFavorite(song) ? 1 : 0
        DispatchQueue.global(qos: .userInitiated).async {
            let d = takenJSON(nori_ios_song_menu(token, Int32(index), starred, player ? 1 : 0)) as? [String: Any]
            let edits = nori_ios_playlist_edits(token, Int32(index))
            DispatchQueue.main.async {
                guard let d else { return }
                let items = d["items"] as? [[String: Any]] ?? []
                let details = d["details"] as? [String: Any] ?? [:]
                let sheet = Sheet(song.title, cover: song.cover)
                let run = { (a: Int, item: [String: Any]) in
                    sheet.close { act(a, item, song: song, token: token, index: index, details: details, host: host, go: go) }
                }
                let at = { (place: Int) in items.filter { $0["place"] as? Int == place } }
                sheet.titleGlyphs = at(0).map { item in
                    item["a"] as? Int == 0 ? seal(song, item) : bare(item, quiet: false, run)
                }
                sheet.names = names(song, at(1), run)
                sheet.under = (quality(details), at(2).map { bare($0, quiet: true, run) })
                for item in at(3) {
                    guard let a = item["a"] as? Int else { continue }
                    sheet.add(Say.songAction(a, item), glyph: glyph(a, item), enabled: item["enabled"] as? Bool ?? true,
                              more: item["more"] as? Bool ?? false) {
                        act(a, item, song: song, token: token, index: index, details: details, host: host, go: go)
                    }
                }
                let lines: [(Int32, String, [GlyphPart])] = [(NORI_EDIT_MOVE_UP, Say.moveUp, Iconoir.navArrowUp),
                                                             (NORI_EDIT_MOVE_DOWN, Say.moveDown, Iconoir.navArrowDown),
                                                             (NORI_EDIT_REMOVE, Say.removeFromPlaylist, Iconoir.xmark)]
                for (edit, words, glyph) in lines where edits & edit != 0 {
                    sheet.add(words, glyph: Glyph.draw(glyph, 20), destructive: edit == NORI_EDIT_REMOVE) {
                        off({ takeAction(nori_ios_playlist_edit(token, Int32(index), edit)) }) { (result: Result<Bool, BridgeFailure>) in
                            switch result {
                            case .success: edited?()
                            case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotEditPlaylist))
                            }
                        }
                    }
                }
                sheet.show(from: host)
            }
        }
    }

    /// A bare glyph of the head that closes the menu and does its line.
    private static func bare(_ item: [String: Any], quiet: Bool, _ run: @escaping (Int, [String: Any]) -> Void) -> UIView {
        let a = item["a"] as? Int ?? -1
        let b = GlyphButton(glyph(a, item), Say.songAction(a, item), quiet: quiet, side: 40)
        b.isEnabled = item["enabled"] as? Bool ?? true
        b.addAction { run(a, item) }
        return b
    }

    /// The seal beside the title: stays open, turning as the song is marked.
    private static func seal(_ song: Item, _ item: [String: Any]) -> UIView {
        var on = item["on"] as? Bool ?? true
        let b = GlyphButton(glyph(0, ["on": on]), Say.songAction(0, ["on": on]), side: 40)
        b.lit = !on
        b.addAction { [weak b] in
            Core.shared.favorite(song, on)
            on.toggle()
            b?.setImage(glyph(0, ["on": on]), for: .normal)
            b?.lit = !on
        }
        return b
    }

    /// The song's artists, then its album: a name that opens its page in ink, one of the page the menu is
    /// on quiet.
    private static func names(_ song: Item, _ items: [[String: Any]], _ run: @escaping (Int, [String: Any]) -> Void) -> [UIView] {
        let artists = items.filter { $0["a"] as? Int == 8 }
        let line: UIView
        if artists.count > 1 {
            let links = artists.enumerated().map { i, item -> UIView in
                let name = (item["name"] as? String ?? "") + (i < artists.count - 1 ? "," : "")
                return link(name, .medium) { run(8, item) }
            }
            let row = UIStackView(arrangedSubviews: links + [UIView()])
            row.spacing = 4
            line = row
        } else {
            line = link(song.subtitle, .medium, artists.first.map { item in { run(8, item) } })
        }
        let album = items.first { $0["a"] as? Int == 7 }
        return [line, link(song.album, .regular, album.map { item in { run(7, item) } })].filter {
            ($0 as? UIButton)?.title(for: .normal)?.isEmpty != true
        }
    }

    /// A name under the title: `open` makes it a link, in ink.
    private static func link(_ words: String, _ weight: UIFont.Weight, _ open: (() -> Void)? = nil) -> UIView {
        let b = UIButton(type: .custom)
        b.setTitle(words, for: .normal)
        b.setTitleColor(open == nil ? Theme.secondary : Theme.label, for: .normal)
        b.titleLabel?.font = Fonts.font(13, open == nil ? .regular : weight, .footnote)
        b.titleLabel?.lineBreakMode = .byTruncatingTail
        b.contentHorizontalAlignment = .left
        b.heightAnchor.constraint(equalToConstant: 18).isActive = true
        if let open { b.addAction(open) } else { b.isUserInteractionEnabled = false }
        return b
    }

    private static func quality(_ d: [String: Any]) -> String {
        Fmt.quality(suffix: d["suffix"] as? String ?? "", kbps: d["kbps"] as? Int ?? 0, hz: d["hz"] as? Int ?? 0, bits: d["bits"] as? Int ?? 0)
    }

    /// Each line's glyph, as Android's song menu draws it.
    private static func glyph(_ a: Int, _ item: [String: Any]) -> UIImage {
        let parts: [GlyphPart]
        switch a {
        case 0: parts = item["on"] as? Bool ?? true ? Iconoir.sealOutline : Iconoir.seal
        case 1: parts = Iconoir.playlistPlay
        case 2: parts = Iconoir.playlist
        case 3: parts = Iconoir.plusCircle
        case 4: parts = Iconoir.trash
        case 5: parts = Iconoir.xmark
        case 6: parts = Iconoir.download
        case 7: parts = Iconoir.compactDisc
        case 8: parts = Iconoir.user
        case 9: parts = Iconoir.folderPlus
        case 10: parts = Iconoir.halfMoon
        case 11: parts = Iconoir.sparks
        case 13: parts = Iconoir.prohibition
        case 14: parts = Iconoir.shareIos
        default: parts = Iconoir.infoCircle
        }
        return Glyph.draw(parts, 20)
    }

    private static func act(_ a: Int, _ item: [String: Any], song: Item, token: UInt64, index: Int,
                            details: [String: Any], host: UIViewController, go: @escaping (UIViewController) -> Void) {
        let i = Int32(index)
        switch a {
        case 0:
            Core.shared.favorite(song, item["on"] as? Bool ?? true)
        case 3:
            pickPlaylist(token: token, index: index, from: host)
        case 7:
            guard let id = item["id"] as? String else { return }
            go(PageController(kind: NORI_PAGE_ALBUM, arg: id, title: song.album))
        case 8:
            guard let id = item["id"] as? String else { return }
            let name = item["name"] as? String ?? ""
            go(PageController(kind: NORI_PAGE_ARTIST, arg: id, title: name.isEmpty ? song.subtitle : name))
        case 9:
            _ = nori_ios_song_act(token, i, 9, 1)
            Toast.show(Say.serverDownloading)
        case 10:
            SleepTimer.pick(from: host)
        case 11:
            off({ nori_ios_song_act(token, i, 11, 0) }) { n in
                if n == 0, let words = Say.note(NORI_NOTE_NOTHING_TO_PLAY, 0) { Toast.show(words) }
            }
        case 13:
            let on = item["on"] as? Bool ?? true
            off({ nori_ios_song_act(token, i, 13, on ? 1 : 0) }) { done in Toast.show(done == 1 ? (on ? Say.excludedFromMixes : Say.backInMixes) : Say.failed) }
        case 14:
            share(song.title, line: song.subtitle, cover: song.cover, from: host) { nori_ios_song_share(token, i, $0, $1, $2) }
        case 15:
            showDetails(details, from: host)
        case 4:
            let ask = Sheet(Say.removeDownloadsTitle(1), Say.removeDownloadsNote(1))
            ask.add(Say.remove, glyph: Glyph.draw(Iconoir.trash, 20), destructive: true) {
                off({ nori_ios_song_act(token, i, 4, 0) }) { _ in
                    Toast.show(Say.downloadsRemoved(1))
                    NotificationCenter.default.post(name: .noriDownloads, object: nil)
                }
            }
            ask.show(from: host)
        default:
            // Play next, add to queue and the other downloads: the library says what it did in a note.
            _ = nori_ios_song_act(token, i, Int32(a), 0)
        }
    }

    static func pickPlaylistForQueue(from host: UIViewController) {
        off({ nori_ios_keep_queue() }) { [weak host] token in
            guard let host, token != 0 else { return }
            pickPlaylist(token: token, index: -1, from: host)
        }
    }

    /// The song at `index`, or all the songs for a negative index.
    static func pickPlaylist(token: UInt64, index: Int, from host: UIViewController) {
        let sheet = PlaylistSheet(Say.addToPlaylist)
        let at = Int32(index)
        sheet.create = { name in newPlaylist(name, from: host, create: { nori_ios_playlist_create(token, at, $0) }) }
        sheet.addSongs = { choice, p in
            off({ choice.withCString { takeAction(nori_ios_playlist_add(token, at, $0)) } }) { (result: Result<Bool, BridgeFailure>) in
                switch result {
                case .success(true): Toast.show(Say.addedToPlaylist(p.title))
                case .success(false): Toast.show(Say.takesOnlyItsSongs(p.title, on: p.on))
                case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotAddToPlaylist))
                }
            }
        }
        sheet.show(from: host)
        off({ takeAction(nori_ios_playlist_choices(token, at)) }) { (result: Result<[[String: Any]], BridgeFailure>) in
            switch result {
            case .success(let rows): sheet.showRows(rows)
            case .failure(let error): sheet.refill { sheet.add(error.code.map { Say.failure($0, error.detail) } ?? Say.failed, enabled: false) {} }
            }
        }
    }

    private static func newPlaylist(_ typed: String, from host: UIViewController, create: @escaping (UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>?) {
        let ask = UIAlertController(title: Say.newPlaylist, message: nil, preferredStyle: .alert)
        ask.view.tintColor = .black
        ask.addTextField { field in
            field.text = typed
            field.autocapitalizationType = .sentences
            field.returnKeyType = .done
        }
        ask.addAction(UIAlertAction(title: Say.cancel, style: .cancel))
        ask.addAction(UIAlertAction(title: Say.create, style: .default) { _ in
            let name = ask.textFields?.first?.text?.trimmingCharacters(in: .whitespaces) ?? ""
            guard !name.isEmpty else { return }
            off({ name.withCString { takeAction(create($0)) } }) { (result: Result<Bool, BridgeFailure>) in
                switch result {
                case .success: Toast.show(Say.playlistCreated(name))
                case .failure(let error): Toast.show(Say.failure(error, during: Say.couldNotCreatePlaylist))
                }
            }
        })
        host.present(ask, animated: true)
    }

    /// The share sheet: how long the link stays open, whether it lets people download and whether it opens
    /// in nori (as the sheet was last left), then the link, made by `make` off the main thread (`lasts` an
    /// index into the core's ShareLasts) and shared.
    static func share(_ title: String, line: String, cover: String?, from host: UIViewController,
                      make: @escaping (_ lasts: Int32, _ downloads: Int32, _ inNori: Int32) -> UnsafeMutablePointer<CChar>?) {
        var lasts = 3
        var downloads = false
        var inNori = nori_ios_share_in_nori() != 0
        let sheet = Sheet(title, line, cover: cover)
        func fill() {
            for (i, words) in Say.shareLastsChoices.enumerated() {
                sheet.add(words, subtitle: i == 0 ? Say.shareLasts : nil, checked: i == lasts, stays: true) { lasts = i; sheet.refill(fill) }
            }
            sheet.add(Say.shareDownloads, checked: downloads, more: true, stays: true) { downloads.toggle(); sheet.refill(fill) }
            sheet.add(Say.openInNori, checked: inNori, stays: true) { inNori.toggle(); sheet.refill(fill) }
            sheet.add(Say.shareLink, glyph: Glyph.draw(Iconoir.shareIos, 20), more: true) {
                let (l, d, n) = (Int32(lasts), Int32(downloads ? 1 : 0), Int32(inNori ? 1 : 0))
                DispatchQueue.global(qos: .userInitiated).async {
                    let link = taken(make(l, d, n))
                    DispatchQueue.main.async {
                        guard let link, let url = URL(string: link) else { return Toast.show(Say.failed) }
                        host.present(UIActivityViewController(activityItems: [url], applicationActivities: nil), animated: true)
                    }
                }
            }
        }
        fill()
        sheet.show(from: host)
    }

    private static func showDetails(_ d: [String: Any], from host: UIViewController) {
        let text = Say.details(d)
        let alert = UIAlertController(title: Say.detailsTitle, message: text, preferredStyle: .alert)
        alert.view.tintColor = .black
        alert.addAction(UIAlertAction(title: Say.ok, style: .cancel))
        host.present(alert, animated: true)
    }
}

/// The sleep timer's choices; the timer itself is the core's.
enum SleepTimer {
    static func pick(from host: UIViewController) {
        guard let choices = takenJSON(nori_ios_sleep_choices()) as? [[String: Any]] else { return }
        let sheet = Sheet(Say.sleepTimer)
        for c in choices {
            let minutes = c["minutes"] as? Int ?? 0
            let end = c["end"] as? Bool ?? false
            let songs = c["songs"] as? Int ?? 0
            sheet.add(Say.sleepChoice(minutes: minutes, end: end, songs: songs)) {
                nori_ios_sleep_set(UInt32(minutes), end ? 1 : 0, UInt32(songs))
            }
        }
        sheet.show(from: host)
    }
}

private final class PlaylistSheet: Sheet {
    var create: (String) -> Void = { _ in }
    var addSongs: (String, Item) -> Void = { _, _ in }
    private let search = UITextField()
    private var choices: [(String, Item)] = []
    private var labels = "[]"

    override func viewDidLoad() {
        search.placeholder = Say.search
        search.accessibilityLabel = Say.search
        search.font = Fonts.font(16)
        search.textColor = Theme.label
        search.tintColor = Theme.accent
        search.keyboardAppearance = Theme.keyboard
        search.autocorrectionType = .no
        search.clearButtonMode = .whileEditing
        search.heightAnchor.constraint(equalToConstant: 44).isActive = true
        search.addTarget(self, action: #selector(filterRows), for: .editingChanged)
        search.addTarget(self, action: #selector(done), for: .editingDidEndOnExit)
        search.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let make = TextAction(Say.newPlaylist) { [weak self] in
            guard let self else { return }
            let name = self.query
            self.close { [create = self.create] in create(name) }
        }
        let row = UIStackView(arrangedSubviews: [search, make])
        row.alignment = .center
        row.spacing = 6
        names = [row]
        super.viewDidLoad()
        NotificationCenter.default.addObserver(self, selector: #selector(keyboard(_:)), name: UIResponder.keyboardWillChangeFrameNotification, object: nil)
    }

    @objc private func keyboard(_ note: Notification) {
        guard let frame = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect else { return }
        let overlap = view.bounds.height - view.convert(frame, from: nil).minY
        additionalSafeAreaInsets.bottom = max(0, overlap - (view.safeAreaInsets.bottom - additionalSafeAreaInsets.bottom))
    }

    @objc private func done() { search.resignFirstResponder() }

    func showRows(_ rows: [[String: Any]]) {
        choices = rows.compactMap { row in
            guard let choice = row["choice"] as? String else { return nil }
            return (choice, Item(row))
        }
        if let data = try? JSONSerialization.data(withJSONObject: choices.map { $0.1.title }) {
            labels = String(decoding: data, as: UTF8.self)
        }
        filterRows()
    }

    private var query: String { search.text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "" }

    @objc private func filterRows() {
        let query = self.query
        let positions = query.isEmpty ? Array(choices.indices) : labels.withCString { names in
            query.withCString { takenJSON(nori_ios_playlist_matches(names, $0)) as? [Int] ?? [] }
        }
        refill {
            if positions.isEmpty && !choices.isEmpty { add(Say.nothingMatches, enabled: false) {} }
            for i in positions where choices.indices.contains(i) {
                let (choice, p) = choices[i]
                add(p.title, checked: p.disabled, enabled: !p.disabled) { [addSongs] in addSongs(choice, p) }
            }
        }
    }
}
