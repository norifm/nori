import SwiftUI

/// Any page the library reads: rows, shelves and grids, under a hero where it has one, or under `top`, which stays
/// where it is while the rows scroll out under it (Home's goes with them). `lead` comes before the rows, as one of them.
struct PageView<Top: View, Lead: View>: View {
    let page: PageModel
    /// The name over a page without a hero; empty where `top` has it.
    var title = ""
    /// Opens the Library section whose page is the kind given where the page stands among the Library's
    /// chips; false where none is.
    var opensSection: ((Int32) -> Bool)?
    var opens: ((Item) -> Bool)?
    var whole: ((Section) -> (() -> Void)?)?
    var emptyTitle = L("Nothing here yet")
    var emptyMark: [GlyphPart]?
    /// Only what holds these words, of what is read so far.
    var find = ""
    /// Part of a page that has its own name and paper; and whether it is the part shown: one behind reads nothing.
    var part = false, shows = true
    @ViewBuilder var top: Top
    @ViewBuilder var lead: Lead

    @Environment(\.push) private var push
    @State private var sheet: PageSheet?
    @State private var bioWhole = false
    @State private var scroll = HeroScroll()
    /// How much of the fade under the title shows: all of it once the rows are on their way.
    @State private var under: CGFloat = 0

    /// Which of a genre's or a decade's lists shows, kept for the next, and what Find holds of it or of a playlist.
    @AppStorage("nori.scope.list") private var listed = "albums"
    @State private var orders: [String: Any]?
    @State private var narrowed = ""
    /// What Filter leaves of such a page's albums and of its songs, and each as it was read: the songs with the list they play from.
    @State private var filters: [String: Narrowing] = [:]
    @State private var left: [String: (section: Section, list: UInt64)] = [:]
    @State private var filtering = false
    /// All of an artist's songs their provider lists, not the first few.
    @State private var songsWhole = false
    /// The row of the album that is the song playing under another id: the file the server made of its stream.
    @State private var streaming = -1

    /// A genre's or a decade's page has the Library's own lists, one at a time.
    private var scoped: Bool { [NORI_PAGE_GENRE, NORI_PAGE_DECADE].contains(page.kind) && page.sections.count > 1 }
    private var banner: Bool { [NORI_PAGE_GENRE, NORI_PAGE_DECADE].contains(page.kind) && Nori.shared.rules.indexed }
    private var scope: String { page.sections.contains { $0.key == listed } ? listed : page.sections.first?.key ?? "" }

    /// Artist and playlist rows can open without artwork. Use the same compact header while reading them.
    private var bare: Bool { (page.answered || page.ofArtist || (page.ofPlaylist && !page.ref.title.isEmpty)) && page.cover.isEmpty && (page.head["covers"] as? [String] ?? []).isEmpty }

    /// A mix with no covers for a picture.
    private var tiled: Bool { page.kind == NORI_PAGE_MIX && page.answered && page.cover.isEmpty && (page.head["covers"] as? [String] ?? []).isEmpty }

    private var pins: Bool { !page.headed && page.kind != NORI_PAGE_HOME }

    var body: some View {
        let look = page.dyed ?? Theme.shared.look
        GeometryReader { g in
            let safe = UIApplication.shared.window?.safeAreaInsets ?? .zero
            let whole = CGSize(width: g.size.width + (g.safeAreaInsets.leading + g.safeAreaInsets.trailing), height: UIApplication.shared.window?.bounds.height ?? g.size.height)
            let place = page.kind == NORI_PAGE_SMART ? HeroPlace(bare: HeroPlace.bare) : tiled ? HeroPlace(bare: 64 + MixTile.side + 18)
                : bare && !banner && whole.height > whole.width ? HeroPlace(bare: HeroPlace.bare)
                : banner && whole.height > whole.width ? HeroPlace(banner: whole.width, top: safe.top) : HeroPlace(whole, inset: safe.left, artist: page.ofArtist), beside = page.headed && place.sleeve.across
            let shift = beside ? place.sleeve.rect.width - 28 - g.safeAreaInsets.leading : 0
            ZStack(alignment: .topLeading) {
                if pins {
                    VStack(alignment: .leading, spacing: 0) {
                        if !title.isEmpty { PushedTitle(title) }
                        top
                        list(width: g.size.width, place: place, top: safe.top).overlay(alignment: .top) {
                            LinearGradient(colors: [look.paper, look.paper.opacity(0)], startPoint: .top, endPoint: .bottom).frame(height: 18).opacity(under).allowsHitTesting(false)
                        }
                    }
                } else {
                    list(width: g.size.width - shift, place: place, top: safe.top).padding(.leading, shift)
                }
            }
            .frame(width: g.size.width, height: g.size.height)
            // Behind the page, not beside it: as tall as the glass, it would push the list's last rows under the pill.
            .background(alignment: .topLeading) {
                if page.headed, place.pictured { HeroPicture(page: page, place: place, scroll: scroll).frame(width: whole.width, height: whole.height, alignment: .topLeading).offset(x: beside ? -g.safeAreaInsets.leading : 0).ignoresSafeArea() }
            }
        }
        // The keyboard comes up over the rows, which put it away as they scroll.
        .ignoresSafeArea(.keyboard)
        .background(look.paper.ignoresSafeArea())
        .modifier(PaperTop(on: !page.headed && !part))
        .wearing(look)
        .toolbar(.hidden, for: .navigationBar)
        .environment(\.colorScheme, look.dark ? .dark : .light)
        .sheet(item: $sheet) { SheetView(sheet: $0, page: page, push: push).environment(\.look, look) }
        .onAppear { page.appeared() }
        .readsAgain(page, shows: shows)
        .onChange(of: Nori.shared.changes) { if shows { page.changed($0, $1) } }
        .onChange(of: Theme.shared.look) { page.redye() }
        .onChange(of: Nori.shared.stage) { if shows { page.reload() } }
        .preference(key: PaperKey.self, value: part ? nil : look)
    }

