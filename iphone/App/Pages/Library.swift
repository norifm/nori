import SwiftUI

/// Home: the core's shelves, and at the top the queue left on the server, offered to carry on here, or the support card in its place.
struct HomePage: View {
    @State private var page = PageModel(PageRef(kind: NORI_PAGE_HOME))
    @State private var offer: [String: Any]?
    @State private var fadingOffer = false
    /// The support card is due (crates/ios/src/phone/signed.rs).
    @State private var support = false
    @Environment(\.scenePhase) private var phase
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    var body: some View {
        // What a source offers to narrow its shelves by: the one asked for is the page's `arg`.
        let filters = page.raw["filters"] as? [[String: Any]] ?? []
        let chosen: [String: Any] = json(page.arg)
        let now = filters.firstIndex { $0["id"] as? String == chosen["id"] as? String && $0["source"] as? String == chosen["source"] as? String } ?? -1
        PageView(page: page, emptyTitle: "") {
            PageTitle(text: L("Listen now")) { ProfileButton() }
            SignatureNotice.Row()
            if !filters.isEmpty, !Setting.offline {
                Strip(all: Array(-1..<filters.count), now: now, words: { $0 < 0 ? Say.searchAll : filters[$0]["label"] as? String ?? "" }) { choose($0 < 0 ? nil : filters[$0]) }.padding(.vertical, 5)
            }
            if Setting.offline {
                HStack(spacing: 8) {
                    Glyph(Iconoir.cloudXmark, 18).foregroundStyle(look.soft)
                    Text(Say.offlineMode).type(15).foregroundStyle(look.soft).lineLimit(1)
                    Spacer(minLength: 0)
                    Button(Say.turnOff) { Setting.offline = false }.type(15, .semibold).buttonStyle(Pressed())
                }
                .padding(.horizontal, Space.gutter)
                .frame(minHeight: 44)
            } else if support, page.arg.isEmpty {
                SupportCard { take in
                    withAnimation(Theme.shared.motion) { support = false }
                    Ask.supportCardClosed.send()
                    if take { push(.support) }
                }
            } else if let offer, page.arg.isEmpty {
                ContinueCard(offer: offer) { take in
                    guard !fadingOffer else { return }
                    withAnimation(Theme.shared.motion) { self.offer = nil }
                    nori_ios_queue_offer_done(take ? 1 : 0)
                }
                .opacity(fadingOffer ? 0 : 1)
                .allowsHitTesting(!fadingOffer)
            }
            if page.answered, page.waits == 0, page.arg.isEmpty, !page.sections.contains(where: { $0.key != "mixes" }) {
                if page.raw["refused"] as? Bool == true, !Nori.shared.rules.account {
                    note(L("The host’s server doesn’t share its library with guests yet. Search still works."))
                } else if Nori.shared.rules.sections.isEmpty, !Setting.offline { note(L("Nothing is kept here: search for songs, albums and artists to play.")) }
            }
        } lead: { EmptyView() }
        .task(id: "\(Nori.shared.changes.opened) \(phase == .active)") { await seekOffer() }
        .onChange(of: Nori.shared.now.song?.key) { checkOffer() }
        .onChange(of: Nori.shared.now.playing) { checkOffer() }
        .onChange(of: Nori.shared.changes.settings) { page.reload() }
        // The network went, or they gave meanwhile.
        .onChange(of: [Nori.shared.networks, Nori.shared.support.count]) { if support { Task { _ = await seekSupport() } } }
    }

    private func note(_ words: String) -> some View { Text(words).type(16).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.vertical, 12) }

    /// Only what `filter` leaves of its source's shelves, or everything again.
    private func choose(_ filter: [String: Any]?) {
        let arg = filter.flatMap { try? JSONSerialization.data(withJSONObject: $0, options: .sortedKeys) }.flatMap { String(data: $0, encoding: .utf8) } ?? ""
        if arg != page.arg { page.other(arg) }
    }

    private func checkOffer() {
        guard offer != nil, !fadingOffer, nori_ios_queue_offer_stands() == 0 else { return }
        // Keep the full slot until playback has faded the card out.
        withAnimation(Theme.shared.fadeOut) {
            fadingOffer = true
        } completion: {
            guard fadingOffer else { return }
            let stage = Stage.shared
            withAnimation(Theme.shared.move(1 - stage.fadeOutMs / stage.moveMs)) { offer = nil }
            fadingOffer = false
        }
    }

    /// The support card, or the queue left: as the server last answered first, then as it answers now.
    private func seekOffer() async {
        guard phase == .active, Nori.shared.stage == .open else { return }
        guard await seekSupport() else {
            if offer != nil { withAnimation(Theme.shared.motion) { offer = nil } }
            return
        }
        let kept = await offMain { takenJSON(nori_ios_queue_offer_kept()) as? [String: Any] }
        if offer == nil { offer = kept }
        let found = await offMain { takenJSON(nori_ios_queue_offer()) as? [String: Any] }
        if found != nil { fadingOffer = false }
        withAnimation(Theme.shared.motion) { offer = found }
    }

    /// Shows the support card or takes it away; whether the queue left may be offered.
    private func seekSupport() async -> Bool {
        guard let until = SignatureNotice.expiry() else { return true }
        let answer = (try? await Ask.supportCard(until: until, ending: SignatureNotice.shared.days != nil).answer()) as? [String: Any] ?? [:]
        let due = answer["shows"] as? Bool ?? false
        if due != support { withAnimation(Theme.shared.motion) { support = due } }
        return answer["offers"] as? Bool ?? true
    }
}