    private func list(width: CGFloat, place: HeroPlace, top safe: CGFloat) -> some View {
        let across = place.sleeve.across, head = across ? 0 : place.head(line: page.ofPlaylist || !Hero.line(page).isEmpty, top: safe) - (page.ofPlaylist && !place.pictured ? HeroPlace.line : 0)
        return ScrollViewReader { rows in List {
            Color.clear.frame(height: 0).id("top").listRowInsets(EdgeInsets()).listRowSeparator(.hidden).listRowBackground(Color.clear)
            SwiftUI.Group {
                if page.headed {
                    if across {
                        Hero(page: page, scroll: scroll, top: 0, open: push, sheet: { sheet = $0 }).padding(.top, 12)
                        top
                        if scoped { lists.opacity(page.landed) }
                        content(width: width)
                    } else {
                        // The picture shows through, and a long press on it is the page's menu.
                        Color.clear.frame(height: max(0, head)).overlay(alignment: .bottom) { if tiled { MixTile(page: page).padding(.bottom, 18) } }.contentShape(Rectangle())
                            .onLongPressGesture(minimumDuration: 0.4) { let item = Item(page.head); if CollectionMenu.offered(item) { Haptics.tap(); sheet = .collection(item) } }
                            .accessibilityHidden(true)
                        SwiftUI.Section {
                            top
                            content(width: width)
                        } header: {
                            VStack(alignment: .leading, spacing: 0) {
                                Hero(page: page, scroll: scroll, top: safe, open: push, sheet: { sheet = $0 }, backed: !scoped)
                                if scoped { lists.opacity(page.landed) }
                            }
                            .background { if scoped { Hero.Backing(scroll: scroll, on: true) } }
                            .listRowInsets(EdgeInsets()).textCase(nil).foregroundStyle((page.dyed ?? Theme.shared.look).text)
                        }
                    }
                } else {
                    if !pins {
                        if !title.isEmpty { PushedTitle(title) }
                        top
                    }
                    lead
                    content(width: width)
                }
                Color.clear.frame(height: 24).accessibilityHidden(true)
            }
            .listRowInsets(EdgeInsets())
            .listRowSeparator(.hidden)
            .listSectionSeparator(.hidden)
            .listRowBackground(Color.clear)
        }
        .listStyle(.plain)
        .listSectionSpacing(0)
        .scrollContentBackground(.hidden)
        .environment(\.defaultMinListRowHeight, 0)
        .environment(\.defaultMinListHeaderHeight, 0)
        .ignoresSafeArea(edges: page.headed ? .top : [])
        .scrollDismissesKeyboard(.immediately)
        .overlay { LeavingRows(page: page).allowsHitTesting(false) }
        .onScrollGeometryChange(for: CGFloat.self) { page.headed ? $0.contentOffset.y + $0.contentInsets.top : 0 } action: { scroll.y = $1 }
        .onScrollGeometryChange(for: CGFloat.self) { pins ? min(1, max(0, ($0.contentOffset.y + $0.contentInsets.top) / 64)) : 0 } action: { under = $1 }
        .onChange(of: head, initial: true) { scroll.pins = head }
        .refreshable { await page.refresh() }
        .onChange(of: page.tops) { if !page.headed { rows.scrollTo("top", anchor: .top) } }
        }
        // Find keeps few of what is read so far: it is read on until the page is full.
        .onChange(of: "\(find) \(page.sections.last?.items.count ?? 0)") { if !find.isEmpty, shown.reduce(0, { $0 + $1.items.count }) < 40 { page.loadMore() } }
        .onChange(of: "\(Nori.shared.now.song?.key ?? "") \(page.list)", initial: true) { if page.numbered { streaming = Int(nori_ios_album_row(page.list)) } }
        // A provider's song that plays is downloaded into the library: its row's cloud goes once the server is asked again.
        .onChange(of: page.numbered && Nori.shared.now.playing && Nori.shared.now.song?.external == true ? Nori.shared.now.song?.key : nil) { page.reload() }
    }

    @ViewBuilder private func content(width: CGFloat) -> some View {
        if page.waits != 0 {
            LibraryWaiting(waits: page.waits)
        } else if let failure = page.failure, page.sections.isEmpty {
            Empty(title: failure.title, detail: failure.detail, step: Say.tryAgain) { page.reload() }
        } else if !page.answered || asking, page.sections.isEmpty {
            Sketch(kind: page.kind) { !page.answered || asking }
        } else if page.sections.isEmpty, page.kind == NORI_PAGE_MIX {
            // Favorites drawn as a mix, or a mix the library has nothing for.
            if page.head["n"] as? Int == 0 { Empty(title: L("No favorite songs yet. Tap the seal on a song and it will be here."), mark: Iconoir.sealOutline) } else {
                Empty(title: L("Nothing to mix yet. Play some music, or sync the library in Settings."), mark: Iconoir.sparks)
            }
        } else if page.sections.isEmpty, page.kind == NORI_PAGE_SMART {
            Empty(title: Say.nothingMatches, mark: Iconoir.search)
        } else if page.sections.isEmpty, page.kind == NORI_PAGE_FOLDER {
            Empty(title: L("No folders"), mark: Iconoir.folder)
        } else if page.sections.isEmpty, page.head.isEmpty {
            Empty(title: emptyTitle, mark: emptyMark)
        } else if page.vacant, page.ofPlaylist || page.numbered {
            Empty(title: L("No songs yet"), mark: Iconoir.musicNote)
        } else if scoped, left[scope]?.section.items.isEmpty == true {
            Empty(title: L("Nothing matches these filters"), mark: Iconoir.filterList)
        } else if !find.isEmpty || !narrowed.isEmpty, shown.isEmpty {
            if turns { sorts }
            Empty(title: Say.nothingMatches, mark: Iconoir.search).onAppear { page.loadMore() }
        } else {
            SwiftUI.Group {
            if turns { sorts }
            let all = shown, own = all.filter { !$0.ofPlugin }, groups = all.filter(\.ofPlugin)
            drawn(own, first: true, width: width)
            if page.head["filling"] as? Bool == true { LoadingDots(dot: 5).frame(maxWidth: .infinity).padding(.vertical, 20).accessibilityLabel(L("More songs on the way")) }
            if asking { Sketch(kind: page.kind) { asking } }
            // What plugins found stays under the search's own results, and under the place they are to come in.
            if !groups.isEmpty { drawn(groups, first: own.isEmpty && !asking, width: width) }
            }
            .opacity(page.arrival)
        }
    }