/// A card at the top of Home: `art` at its start, the words beside it and a step under them; a tap anywhere takes the
/// step, a flick to either side turns the card down as its cross does.
struct HomeCard<Art: View, Words: View, Step: View>: View {
    let done: (Bool) -> Void
    @ViewBuilder let art: Art
    @ViewBuilder let words: Words
    @ViewBuilder let step: Step
    @State private var away: CGFloat = 0
    @State private var width: CGFloat = 0
    @State private var leaving = false
    @Environment(\.look) private var look

    var body: some View {
        HStack(spacing: 6) {
            art.frame(width: 120)
            VStack(alignment: .leading, spacing: 0) {
                words
                Spacer(minLength: 2)
                HStack(spacing: 5) { step }.type(13, .semibold, most: 18).frame(minHeight: 34)
            }
            .padding(.top, 10)
            .padding(.trailing, 10)
            Spacer(minLength: 0)
        }
        .frame(minHeight: 120)
        .fixedSize(horizontal: false, vertical: true)
        .background(look.raised)
        .overlay(alignment: .topTrailing) {
            Button { done(false) } label: { Glyph(Iconoir.xmark, 18).foregroundStyle(look.text.opacity(0.6)).frame(width: 36, height: 36).contentShape(Rectangle()) }
                .buttonStyle(Pressed()).accessibilityLabel(Say.close).padding(2)
        }
        .clipShape(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
        .held(tap: { done(true) })
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .offset(x: away)
        .allowsHitTesting(!leaving)
        .gesture(DragGesture(minimumDistance: 16, coordinateSpace: .global).onChanged { g in
            if abs(g.translation.width) > abs(g.translation.height) { away = g.translation.width }
        }.onEnded { g in
            let end = g.predictedEndTranslation
            guard away != 0, abs(end.width) > max(180, abs(end.height)), end.width * away > 0 else {
                withAnimation(Theme.shared.settle()) { away = 0 }
                return
            }
            leaving = true
            // Finish crossing the edge before the shelves take the card's place.
            let distance = max(abs(away), width + 2 * Space.gutter)
            withAnimation(Theme.shared.moves ? Theme.shared.fadeOut : nil) {
                away = away > 0 ? distance : -distance
            } completion: { done(false) }
        })
        .padding(.horizontal, Space.gutter)
        .padding(.top, 16)
    }
}

/// The queue left on another device: its song's cover running into the plate, where it was, and Resume.
struct ContinueCard: View {
    let offer: [String: Any]
    let done: (Bool) -> Void
    @Environment(\.look) private var look

    var body: some View {
        let song = Item(offer["song"] as? [String: Any] ?? [:])
        HomeCard(done: done) {
            Cover(id: song.cover, side: 120, radius: 0, plate: false)
                .mask(LinearGradient(stops: [.init(color: .black, location: 0.55), .init(color: .clear, location: 1)], startPoint: .leading, endPoint: .trailing))
        } words: {
            Text(Say.continueLabel.uppercased()).type(11, .semibold, most: 15).kerning(0.7).foregroundStyle(look.text.opacity(0.72)).padding(.trailing, 34)
            Spacer(minLength: 2)
            Text(song.title).type(19, .semibold, .title, most: 25).tracking(-0.3).lineLimit(1)
            Spacer(minLength: 2)
            Text(Say.offerPlace(song.subtitle, (offer["index"] as? Int ?? 0) + 1, offer["count"] as? Int ?? 0)).type(13, most: 18).foregroundStyle(look.text.opacity(0.78)).lineLimit(1)
        } step: {
            Glyph(Iconoir.playSolid, 16)
            Text(Say.resume)
        }
        .transition(.opacity)
    }
}

/// After another signing: thanks for staying, with nori's logo where a song has its cover, and the way to the Support page.
struct SupportCard: View {
    let done: (Bool) -> Void
    @Environment(\.look) private var look

    var body: some View {
        HomeCard(done: done) {
            Glyph(Iconoir.mark, 72).foregroundStyle(Color(argb: look.accent))
        } words: {
            // At their own height: the stack would cut the title short to share its room evenly.
            SwiftUI.Group {
                Text(L("Signed, and thanks for sticking with us")).type(19, .semibold, .title, most: 25).tracking(-0.3).padding(.trailing, 34)
                Text(L("You keep coming back every week, and that already means a lot. Chipping in is up to you.")).type(13, most: 18).foregroundStyle(look.text.opacity(0.78)).padding(.top, 4)
            }
            .fixedSize(horizontal: false, vertical: true)
        } step: {
            Text(Say.supportTitle)
            Glyph(Iconoir.navArrowRight, 16)
        }
        .transition(.opacity.combined(with: .scale(scale: 0.94)))
    }
}

/// The profile in use, by Home's title, a tap from the others.
struct ProfileButton: View {
    @State private var open = false
    @Environment(\.look) private var look