    private func drawn(_ sections: [Section], first: Bool, width: CGFloat) -> some View {
        ForEach(Array(sections.enumerated()), id: \.element.anchor) { at, section in
            if section.key == "artistRow" { ArtistTitle(section: section, open: opensWhole(section, ""), hold: { sheet = .collection($0) }) } else if section.key == "disc" { SectionTitle(text: disc(section), compact: true) } else if section.under { Color.clear.frame(height: Space.row) } else if let words = heading(section) { SectionTitle(text: words, first: first && at == 0, more: opensWhole(section, words)) }
            switch layout(section) {
            case .shelf: shelf(section)
            case .about: about(section)
            case .names: names(section)
            case .columns: SongColumns(songs: section.items, width: width, play: { tapped($0, section) }, menu: { hold($0)?() })
            case .tiles: Tiles(home: page.kind == NORI_PAGE_HOME, items: section.items, tap: { tapped($0, section) }, hold: hold)
            case .grid: grid(section, width: width)
            case .cells: cells(section)
            case .timeline: Timeline(decades: section.items) { tapped($0, section) }
            case .top: ForEach(section.items.prefix(1)) { item in TopResult(item: item, open: { tapped(item, section) }, play: { playTop(item, section) }).held(tap: { tapped(item, section) }, hold: hold(item)) }
            case .list:
                rows(section, last: at == sections.count - 1 && !section.ofPlugin)
                if let few = section.raw["shown"] as? Int, !songsWhole, few < section.items.count {
                    Button { withAnimation(Theme.shared.motion) { songsWhole = true } } label: { Text(L("Show all")).type(14, .semibold, most: 20).padding(.horizontal, Space.gutter).frame(minHeight: 44).contentShape(Rectangle()) }.buttonStyle(Pressed())
                }
            }
        }
    }

    /// Whether the server is yet to answer a search.
    private var asking: Bool { page.kind == NORI_PAGE_SEARCH && page.raw["asking"] as? Bool == true }

    /// "Disc 1 · Title".
    private func disc(_ s: Section) -> String {
        let n = s.raw["disc"] as? Int ?? 1
        return s.title.isEmpty ? LF("Disc %lld", n) : LF("Disc %lld · %@", n, s.title.isolatedName)
    }

    /// The page's sections, of them only what Find keeps.
    private var shown: [Section] {
        let words = (page.headed ? narrowed : find).withoutNameIsolates.trimmingCharacters(in: .whitespaces), all = scoped ? byArtist(left[scope].map { [$0.section] } ?? page.sections.filter { $0.key == scope }) : page.sections
        guard !words.isEmpty else { return all }
        let holds = { (i: Item) in i.title.localizedStandardContains(words) || i.subtitle.withoutNameIsolates.localizedStandardContains(words) || i.album.localizedStandardContains(words) || i.kind == "decade" && (Say.decade(i.year).localizedStandardContains(words) || Int(words).map { (i.year..<i.year + 10).contains($0) } == true) }
        return all.map { Section(key: $0.key, grid: $0.grid, items: $0.items.filter(holds), title: $0.title, raw: $0.raw) }.filter { !$0.items.isEmpty }
    }

    /// The albums of a genre's or a decade's page in the order that has a shelf for each artist, as those shelves.
    private func byArtist(_ all: [Section]) -> [Section] {
        guard scope == "albums", orders?["now"] as? String == "artistRows", let albums = all.first?.items else { return all }
        var out: [[Item]] = []
        for a in albums { if let last = out.last?.last, last.by == a.by { out[out.count - 1].append(a) } else { out.append([a]) } }
        return out.map { Section(key: "artistRow", grid: true, items: $0, title: $0[0].by, raw: ["artistId": $0[0].artistId]) }
    }