    var body: some View {
        let _ = Nori.shared.changes
        let rows = takenJSON(nori_ios_servers(dataDirectory.path)) as? [[String: Any]] ?? []
        if let active = rows.first(where: { $0["active"] as? Bool == true }) {
            Button { open = true } label: { ProfileMark(profile: Profile(active), side: 32).overlay(Circle().strokeBorder(look.line, lineWidth: 0.5)).frame(width: 40, height: 40).contentShape(Rectangle()) }
                .buttonStyle(Pressed())
                .padding(.trailing, 8)
                .accessibilityLabel(Say.servers)
                .sheet(isPresented: $open) { ProfileSwitcher() }
        }
    }
}

/// The profiles to switch to, with the way to add and manage them.
struct ProfileSwitcher: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let _ = Nori.shared.changes
        // The groups and the profiles in none; a group's members are on the profiles page.
        let profiles = Profile.all().filter(\.listed), options = Nori.shared.rules.settings.contains(1)
        SheetPage(title: Say.servers) {
            VStack(spacing: 0) {
                Group {
                    ForEach(profiles) { p in ProfileLine(profile: p) { dismiss(); Nori.shared.pick(p) } }
                }
                if options {
                    Group {
                        GroupRow(Say.addServer, glyph: Iconoir.plus) { dismiss(); Nori.shared.wanted = .providers }
                        GroupRow(L("Manage profiles"), glyph: Iconoir.settings) { dismiss(); Nori.shared.wanted = .profiles }
                    }
                }
                if options || Setting.offline { Group { SwitchRow(title: Say.offlineMode, glyph: Iconoir.cloudXmark, on: Setting.offline) { Setting.offline = $0 } } }
            }
        }
    }
}

/// The library: the places it keeps, a strip of its sections, and the chosen one below with its order.
struct LibraryPage: View {
    private static let all: [(section: Int, kind: Int32)] = [(12, NORI_PAGE_LIBRARY), (0, NORI_PAGE_ALBUMS), (2, NORI_PAGE_ARTISTS), (3, NORI_PAGE_SONGS), (4, NORI_PAGE_PLAYLISTS), (7, NORI_PAGE_GENRES), (8, NORI_PAGE_DECADES), (9, NORI_PAGE_FOLDERS), (10, NORI_PAGE_RADIO)]
    private static func name(_ kind: Int32) -> String {
        switch kind {
        case NORI_PAGE_LIBRARY: return Say.searchAll
        case NORI_PAGE_ALBUMS: return Say.albumsTitle
        case NORI_PAGE_ARTISTS: return Say.artists
        case NORI_PAGE_SONGS: return Say.songsTitle
        case NORI_PAGE_PLAYLISTS: return Say.playlists
        case NORI_PAGE_GENRES: return Say.genres
        case NORI_PAGE_DECADES: return L("Decades")
        case NORI_PAGE_FOLDERS: return Say.folders
        default: return Say.stations
        }
    }

    @AppStorage("nori.library.section") private var picked = Int(NORI_PAGE_LIBRARY)
    /// Each section's page, kept as soon as it is made: this is read while the view is drawn, which can be more than once.
    private final class Kept { var pages: [Int32: PageModel] = [:] }
    @State private var kept = Kept()
    /// Those opened so far, which stay as they were left; the one picked fades in over the one before.
    @State private var seen: Set<Int32> = []
    /// Counts the openings of a profile: its sections are new pages, read from the start.
    @State private var opening = 0
    @State private var orders: [Int32: [String: Any]] = [:]
    @State private var importing = false
    /// The playlists of a picked file that holds several, and the one picked of them.
    @State private var inFile: [[String: Any]] = []
    @State private var listPicked: Int?
    @State private var asking: Asking?
    @State private var typed = ""
    @State private var address = ""
    /// What Filter leaves of the albums and of the songs.
    @State private var filters: [Int32: Narrowing] = [:]
    @State private var filtering = false
    /// What Find holds of each section.
    @State private var finds: [Int32: String] = [:]
    @State private var finding: Task<Void, Never>?
    @Environment(\.push) private var push
    @Environment(\.look) private var look

    private enum Asking: Identifiable { case link, station, playlist; var id: Self { self } }

    var body: some View {
        let kinds = LibraryPage.all.filter { Nori.shared.rules.sections.contains($0.section) }.map(\.kind)
        let kind = kinds.contains(Int32(picked)) ? Int32(picked) : kinds.first ?? NORI_PAGE_ALBUMS
        let page = model(kind)
        let _ = Nori.shared.changes.devices, waits = nori_ios_library_waits()
        VStack(alignment: .leading, spacing: 0) {
            PageTitle(text: Say.library) { places }
            if waits != 0 {
                LibraryWaiting(waits: waits)
                Spacer(minLength: 0)
            } else if kinds.isEmpty {
                // A profile with no section here (a provider's, signed out) is found through search.
                Empty(title: L("Nothing is kept here: search for songs, albums and artists to play."), mark: Iconoir.search)
                Spacer(minLength: 0)
            } else {
            Strip(all: kinds, now: kind, words: LibraryPage.name) { show($0) }.padding(.top, 4).padding(.bottom, 10)
            ZStack {
                ForEach(kinds.filter { $0 == kind || seen.contains($0) }, id: \.self) { k in
                    section(k, shows: k == kind, among: kinds).opacity(k == kind ? 1 : 0).allowsHitTesting(k == kind).accessibilityHidden(k != kind)
                        .id("\(k) \(opening)")
                }
            }
            .animation(Theme.shared.fade, value: kind)
            }
        }
        .ignoresSafeArea(.keyboard)
        .background(Theme.shared.look.paper.ignoresSafeArea())
        .modifier(UnderClock())
        .wearing(Theme.shared.look)
        .toolbar(.hidden, for: .navigationBar)
        .preference(key: PaperKey.self, value: Theme.shared.look)
        .onChange(of: kind, initial: true) { was, now in
            seen.insert(now)
            readOrders(now)
            // Read again each time it is shown: another device may have changed it.
            if was != now, let page = kept.pages[now], page.answered { page.reload() }
        }
        .onChange(of: Nori.shared.changes.opened) {
            kept = Kept()
            opening += 1
            (seen, finds, orders) = ([kind], [:], [:])
            readOrders(kind)
            filters = [:]
            for albums in [true, false] { _ = Ask.libraryNarrow(albums: albums, Narrowing()).send() }
        }
        .sheet(isPresented: $filtering) { FilterSheet(albums: kind == NORI_PAGE_ALBUMS, now: Binding(get: { filters[kind] ?? Narrowing() }, set: { narrow(page, $0) })) }
        .sheet(isPresented: Binding(get: { !inFile.isEmpty }, set: { if !$0 { inFile = [] } }), onDismiss: { if let at = listPicked { listPicked = nil; review(at) } }) { FileLists(lists: inFile) { listPicked = $0; inFile = [] } }
        .choices(Say.importPlaylist, isPresented: $importing) {
            [Choice(title: Say.importFromLink, glyph: Iconoir.globe) { typed = ""; asking = .link },
             Choice(title: Say.importFromFile, glyph: Iconoir.download) { FilePicker.pick([.data]) { url in Importing.file(url) { lists in if lists.count == 1 { review(0) } else { inFile = lists } } } }]
        }
        .alert(asking == .link ? Say.importFromSpotify : asking == .playlist ? Say.newPlaylist : Say.newStation, isPresented: Binding(get: { asking != nil }, set: { if !$0 { asking = nil } }), presenting: asking) { what in
            if what == .link {
                TextField(Say.playlistLink, text: $typed).keyboardType(.URL).textInputAutocapitalization(.never)
                Button(Say.cancel, role: .cancel) {}
                Button(Say.importIt) { push(.importReview(typed.trimmingCharacters(in: .whitespaces))) }.disabled(typed.trimmingCharacters(in: .whitespaces).isEmpty)
            } else if what == .playlist {
                TextField(Say.name, text: $typed)
                Button(Say.cancel, role: .cancel) {}
                Button(Say.create) { create(page) }.disabled(typed.trimmingCharacters(in: .whitespaces).isEmpty)
            } else {
                TextField(Say.name, text: $typed)
                TextField(Say.streamUrl, text: $address).keyboardType(.URL).textInputAutocapitalization(.never)
                Button(Say.cancel, role: .cancel) {}
                Button(Say.add) { addStation(page) }.disabled(nori_ios_station_ready(typed, address) == 0)
            }
        }
    }

    private func section(_ kind: Int32, shows: Bool, among kinds: [Int32]) -> some View {
        let page = model(kind), narrowed = filters[kind]?.isEmpty == false || kind == NORI_PAGE_SONGS && !(finds[kind] ?? "").isEmpty
        return PageView(page: page, opensSection: { section in
            guard kinds.contains(section) else { return false }
            show(section)
            return true
        }, emptyTitle: narrowed ? L("Nothing matches these filters") : LibraryPage.none(kind).words, emptyMark: narrowed ? Iconoir.filterList : LibraryPage.none(kind).mark, find: kind == NORI_PAGE_SONGS ? "" : finds[kind] ?? "", part: true, shows: shows) {
            bar(page)
            NarrowingChips(now: filters[kind] ?? Narrowing()) { narrow(page, $0) }
        } lead: {
            if kind == NORI_PAGE_PLAYLISTS { playlistTools } else if kind == NORI_PAGE_RADIO {
                ActionRow(Say.newStation, glyph: Iconoir.plus) { (typed, address) = ("", ""); asking = .station }
            }
        }
    }

    private func review(_ list: Int) { if nori_ios_import_list(Int32(list)) { push(.importReview("")) } }

    /// Each section's page is kept while the library stands, with its place in the list. All's Random order
    /// shuffles by a seed of each opening, so a star or a refresh keeps its order.
    private func model(_ kind: Int32) -> PageModel {
        if let page = kept.pages[kind] { return page }
        let made = PageModel(PageRef(kind: kind, arg: kind == NORI_PAGE_LIBRARY ? String(UInt64.random(in: 1...UInt64.max)) : ""))
        kept.pages[kind] = made
        return made
    }