    /// The lists of a genre's or a decade's page with how many each has, and the bar of the one shown.
    private var lists: some View {
        let kinds = ["albums", "artists", "songs"].filter { k in page.sections.contains { $0.key == k } }, kind: Int32 = scope == "albums" ? NORI_PAGE_ALBUMS : scope == "artists" ? NORI_PAGE_ARTISTS : NORI_PAGE_SONGS
        return VStack(alignment: .leading, spacing: 0) {
            Strip(all: kinds, now: scope, words: { Say.shelf($0) }, count: { k in page.sections.first { $0.key == k }.map { "\($0.items.count)" } }) { k in
                narrowed = ""
                page.part { listed = k }
            }
            FindBar(find: $narrowed) {
                if let orders {
                    SortChip(orders: orders) { name in
                        nori_ios_sort(kind, name)
                        self.orders = takenValue(nori_ios_sorts(kind)) as? [String: Any]
                        page.reload()
                    }
                }
                if scope != "artists" { FilterChip(on: filters[scope]?.isEmpty == false) { filtering = true } }
            }
            .id(scope)
            .padding(.top, 2).padding(.bottom, 8)
            NarrowingChips(now: filters[scope] ?? Narrowing()) { narrow(scope, $0) }
        }
        .onChange(of: kind, initial: true) { orders = takenValue(nori_ios_sorts($1)) as? [String: Any] }
        // Read again under it, as in another order.
        .onChange(of: page.list) { for (k, to) in filters { narrow(k, to) } }
        .onChange(of: Nori.shared.changes.favorites) { for (k, to) in filters where to.favorites { narrow(k, to) } }
        .sheet(isPresented: $filtering) {
            let k = scope
            FilterSheet(albums: k == "albums", scope: locked, now: Binding(get: { filters[k] ?? Narrowing() }, set: { narrow(k, $0) })).environment(\.look, Theme.shared.look)
        }
    }

    /// The genre or decade the page is of, as the library's asks name it.
    private var locked: [String: Input] { page.kind == NORI_PAGE_GENRE ? ["genre": .text(page.arg)] : ["decade": .int(Int(page.arg) ?? 0)] }

    /// Leaves of the page's list `key` what `to` says, all of it for nothing.
    private func narrow(_ key: String, _ to: Narrowing) {
        withAnimation(Theme.shared.motion) { filters[key] = to.isEmpty ? nil : to }
        guard !to.isEmpty else { return withAnimation(Theme.shared.motion) { left[key] = nil } }
        Task {
            let answer = try? await Ask.scopeLeft(albums: key == "albums", scope: locked, to).answer()
            guard filters[key] == to, let raw = answer as? [String: Any] else { return }
            let read = PageAnswer(raw)
            guard let section = read.sections.first else { return }
            withAnimation(Theme.shared.motion) { left[key] = (section, read.list) }
        }
    }

    /// The list the rows shown play from.
    private var source: UInt64 { scoped ? left[scope]?.list ?? page.list : page.list }

    // MARK: layouts

    private enum Layout { case list, shelf, grid, columns, tiles, cells, timeline, top, about, names }
    private static var grids: Set<Int32> { [NORI_PAGE_ALBUMS, NORI_PAGE_HOME_ROW, NORI_PAGE_DOWNLOADS] }

    private func layout(_ s: Section) -> Layout {
        if s.key == "decades", [NORI_PAGE_LIBRARY, NORI_PAGE_SEARCH].contains(page.kind) { return .timeline }
        // Home's and the Library's shelves all scroll sideways, each in its own shape.
        if [NORI_PAGE_HOME, NORI_PAGE_LIBRARY].contains(page.kind) {
            switch s.items.first?.kind {
            case "song": return .columns
            case "genre", "decade": return .tiles
            default: return s.raw["shape"] as? String == "Tiles" ? .tiles : .shelf
            }
        }
        if s.key == "artistRow" { return .shelf }
        if s.key == "about" { return .about }
        if s.key == "similar" { return .names }
        if page.kind == NORI_PAGE_STARRED { return s.key == "albums" ? .shelf : .list }
        if scoped { return s.key == "albums" ? .grid : .list }
        if page.kind == NORI_PAGE_SEARCH {
            // Before a search: ways in that need no words.
            if s.key == "genres" { return .cells }
            if s.key == "top" { return .top }
        }
        guard s.grid else { return .list }
        if page.kind == NORI_PAGE_SHELF { return .grid }
        if page.kind == NORI_PAGE_SEARCH { return page.raw["kind"] is String ? .grid : .shelf }
        return PageView.grids.contains(page.kind) ? .grid : .shelf
    }

    private func rows(_ s: Section, last: Bool) -> some View {
        let held = page.list
        let reorders = page.head["reorderable"] as? Bool == true && s.key == "songs" && narrowed.isEmpty
        // "More" opens what the title's arrow does.
        let all = s.items.filter { $0.kind != "more" || opensWhole(s, "") == nil }, items = songsWhole ? all : Array(all.prefix(s.raw["shown"] as? Int ?? all.count))
        return ForEach(Line.all(items, own: reorders)) { line in
            let (i, item) = (line.at, line.item)
            ItemRow(item: item, numbered: page.numbered, featured: page.kind == NORI_PAGE_SEARCH && s.key == "top", artist: page.numbered ? page.head["s"] as? String : nil, owned: s.key == "sharedPlaylists", listed: page.kind == NORI_PAGE_ARTISTS || scoped && s.key == "artists" || item.kind == "downloadedArtist", menu: hasMenu(item) ? { hold(item)?() } : nil, playing: page.numbered && item.index == streaming, plain: page.kind == NORI_PAGE_STARRED && item.kind != "song", gripped: reorders)
                .accessibilityElement(children: .combine)
                .held(tap: { tapped(item, s) }, hold: hold(item))
                .overlay(alignment: .trailing) { if reorders { Grip(row: line.id, at: i, count: items.count) { page.move(in: held, from: $0, to: $1) }.padding(.trailing, ItemRow.menuRoom) } }
                .disabled(item.disabled)
                .modifier(Swipes(item: item, page: page, list: source, offered: item.kind == "song" && !item.disabled))
                .listRowBackground(Lifted.shared.row == line.id && reorders ? (page.dyed ?? Theme.shared.look)[.containerHigh] : Color.clear)
                .onAppear { if last, i >= s.items.count - 10 { page.loadMore() } }
        }
        .onMove(perform: reorders ? { from, to in
            if let source = from.first { page.move(in: held, from: source, to: to > source ? to - 1 : to) }
        } : nil)
    }