    private func show(_ kind: Int32) { picked = Int(kind) }

    /// What an empty section says, and its mark.
    private static func none(_ kind: Int32) -> (words: String, mark: [GlyphPart]?) {
        switch kind {
        case NORI_PAGE_ALBUMS: return (L("No albums yet"), Iconoir.compactDisc)
        case NORI_PAGE_ARTISTS: return (L("No artists yet"), Iconoir.user)
        case NORI_PAGE_SONGS: return Nori.shared.rules.indexed ? (L("No songs on this device yet. Settings, then Library and lists, then Update."), Iconoir.musicNote) : ("", nil)
        case NORI_PAGE_PLAYLISTS: return (L("No playlists yet"), Iconoir.playlist)
        case NORI_PAGE_GENRES: return (L("No genres"), Iconoir.viewGrid)
        case NORI_PAGE_DECADES: return (L("No songs with a release year"), Iconoir.calendar)
        case NORI_PAGE_FOLDERS: return (L("No folders"), Iconoir.folder)
        case NORI_PAGE_RADIO: return (Say.noStations, Iconoir.antennaSignal)
        default: return (L("No playlists or favorites yet"), nil)
        }
    }

    private func readOrders(_ kind: Int32) { orders[kind] = takenJSON(nori_ios_sorts(kind)) as? [String: Any] }

    /// Favorites, downloads and the history, beside the title.
    private var places: some View {
        let has = Nori.shared.rules.sections
        return HStack(spacing: 0) {
            if has.contains(1) { GlyphButton(glyph: Iconoir.sealOutline, label: Say.favorites, size: 21, side: 48) { push(.page(PageRef(kind: NORI_PAGE_STARRED, title: Say.favorites))) } }
            if has.contains(11) { GlyphButton(glyph: Iconoir.download, label: Say.downloads, size: 21, side: 48) { push(.downloads) } }
            if has.contains(6) { GlyphButton(glyph: Iconoir.clockRotateRight, label: Say.history, size: 21, side: 48) { push(.history) } }
        }
    }

    /// The section's order, its filter, Shuffle, and Find at the end, whose field grows out over the rest.
    @ViewBuilder private func bar(_ page: PageModel) -> some View {
        let kind = page.kind, finds = kind != NORI_PAGE_LIBRARY && kind != NORI_PAGE_RADIO
        let orders = orders[kind], ordered = !(orders?["all"] as? [String] ?? []).isEmpty
        // The songs of a profile without an index come as the source lists them.
        if ordered || finds, kind != NORI_PAGE_SONGS || Nori.shared.rules.indexed {
            FindBar(find: Binding(get: { self.finds[kind] ?? "" }, set: { find(page, $0) }), finds: finds) {
                if let orders, ordered {
                    SortChip(orders: orders) { name in
                        nori_ios_sort(kind, name)
                        readOrders(kind)
                        page.again()
                    }
                }
                if kind == NORI_PAGE_DECADES || kind == NORI_PAGE_FOLDERS { turn(page) }
                if kind == NORI_PAGE_ALBUMS || kind == NORI_PAGE_SONGS, Nori.shared.rules.stars || Nori.shared.rules.indexed { FilterChip(on: !(filters[page.kind] ?? Narrowing()).isEmpty) { filtering = true } }
                Spacer(minLength: 0)
                if Nori.shared.rules.account, kind == NORI_PAGE_ALBUMS || kind == NORI_PAGE_SONGS { GlyphButton(glyph: Iconoir.shuffle, label: Say.shuffle, side: 48) { shuffle(albums: kind == NORI_PAGE_ALBUMS) } }
            }
            .padding(.bottom, kind == NORI_PAGE_LIBRARY ? 0 : 10)
        }
    }

    /// A list with a single order: a tap turns it around.
    private func turn(_ page: PageModel) -> some View {
        let turned = page.arg == "turned", name = page.kind == NORI_PAGE_DECADES ? L("Decade") : Say.name
        return Button { page.arg = turned ? "" : "turned"; page.again() } label: {
            HStack(spacing: 4) {
                Text(name).type(14, .medium, most: 21).lineLimit(1)
                Glyph((page.kind == NORI_PAGE_DECADES) != turned ? Iconoir.arrowDown : Iconoir.arrowUp, 14)
            }
            .foregroundStyle(look.text).padding(.horizontal, 8).frame(minHeight: 34).contentShape(Rectangle())
        }
        .buttonStyle(Pressed())
        .accessibilityLabel("\(Say.sortBy) \(name)")
    }

    private func narrow(_ page: PageModel, _ to: Narrowing) {
        var to = to
        if page.kind == NORI_PAGE_SONGS { to.find = finds[page.kind] ?? "" }
        withAnimation(Theme.shared.motion) { filters[page.kind] = to }
        _ = Ask.libraryNarrow(albums: page.kind == NORI_PAGE_ALBUMS, to).send()
        page.again()
    }

    /// Find holds `words`: the songs are looked for in the whole library, read or not, once the typing rests.
    private func find(_ page: PageModel, _ words: String) {
        let had = finds[page.kind] ?? ""
        finds[page.kind] = words
        guard page.kind == NORI_PAGE_SONGS, words != had else { return }
        finding?.cancel()
        finding = Task {
            try? await Task.sleep(for: .milliseconds(150))
            if !Task.isCancelled { narrow(page, filters[page.kind] ?? Narrowing()) }
        }
    }