    /// Who the artist is, then where to read on.
    @ViewBuilder private func about(_ s: Section) -> some View {
        ForEach(s.items.filter { $0.kind == "bio" }) { Bio(text: $0.title, whole: $bioWhole) }
        let links = s.items.filter { $0.kind == "link" }
        if !links.isEmpty {
            HStack(spacing: 0) {
                ForEach(links) { item in
                    Button { leave(item.id) } label: { Text(Say.link(item.title)).type(14, .semibold, most: 20).padding(.horizontal, 12).frame(minHeight: 40).contentShape(Rectangle()) }.buttonStyle(Pressed())
                }
            }
            .padding(.horizontal, 12)
        }
    }

    private func leave(_ address: String) {
        guard let url = URL(string: address) else { return }
        Nori.shared.question = Question(title: L("Open in browser?"), text: address, yes: L("Open"), no: Say.cancel) { UIApplication.shared.open(url) }
    }

    /// Artists by their names alone.
    private func names(_ s: Section) -> some View {
        ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(spacing: 12) {
                ForEach(Array(s.items.enumerated()), id: \.offset) { _, item in Text(item.title).type(16).padding(8).held(tap: { tapped(item, nil) }, hold: hold(item)) }
            }
            .padding(.horizontal, 16)
        }
        .scrollClipDisabled()
    }

    private func shelf(_ s: Section) -> some View {
        // Artists alone are small; after albums and playlists they are as wide as those.
        let rows = s.key == "artistRow", side: CGFloat = rows ? 112 : page.kind == NORI_PAGE_STARRED ? 120 : s.items.first?.kind == "artist" ? 96 : 136
        return ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(alignment: .top, spacing: 12) {
                ForEach(Array(s.items.enumerated()), id: \.offset) { _, item in card(item, item.kind == "mix" ? 142 : side, dated: rows, among: s.items.first?.kind != "artist", home: page.kind == NORI_PAGE_HOME) }
            }
            .padding(.horizontal, Space.gutter)
            .scrollTargetLayout()
        }
        .scrollTargetBehavior(.viewAligned)
        // Sideways it runs on under the clear margins to the glass's edge.
        .scrollClipDisabled()
        .padding(.bottom, rows ? 22 : 0)
    }

    private func grid(_ s: Section, width: CGFloat) -> some View {
        // Artists stand three across, the rest two; more where there is room.
        let columns = s.items.first?.kind == "artist" ? max(3, Int((width - Space.gutter) / 130)) : max(2, Int((width - Space.gutter) / 210))
        let gap: CGFloat = 12
        let side = floor((width - Space.gutter * 2 - gap * CGFloat(columns - 1)) / CGFloat(columns))
        let lines = stride(from: 0, to: s.items.count, by: columns).map { Array(s.items[$0..<min($0 + columns, s.items.count)]) }
        // A list row per line of prints: a long grid stays as light as a long list.
        return ForEach(Array(lines.enumerated()), id: \.offset) { i, line in
            HStack(alignment: .top, spacing: gap) {
                ForEach(Array(line.enumerated()), id: \.offset) { _, item in card(item, side) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, Space.gutter)
            .padding(.bottom, gap)
            .onAppear { if !s.ofPlugin, i >= lines.count - 4 { page.loadMore() } }
        }
    }

    /// Genres two by two.
    private func cells(_ s: Section) -> some View {
        ForEach(Array(stride(from: 0, to: s.items.count, by: 2)), id: \.self) { i in
            HStack(spacing: 12) {
                ForEach(i..<i + 2, id: \.self) { at in
                    if let item = s.items[safe: at] { GenreTile(item: item).held(tap: { tapped(item, s) }) } else { Color.clear.frame(height: 1) }
                }
            }
            .padding(.horizontal, Space.gutter)
            .padding(.bottom, 12)
        }
    }

    /// A song plays from the list as its row would; anything else plays whole.
    private func playTop(_ item: Item, _ s: Section) {
        guard item.kind != "song" else { return tapped(item, s) }
        _ = opens?(item)
        nori_ios_play_collection(CollectionMenu.kind(item), item.ref, 0)
    }

    private func card(_ item: Item, _ side: CGFloat, dated: Bool = false, among: Bool = false, home: Bool = false) -> some View {
        Card(item: item, side: side, dated: dated, among: among)
            .homeSlot(item, enabled: home)
            .held(tap: { tapped(item, nil) }, hold: hold(item)).disabled(item.disabled)
    }

    /// A playlist's songs are enough to turn around or look through.
    private var turns: Bool { page.ofPlaylist && (page.head["findable"] as? Bool == true || !((page.head["sorts"] as? [String: Any])?["all"] as? [Any] ?? []).isEmpty) }

    /// Over a playlist's songs: the order they show in, and Find where they are many.
    private var sorts: some View {
        FindBar(find: $narrowed, finds: page.head["findable"] as? Bool == true) {
            // None for a list too short to turn around.
            if let orders = page.head["sorts"] as? [String: Any], !(orders["all"] as? [Any] ?? []).isEmpty {
                SortChip(orders: orders) { name in
                    nori_ios_playlist_sort(page.list, name)
                    page.reload()
                }
            }
        }
        .padding(.vertical, 4)
    }

    private typealias Line = RowLine

    // MARK: words

    private func heading(_ s: Section) -> String? {
        if page.kind == NORI_PAGE_HISTORY { return s.title.isEmpty ? nil : s.title }
        if scoped || page.kind == NORI_PAGE_STARRED || page.kind == NORI_PAGE_SHELF { return nil }
        if page.kind == NORI_PAGE_ARTIST, s.key == "topSongs" { return L("Top songs") }
        // The albums and songs say what they are, after playlists they are named.
        if page.kind == NORI_PAGE_DOWNLOADS, s.key == "stored" || !(page.raw["kind"] as? String ?? "").isEmpty || !page.sections.contains(where: { $0.key == "playlists" }) { return nil }
        if page.kind == NORI_PAGE_SEARCH, s.key == "top" { return Say.shelf(s.key) }
        if s.ofPlugin { return s.title }
        let one = page.sections.filter { !$0.ofPlugin }.count == 1 && page.kind != NORI_PAGE_LIBRARY
        if one, (page.headed && !s.grid) || (opensSection != nil && s.key != "artistRow") { return nil }
        if one, ![NORI_PAGE_HOME, NORI_PAGE_DOWNLOADS, NORI_PAGE_ARTIST, NORI_PAGE_DOWNLOADED_ARTIST].contains(page.kind) { return nil }
        if s.key == "release" { return Say.release(s.raw["kind"] as? Int ?? 0) }
        let words = s.title.isEmpty ? Say.shelf(s.key) : s.title
        return words.isEmpty ? nil : words
    }

    /// What a section's arrow opens.
    private func opensWhole(_ s: Section, _ words: String) -> (() -> Void)? {
        if page.kind == NORI_PAGE_SEARCH, let kind = ["genres": NORI_PAGE_GENRES, "decades": NORI_PAGE_DECADES][s.key] { return { Nori.shared.wantedSection = kind } }
        if let whole { return whole(s) }
        if page.kind == NORI_PAGE_LIBRARY, let kind = (s.raw["page"] as? Int).map(Int32.init) {
            return { if opensSection?(kind) != true { push(.page(PageRef(kind: kind, title: words))) } }
        }
        switch s.key {
        case "artistRow":
            let id = s.raw["artistId"] as? String ?? ""
            return id.isEmpty ? nil : { push(.page(PageRef(kind: NORI_PAGE_ARTIST, arg: id, title: words))) }
        case "mixes": return nil
        case "feed" where s.items.first?.kind == "song": return { push(.page(PageRef(kind: NORI_PAGE_SHELF, arg: "\(page.list) \(s.items[0].index)", title: words))) }
        case "release", "feed": return { push(.shelf(Shelves.keep(s), title: words)) }
        case "albums" where [NORI_PAGE_GENRE, NORI_PAGE_DECADE].contains(page.kind), "artists" where [NORI_PAGE_GENRE, NORI_PAGE_DECADE].contains(page.kind): return { push(.shelf(Shelves.keep(s), title: words)) }
        default:
            guard page.kind == NORI_PAGE_HOME, s.grid || s.key == "topSongs" else { return nil }
            return { push(.page(PageRef(kind: NORI_PAGE_HOME_ROW, arg: s.key, title: words))) }
        }
    }

    // MARK: taps

    private func hasMenu(_ item: Item) -> Bool { (item.kind == "song" || item.kind == "playlist" && page.kind == NORI_PAGE_PLAYLISTS) && !item.disabled }

    /// What a long press or the row's dots open: the item's menu, where it has one.
    private func hold(_ item: Item) -> (() -> Void)? {
        guard !item.disabled else { return nil }
        if item.kind == "song" { return { sheet = .song(SongPick(song: item, list: source, index: item.index)) } }
        return CollectionMenu.offered(item) ? { sheet = .collection(item) } : nil
    }

    private func tapped(_ item: Item, _ section: Section?) {
        // A result was picked: the keyboard has done its work.
        UIApplication.shared.window?.endEditing(true)
        if opens?(item) == true { return }
        if item.kind == "more", let section { return opensWhole(section, heading(section) ?? "")?() ?? () }
        if item.kind == "song" {
            if nori_ios_tap_song(source, Int32(item.index)) == 1 { Nori.shared.playerOpen = true }
            return
        }
        if let route = Route(item) { push(route) }
    }
}