    private func create(_ page: PageModel) {
        let name = typed.trimmingCharacters(in: .whitespaces)
        guard !name.isEmpty else { return }
        off({ takeAction(nori_ios_playlist_create(0, -1, name)) }) { (r: Result<Bool, BridgeFailure>) in
            if case .failure(let e) = r { Nori.shared.say(Say.failure(e, during: Say.couldNotCreatePlaylist)) } else { Nori.shared.say(Say.playlistCreated(name)); Nori.shared.playlistsChanged() }
        }
    }

    private func shuffle(albums: Bool) {
        off({ takeAction(albums ? nori_ios_shuffle_library(1) : nori_ios_shuffle_listed()) }) { (r: Result<Bool, BridgeFailure>) in
            switch r {
            case .success(let any): if !any, let words = Say.note(NORI_NOTE_NOTHING_TO_PLAY, 0) { Nori.shared.say(words) }
            case .failure(let e): Nori.shared.say(Say.failure(e, during: Say.couldNotLoadSongs))
            }
        }
    }

    private var playlistTools: some View {
        Group {
            if Nori.shared.rules.sections.contains(5) { GroupRow(Say.smartPlaylists, glyph: Iconoir.magicWand, arrow: true) { push(.page(PageRef(kind: NORI_PAGE_SMARTS, title: Say.smartPlaylists))) } }
            GroupRow(Say.newPlaylist, glyph: Iconoir.plus) { typed = ""; asking = .playlist }
            GroupRow(Say.importPlaylist, glyph: Iconoir.download) { importing = true }
        }
        .padding(.top, -10)
        .padding(.bottom, 10)
    }

    private func addStation(_ page: PageModel) {
        let (name, url) = (typed, address)
        off({ takeAction(nori_ios_station_create(name, url)) }) { (r: Result<Bool, BridgeFailure>) in
            if case .failure(let e) = r { Nori.shared.say(e.code.map { Say.failure($0, e.detail) } ?? Say.failed) }
            page.reload()
        }
    }
}

/// Find's field growing out of its glyph, its words their own size all the way.
private struct Grown: ViewModifier, Animatable {
    var share: CGFloat
    var animatableData: CGFloat { get { share } set { share = newValue } }
    func body(content: Content) -> some View { Trailing(share: share) { content }.opacity(min(1, (share - 0.12) / 0.44)) }

    private struct Trailing: Layout {
        let share: CGFloat
        func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache _: inout ()) -> CGSize {
            let h = subviews.first?.sizeThatFits(proposal).height ?? 0
            return CGSize(width: proposal.width ?? 0, height: h)
        }
        func placeSubviews(in b: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache _: inout ()) {
            subviews.first?.place(at: CGPoint(x: b.maxX, y: b.minY), anchor: .topTrailing, proposal: ProposedViewSize(width: b.width * share, height: b.height))
        }
    }
}

/// A list's bar: what orders it, and Find at the end, whose field grows out over the rest.
struct FindBar<Rest: View>: View {
    @Binding var find: String
    var finds = true
    @ViewBuilder let rest: Rest
    @State private var finding = false
    @FocusState private var typing: Bool
    @Environment(\.look) private var look

    var body: some View {
        HStack(spacing: 0) {
            ZStack(alignment: .trailing) {
                HStack(spacing: 8) { rest }.frame(maxWidth: .infinity, alignment: .leading)
                    .opacity(finding ? 0 : 1).offset(x: finding ? -24 : 0).allowsHitTesting(!finding)
                if finding {
                    HStack(spacing: 6) {
                        Glyph(Iconoir.search, 16).foregroundStyle(look.soft)
                        TextField("", text: $find, prompt: Text(L("Find")).foregroundStyle(look.soft)).type(14, .medium, most: 21).focused($typing).autocorrectionDisabled().textInputAutocapitalization(.never).submitLabel(.done).accessibilityLabel(L("Find"))
                    }
                    .padding(.horizontal, 12)
                    .frame(height: 34)
                    .background(look.raised, in: Capsule())
                    .overlay(Capsule().strokeBorder(typing ? look.lit : look.line, lineWidth: typing ? 1 : 0.5))
                    .padding(.leading, 8)
                    .transition(.modifier(active: Grown(share: 0.12), identity: Grown(share: 1)))
                    .onAppear { typing = true }
                }
            }
            if finds {
                ZStack {
                    GlyphButton(glyph: finding ? Iconoir.xmark : Iconoir.search, label: finding ? Say.close : L("Find"), size: 22, side: 48) {
                        withAnimation(Theme.shared.motion) { finding.toggle() }
                        if !finding { find = "" }
                    }
                    .id(finding).transition(.opacity.animation(Theme.shared.fade))
                }
            }
        }
        .frame(height: 34)
        .padding(.leading, Space.gutter - 8)
        .padding(.trailing, Space.tight)
    }
}