/// A row of a list: where rows move or go, told by its song, and by how many times that came before it.
struct RowLine: Identifiable {
    let id: String, at: Int, item: Item

    static func all(_ items: [Item], own: Bool) -> [RowLine] {
        guard own else { return items.enumerated().map { RowLine(id: "\($0)", at: $0, item: $1) } }
        var seen: [String: Int] = [:]
        return items.enumerated().map { at, item in
            seen[item.key, default: 0] += 1
            return RowLine(id: "\(item.key) \(seen[item.key]!)", at: at, item: item)
        }
    }
}

extension PageView where Top == EmptyView, Lead == EmptyView {
    init(page: PageModel, title: String = "") { self.init(page: page, title: title, top: { EmptyView() }, lead: { EmptyView() }) }
}

extension PageView where Lead == EmptyView {
    init(page: PageModel, @ViewBuilder top: () -> Top) { self.init(page: page, top: top, lead: { EmptyView() }) }
}

extension Section {
    /// A part of what a plugin found for a search; only the first of them has its title.
    var ofPlugin: Bool { key == "group" }
    /// Goes on under the title of the one before it: the rest of what a plugin found, or of a shelf.
    var under: Bool { (ofPlugin || key == "feed") && title.isEmpty }
    /// What tells a section apart among a page's.
    var anchor: String { raw["id"] as? String ?? "\(key)/\(title)/\(raw["kind"] as? Int ?? -1)/\(raw["artistId"] as? String ?? "")" }
}

extension Route {
    /// The page an item opens.
    init?(_ item: Item, opening: Bool = true) {
        let kinds: [String: Int32] = ["downloadedAlbum": NORI_PAGE_DOWNLOADED_ALBUM, "downloadedArtist": NORI_PAGE_DOWNLOADED_ARTIST, "downloadedPlaylist": NORI_PAGE_DOWNLOADED_PLAYLIST,
                                      "album": NORI_PAGE_ALBUM, "artist": NORI_PAGE_ARTIST, "playlist": NORI_PAGE_PLAYLIST, "folder": NORI_PAGE_FOLDER]
        if let kind = kinds[item.kind] {
            var line = item.kind.lowercased().hasSuffix("album") ? item.by : ""
            if opening, let comment = item.playlistComment, nori_ios_show_playlist_note(item.id, comment) != 0 { line = comment }
            self = .page(PageRef(kind: kind, arg: item.ref, title: item.title, cover: item.cover, line: line))
        } else if item.kind == "decade" {
            self = .page(PageRef(kind: NORI_PAGE_DECADE, arg: item.id, title: Say.decade(item.year), cover: item.covers.first ?? "", covers: Array(item.covers.prefix(4))))
        } else if item.kind == "genre" {
            self = .page(PageRef(kind: NORI_PAGE_GENRE, arg: item.id, title: item.title, cover: item.cover, covers: Array(item.covers.prefix(4))))
        } else if item.kind == "mix" {
            self = .page(PageRef(kind: NORI_PAGE_MIX, arg: item.id, title: Say.mix(item.count), cover: item.covers.first ?? "", covers: Array(item.covers.prefix(4))))
        } else if item.kind == "smart" {
            self = .page(PageRef(kind: NORI_PAGE_SMART, arg: item.id, title: item.title.isEmpty ? Say.smart(item.count) : item.title))
        } else { return nil }
    }
}

/// The swipes a song row offers, as the settings have them (`nori_ios_row_swipe`).
private struct Swipes: ViewModifier {
    let item: Item
    let page: PageModel
    let list: UInt64
    let offered: Bool

    func body(content: Content) -> some View {
        if offered { content.modifier(RowSwipes(right: swipe(left: false), left: swipe(left: true))) } else { content }
    }

    /// What the settings say; a radio station is removed to the left. Neither one nor a song of a public link is kept.
    private func swipe(left: Bool) -> RowSwipe? {
        if left, page.kind == NORI_PAGE_RADIO { return RowSwipe(glyph: Iconoir.trash, words: Say.remove) { Stations.delete(item, page: page) } }
        let what = nori_ios_row_swipe(left ? 1 : 0, Nori.shared.isFavorite(item) ? 1 : 0)
        let kept = item.unsealed && [NORI_SWIPE_FAVORITE, NORI_SWIPE_UNFAVORITE, NORI_SWIPE_DOWNLOAD].contains(what)
        guard !kept, let (words, glyph) = Swipes.words(what) else { return nil }
        return RowSwipe(glyph: glyph, words: words) { run(what) }
    }

    private static func words(_ what: Int32) -> (String, [GlyphPart])? {
        switch what {
        case NORI_SWIPE_QUEUE: return (Say.addToQueue, Iconoir.playlist)
        case NORI_SWIPE_PLAY_NEXT: return (Say.playNext, Iconoir.playlistPlay)
        case NORI_SWIPE_FAVORITE: return (Say.favorite, Iconoir.sealOutline)
        case NORI_SWIPE_UNFAVORITE: return (L("Unfavorite"), Iconoir.seal)
        case NORI_SWIPE_DOWNLOAD: return (Say.download, Iconoir.download)
        default: return nil
        }
    }

    private func run(_ what: Int32) {
        switch what {
        case NORI_SWIPE_QUEUE: nori_ios_enqueue_list(list, Int32(item.index), 0)
        case NORI_SWIPE_PLAY_NEXT: nori_ios_enqueue_list(list, Int32(item.index), 1)
        case NORI_SWIPE_FAVORITE: Nori.shared.favorite(item, true)
        case NORI_SWIPE_UNFAVORITE: Nori.shared.favorite(item, false)
        case NORI_SWIPE_DOWNLOAD: nori_ios_download_list(list, Int32(item.index))
        default: break
        }
    }
}

/// An artist's biography in quiet ink: four lines ending in "… More" where it has more, whole after a tap.
private struct Bio: View {
    let text: String
    @Binding var whole: Bool
    @State private var width: CGFloat = 0
    @Environment(\.look) private var look
    @Environment(\.dynamicTypeSize) private var size

    var body: some View {
        let cut = cut
        (whole || cut == nil ? Text(text) : Text(cut! + "… ") + Text(Say.more).foregroundStyle(look.text)).type(15).foregroundStyle(look.soft).multilineTextAlignment(.leading)
            .frame(maxWidth: .infinity, alignment: .leading)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
            .contentShape(Rectangle())
            .onTapGesture { if cut != nil { withAnimation(Theme.shared.motion) { whole.toggle() } } }
            .padding(.horizontal, Space.gutter)
            .accessibilityAddTraits(cut == nil ? [] : .isButton)
    }