/// What the account has as favorites, found by name.
struct FavoritesPage: View {
    @State private var page = PageModel(PageRef(kind: NORI_PAGE_STARRED, title: Say.favorites))
    @State private var find = ""

    var body: some View {
        PageView(page: page, emptyTitle: L("No favorite songs yet. Tap the seal on a song and it will be here."), emptyMark: Iconoir.sealOutline, find: find) {
            PushedTitle(Say.favorites)
            FindBar(find: $find) { EmptyView() }.padding(.top, 4).padding(.bottom, 6)
        } lead: { EmptyView() }
    }
}

/// The index at every key, the server after a typing pause. Under the field, the kinds found.
struct SearchPage: View {
    @State private var page = PageModel(PageRef(kind: NORI_PAGE_SEARCH))
    @State private var typed = ""
    @State private var pending: Task<Void, Never>?
    @Environment(\.look) private var look
    @Environment(\.push) private var push

    var body: some View {
        let recent = page.raw["recent"] as? [String] ?? []
        PageView(page: page, opens: opens, whole: { s in s.raw["more"] as? Bool == true ? { pick(s.key) } : nil }, emptyTitle: page.arg.isEmpty ? "" : L("Nothing found"), emptyMark: page.arg.isEmpty ? nil : Iconoir.search) {
            PageTitle(Say.search)
            Field(hint: Say.searchHint, text: $typed, glyph: Iconoir.search, clears: true, wakes: Nori.shared.searchTaps, submit: .search) {
                nori_ios_remember(page.arg)
                pending?.cancel()
                page.reload()
            }
            .padding(.horizontal, Space.gutter)
            .padding(.top, 8)
            if !page.arg.isEmpty, let failed = page.raw["fallback"] as? [String: Any] {
                let why = Say.pageFailure(Int32(failed["error"] as? Int ?? 0), failed["detail"] as? String ?? "").title
                // With what plugins found alone, there are no offline results to speak of.
                Text(page.sections.contains { !$0.ofPlugin } ? LF("Server search failed: %1$@ — showing offline results", why) : why).type(13).foregroundStyle(Color.wrong).padding(.horizontal, Space.gutter)
            }
            if !page.arg.isEmpty { kinds }
        } lead: {
            if page.arg.isEmpty, !recent.isEmpty {
                HStack {
                    Text(L("Recent searches")).type(19, .semibold, most: 32).tracking(-0.2)
                    Spacer()
                    Button(L("Clear all")) { forget(nil) }.type(14, .semibold, most: 21).buttonStyle(Pressed())
                }
                .padding(.horizontal, Space.gutter).padding(.top, 12).padding(.bottom, 10)
                ForEach(recent, id: \.self) { words in
                    HStack(spacing: 14) { Glyph(Iconoir.clockRotateRight, 20).foregroundStyle(look.soft); Text(words).type(16).lineLimit(1); Spacer() }
                        .padding(.horizontal, Space.gutter).padding(.vertical, 9).held(tap: { typed = words })
                        .modifier(RowSwipes(right: RowSwipe(glyph: Iconoir.xmark, words: Say.remove) { forget(words) }, left: RowSwipe(glyph: Iconoir.xmark, words: Say.remove) { forget(words) }, gone: true))
                }
            }
        }
        .onChange(of: typed) { edited() }
    }

    @ViewBuilder private var kinds: some View {
        let kinds = page.raw["kinds"] as? [String] ?? [], counts = page.raw["counts"] as? [String: Int] ?? [:], beyond = page.raw["beyond"] as? [String] ?? []
        if !kinds.isEmpty {
            Strip(all: [""] + kinds, now: page.raw["kind"] as? String ?? "", words: { $0.isEmpty ? Say.searchAll : Say.shelf($0) }, count: { k in counts[k].map { beyond.contains(k) ? "\($0)+" : "\($0)" } }) { pick($0) }.padding(.top, 6)
        }
    }

    /// Forgets a recent search, or all of them.
    private func forget(_ words: String?) {
        Task {
            _ = try? await Ask.searchForget(words).answer()
            page.reload()
        }
    }

    private func pick(_ key: String) {
        nori_ios_search_pick(key)
        page.turn()
    }

    private func edited() {
        let query = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard query != page.arg else { return }
        page.arg = query
        pending?.cancel()
        guard !query.isEmpty else { return page.reload() }
        // What the index has shows with each letter; the server is asked once the typing rests.
        page.typed()
        pending = Task {
            try? await Task.sleep(for: .milliseconds(Int(nori_ios_search_delay_ms())))
            if !Task.isCancelled { page.reload() }
        }
    }

    private func opens(_ item: Item) -> Bool {
        if !page.arg.isEmpty { nori_ios_remember(page.arg) }
        return false
    }
}

/// The downloaded music, with a way to the queue over it.
struct DownloadsPage: View {
    @State private var reviewing = false
    @State private var automatic = false
    @State private var page = PageModel(PageRef(kind: NORI_PAGE_DOWNLOADS))
    @Environment(\.look) private var look
    @Environment(\.push) private var push