    /// The longest start of the text that leaves room for "… More" on its fourth line; nil when all of it fits.
    private var cut: String? {
        _ = size
        let font = Fonts.font(15, .regular)
        guard width > 0 else { return nil }
        let fits = { (s: String) in (s as NSString).boundingRect(with: CGSize(width: width, height: .greatestFiniteMagnitude), options: .usesLineFragmentOrigin, attributes: [.font: font], context: nil).height <= font.lineHeight * 4.5 }
        // Far more than four lines hold is not worth measuring.
        let most = Array(text.prefix(1200))
        guard most.count < text.count || !fits(text) else { return nil }
        var (low, high) = (0, most.count)
        while low < high {
            let mid = (low + high + 1) / 2
            if fits(String(most[..<mid]) + "… " + Say.more) { low = mid } else { high = mid - 1 }
        }
        return String(most[..<low]).trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

/// An artist over the shelf of their albums, with how many; a long press is the artist's menu.
private struct ArtistTitle: View {
    let section: Section
    let open: (() -> Void)?
    let hold: (Item) -> Void
    @Environment(\.look) private var look

    var body: some View {
        let id = section.raw["artistId"] as? String ?? ""
        HStack(spacing: 8) {
            Text(section.title).type(17, .semibold, most: 26).lineLimit(1)
            Text(Say.albums(section.items.count)).type(12.5, most: 18).foregroundStyle(look.soft).lineLimit(1).layoutPriority(1)
            Spacer(minLength: 0)
            if open != nil { Glyph(Iconoir.navArrowRight, 20).foregroundStyle(look.soft) }
        }
        .padding(.horizontal, Space.gutter)
        .padding(.bottom, 12)
        .held(tap: { open?() }, hold: id.isEmpty ? nil : { hold(Item(["k": "artist", "id": id, "ref": id, "t": section.title, "c": section.items.first?.cover ?? "", "n": section.items.count])) })
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }
}

/// A list's order, opening its others; picking the one chosen again turns it around.
struct SortChip: View {
    let orders: [String: Any]
    let pick: (String) -> Void
    @Environment(\.look) private var look

    var body: some View {
        let all = orders["all"] as? [String] ?? [], ways = orders["ways"] as? [Int] ?? []
        let now = orders["now"] as? String ?? all.first ?? ""
        let way = ways[safe: all.firstIndex(of: now) ?? 0] ?? 0
        Menu {
            ForEach(all, id: \.self) { name in
                Button { pick(name) } label: { if name == now { Label(Say.sort(name), systemImage: "checkmark") } else { Text(Say.sort(name)) } }
            }
        } label: {
            HStack(spacing: 4) {
                Text(Say.sort(now)).type(14, .medium, most: 21).lineLimit(1)
                if way != 0 { Glyph(way > 0 ? Iconoir.arrowUp : Iconoir.arrowDown, 14) }
            }
            .foregroundStyle(look.text)
            .padding(.horizontal, 8)
            .frame(minHeight: 34)
            .contentShape(Rectangle())
        }
        .accessibilityLabel("\(Say.sortBy) \(Say.sort(now))")
    }
}

/// The page on top's colors, for the chrome over it.
struct PaperKey: PreferenceKey {
    static let defaultValue: Look? = nil
    static func reduce(value: inout Look?, nextValue: () -> Look?) { value = nextValue() ?? value }
}

private struct PushKey: EnvironmentKey { static var defaultValue: (Route) -> Void { { _ in } } }
private struct TabKey: EnvironmentKey { static var defaultValue: Int { -1 } }
private struct TabShowsKey: EnvironmentKey { static var defaultValue: Bool { true } }

extension EnvironmentValues {
    /// Opens a page on the tab's stack.
    var push: (Route) -> Void { get { self[PushKey.self] } set { self[PushKey.self] = newValue } }
    /// The tab a page is in.
    var tab: Int { get { self[TabKey.self] } set { self[TabKey.self] = newValue } }
    /// Whether that tab is the one shown: the others stay laid out behind it.
    var tabShows: Bool { get { self[TabShowsKey.self] } set { self[TabShowsKey.self] = newValue } }
}

extension View {
    /// Reads `page` again after it failed, once a network is back. One out of sight waits until it is seen again.
    func readsAgain(_ page: PageModel, shows: Bool = true) -> some View { modifier(ReadsAgain(page: page, shows: shows)) }
}

private struct ReadsAgain: ViewModifier {
    let page: PageModel, shows: Bool
    @Environment(\.tabShows) private var tabShows
    /// On top of its tab's pages.
    @State private var stands = false

    private var seen: Bool { shows && tabShows && stands }

    func body(content: Content) -> some View {
        content
            .onAppear { stands = true }
            .onDisappear { stands = false }
            .onChange(of: seen) { if seen { again() } }
            .onChange(of: Nori.shared.returns) { if seen { again() } }
    }

    private func again() { if page.failed { page.reload() } }
}

/// The name of a page that was pushed. No arrow: a swipe goes back, as on Android.
struct PushedTitle<End: View>: View {
    let text: String
    @ViewBuilder var end: End
    @Environment(\.look) private var look

    var body: some View {
        HStack(spacing: 4) {
            Text(text).type(31, .bold, .title, most: 48).tracking(-0.3).foregroundStyle(look.text).lineLimit(1).minimumScaleFactor(0.6).accessibilityAddTraits(.isHeader)
            Spacer(minLength: 8)
            end
        }
        .frame(minHeight: 48)
        .padding(.leading, Space.gutter)
        .padding(.trailing, Space.tight)
        .padding(.top, 4)
        .padding(.bottom, 2)
    }
}

extension PushedTitle where End == EmptyView {
    init(_ text: String) { self.init(text: text) { EmptyView() } }
}

/// A hero runs under the clock itself; any other page keeps paper there.
private struct PaperTop: ViewModifier {
    let on: Bool
    @ViewBuilder func body(content: Content) -> some View {
        if on { content.modifier(UnderClock()) } else if #available(iOS 26, *) { content.scrollEdgeEffectHidden(true, for: .top) } else { content }
    }
}