    var body: some View {
        let kinds = page.raw["kinds"] as? [String] ?? [], now = page.raw["kind"] as? String, all = Downloads.shared
        PageView(page: page, emptyTitle: L("Nothing downloaded yet"), emptyMark: Iconoir.download) {
            PushedTitle(text: Say.downloads) {
                if all.read, !all.active {
                    Button { push(.downloadQueue) } label: {
                        HStack(spacing: 6) { Glyph(Iconoir.dataTransferDown, 16); Text(L("Queue")).type(14, .medium, most: 21).lineLimit(1) }
                            .foregroundStyle(look.soft).padding(.horizontal, 8).frame(minHeight: 34).contentShape(Rectangle())
                    }
                    .buttonStyle(Pressed())
                    .transition(.opacity)
                }
                Menu {
                    Button(L("Library downloads")) {
                        automatic = page.raw["autoDownloadLibrary"] as? Bool == true
                        reviewing = true
                    }
                    .disabled(page.raw["libraryDownload"] == nil)
                    Button(SettingWords.section("Storage")) { push(.settings("Data")) }
                } label: {
                    Glyph(Iconoir.moreHoriz, 20).foregroundStyle(look.soft).frame(width: 44, height: 44).contentShape(Rectangle())
                }
                .accessibilityLabel(Say.more)
            }
            if all.active { WorkCard { push(.downloadQueue) }.transition(.opacity) }
            if !kinds.isEmpty {
                Strip(all: [""] + kinds, now: now ?? "", words: { $0.isEmpty ? Say.searchAll : Say.shelf($0) }) { pick($0) }.padding(.vertical, 5)
            }
        } lead: { EmptyView() }
        .onChange(of: all.turn) { page.reload() }
        .onChange(of: Nori.shared.rules.signedOut) { reviewing = false; page.reload() }
        .onChange(of: Nori.shared.changes.profile) { reviewing = false }
        .sheet(isPresented: $reviewing) {
            libraryControls(page.raw["libraryDownload"] as? String ?? "", wasAutomatic: page.raw["autoDownloadLibrary"] as? Bool == true)
        }
    }

    private func libraryControls(_ mode: String, wasAutomatic: Bool) -> some View {
        let available = mode == "Account" || mode == "Indexed"
        let detail = switch mode {
        case "Account": L("Download the songs currently in your account library.")
        case "Indexed": SettingWords.downloadLibraryDetail
        case "NeedsIndex": L("Update Offline search first, under Library.")
        case "SignIn": L("Sign in to download your library.")
        default: L("Whole-library downloads are unavailable for this profile.")
        }
        let stopping = wasAutomatic && !automatic
        return SheetPage(title: L("Library downloads"), detail: detail) {
            if available || wasAutomatic {
                SwitchRow(title: L("Download new songs automatically"), detail: L("Wi-Fi only"), on: automatic) { automatic = $0 }
                if available || stopping {
                    SheetRow(title: stopping ? L("Turn off") : SettingWords.downloadLibrary, glyph: stopping ? nil : Iconoir.download) {
                        reviewing = false
                        Ask.settingsDo(stopping ? "StopKeepingLibrary" : automatic ? "KeepLibrary" : "DownloadLibrary").go()
                    }
                }
            }
            SheetRow(title: Say.cancel) { reviewing = false }
        }
    }

    private func pick(_ key: String) {
        page.arg = key
        page.turn()
    }
}

/// A page of sections in hand: a shelf in full.
struct ShelfPage: View {
    let id: String
    let title: String
    @Environment(\.push) private var push
    @State private var sheet: PageSheet?

    var body: some View {
        let look = Theme.shared.look
        GeometryReader { g in
            let artists = Shelves.at(id).first?.items.first?.kind == "artist"
            let columns = artists ? max(3, Int((g.size.width - Space.gutter) / 130)) : max(2, Int((g.size.width - Space.gutter) / 210)), side = floor((g.size.width - Space.gutter * 2 - 12 * CGFloat(columns - 1)) / CGFloat(columns))
            ScrollView {
                PushedTitle(title)
                LazyVGrid(columns: Array(repeating: GridItem(.fixed(side), spacing: 12, alignment: .top), count: columns), spacing: 12) {
                    ForEach(Array((Shelves.at(id).first?.items ?? []).enumerated()), id: \.offset) { _, item in
                        Card(item: item, side: side).held(tap: { if let r = Route(item) { push(r) } }, hold: CollectionMenu.offered(item) ? { sheet = .collection(item) } : nil)
                    }
                }
                .padding(.bottom, 24)
            }
        }
        .background(look.paper.ignoresSafeArea())
        .wearing(look)
        .toolbar(.hidden, for: .navigationBar)
        .sheet(item: $sheet) { SheetView(sheet: $0, push: push) }
    }
}

/// In place of a library that can't be read yet, what it waits for (`nori_ios_library_waits`).
struct LibraryWaiting: View {
    let waits: Int32
    @Environment(\.push) private var push

    var body: some View {
        switch waits {
        case 2: Empty(title: Say.jamWaitingToJoin, mark: Iconoir.community)
        case 3: Empty(title: Say.nothingHere, mark: Iconoir.musicNote, step: Say.addServer) { push(.providers) }
        default: Empty(title: Say.waitingForFiles, mark: Iconoir.computer, step: Say.yourDevices) { push(.yourDevices) }
        }
    }
}
