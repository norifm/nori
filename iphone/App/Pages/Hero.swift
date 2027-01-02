import SwiftUI

/// How far a headed page has scrolled, for the picture behind it.
@MainActor @Observable
final class HeroScroll {
    var y: CGFloat = 0
    /// Where the page's head reaches the top and stays.
    @ObservationIgnored var pins: CGFloat = 0
}

/// Where a headed page's parts are: its picture, a little taller than square, going soft into the page as the
/// player's sleeve does, and the name rising into that.
struct HeroPlace {
    static let deeper: CGFloat = 44
    /// The room the artist's line takes under a name; a page with none lets the name down by it.
    static let line: CGFloat = 28
    /// Nothing at the page's top but its name.
    static let bare: CGFloat = 72
    let sleeve: SleevePlace
    let banner: Bool
    /// No picture: how far down the head stands instead.
    private var bared: CGFloat?
    var pictured: Bool { bared == nil }
    private var deep: CGFloat = 0

    /// A smart playlist's, with nothing over its name, or a mix's without covers, whose tile stands there.
    init(bare height: CGFloat) {
        (sleeve, banner, bared) = (SleevePlace(rect: .zero), false, height)
    }

    /// Sideways the picture is the page's left half, and what the page holds stands beside it.
    /// An artist's photo stays square, as it was taken.
    init(_ size: CGSize, inset: CGFloat = 0, artist: Bool = false) {
        deep = artist ? 0 : Self.deeper
        if size.width > size.height {
            sleeve = SleevePlace(rect: CGRect(x: 0, y: 0, width: min(max(size.width * 0.45, 360), size.width / 2) + 28 + inset, height: size.height), across: true)
        } else { sleeve = SleevePlace(rect: CGRect(x: 0, y: 0, width: size.width, height: size.width + deep)) }
        banner = false
    }

    /// A genre's or a decade's: a band across the page's top, with its lists under it.
    init(banner width: CGFloat, top: CGFloat) {
        sleeve = SleevePlace(rect: CGRect(x: 0, y: 0, width: width, height: min(width / 3, 144) + top))
        banner = true
    }

    /// How far down the head stands: `top` of it is the clock's room.
    func head(line: Bool, top: CGFloat) -> CGFloat {
        if let bared { return bared }
        return banner ? sleeve.rect.height + 8 - top : sleeve.rect.height - Space.titleRise - deep + (line ? 0 : Self.line) - top
    }
}

/// A mix without covers: its own colors, its mark and its name, as its page's picture.
struct MixTile: View {
    static let side: CGFloat = 236
    let page: PageModel

    var body: some View {
        let c = (page.head["tile"] as? [NSNumber] ?? []).map { Color(argb: $0.uint32Value) }
        ZStack(alignment: .bottomLeading) {
            if c.count >= 5 {
                LinearGradient(colors: [c[0], c[1]], startPoint: .topLeading, endPoint: .bottomTrailing)
                LinearGradient(stops: [.init(color: c[2], location: 0.38), .init(color: c[3], location: 0.72), .init(color: c[4], location: 1)], startPoint: .top, endPoint: .bottom)
            }
            VStack(alignment: .leading, spacing: 4) {
                Glyph(page.head["n"] as? Int == 0 ? Iconoir.seal : Iconoir.sparks, 22).opacity(0.9)
                Text(page.name).type(24, .semibold, .title, most: 34, leading: 1.17).lineLimit(2)
            }
            .foregroundStyle(.white).padding(18)
        }
        .frame(width: Self.side, height: Self.side)
        .clipShape(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
        .accessibilityHidden(true)
    }
}

/// A headed page's picture, behind what scrolls: it fades and lags as the page goes up, and grows as it is
/// pulled down.
struct HeroPicture: View {
    let page: PageModel
    let place: HeroPlace
    let scroll: HeroScroll
    /// The displayed picture may still be a stand-in. Retry only incomplete pictures on reconnect.
    @State private var sharp: SleevePicture?
    @State private var resolved: [String]?
    @Environment(\.look) private var look

    private struct Request: Equatable {
        let covers: [String]
        let returns: Int
    }

    private var picture: SleevePicture? {
        // Before the page is laid out the band has no shape to make a picture of.
        sharp ?? (place.sleeve.rect.width > 0 ? page.early { HeroPicture.near(covers, tall: HeroPicture.tall(place)) } : nil)
    }

    private static func tall(_ place: HeroPlace) -> CGFloat { place.banner ? place.sleeve.rect.height / place.sleeve.rect.width : 1 }

    /// The covers it is made of: those of the tile that opened it, until the page answers.
    private var covers: [String] {
        let all = page.head["covers"] as? [String] ?? page.ref.covers
        if place.banner { return all.count >= 4 ? Array(all.prefix(4)) : all.isEmpty ? page.cover.isEmpty ? [] : [page.cover] : Array(all.prefix(1)) }
        // A mix has no cover of its own: the one its tile lent is only the first of its four.
        return (page.cover.isEmpty || page.kind == NORI_PAGE_MIX) && all.count >= 4 ? Array(all.prefix(4)) : page.cover.isEmpty ? [] : [page.cover]
    }

    var body: some View {
        let request = Request(covers: covers, returns: Nori.shared.returns)
        Drawn(picture: picture, mark: request.covers.isEmpty ? emptyMark : nil, place: place.sleeve, whole: place.banner, scroll: scroll)
            .task(id: request) {
                guard !request.covers.isEmpty, resolved != request.covers else { return }
                let found = await HeroPicture.load(request.covers, tall: HeroPicture.tall(place)) { near in
                    if covers == request.covers, picture == nil { withAnimation(Theme.shared.fade) { sharp = near } }
                }
                guard !Task.isCancelled, let found else { return }
                resolved = request.covers
                // The same covers, sharper, or others in their place.
                withAnimation(picture?.cover == found.cover ? nil : Theme.shared.fade) { sharp = found }
            }
            .accessibilityHidden(true)
    }

    private var emptyMark: [GlyphPart] {
        switch page.kind {
        case NORI_PAGE_ARTIST, NORI_PAGE_DOWNLOADED_ARTIST: return Iconoir.user
        case NORI_PAGE_PLAYLIST, NORI_PAGE_DOWNLOADED_PLAYLIST: return Iconoir.playlist
        case NORI_PAGE_SMART: return Iconoir.magicWand
        default: return Iconoir.musicNote
        }
    }

    /// One cover, or four as one picture, `tall` times as high as wide, each cropped to its part.
    private static func load(_ ids: [String], tall: CGFloat, meanwhile: @escaping (SleevePicture) -> Void) async -> SleevePicture? {
        guard let first = ids.first else { return nil }
        if ids.count == 1, tall == 1 { return await Covers.load(first, px: SleevePicture.px, meanwhile: { meanwhile(SleevePicture(first, $0)) }).map { SleevePicture(first, $0) } }
        var parts: [UIImage] = []
        var complete = true
        let px = ids.count == 1 ? SleevePicture.px : SleevePicture.px / 2
        for id in ids {
            guard !Task.isCancelled else { return nil }
            var fallback: UIImage?
            let image = await Covers.load(id, px: px, meanwhile: { fallback = $0 })
            if image == nil { complete = false }
            if let part = image ?? fallback { parts.append(part) }
        }
        let picture = joined(ids, parts, tall: tall, px: SleevePicture.px)
        if complete { return picture }
        if let picture { meanwhile(picture) }
        return nil
    }

    /// What of them is in memory, as the tile drew it: there in the page's first frame.
    private static func near(_ ids: [String], tall: CGFloat) -> SleevePicture? {
        let parts = ids.compactMap(Covers.near)
        guard let first = parts.first?.cgImage, parts.count == ids.count else { return nil }
        return tall == 1 && ids.count == 1 ? SleevePicture(ids[0], parts[0]) : joined(ids, parts, tall: tall, px: first.width * (parts.count == 4 ? 2 : 1))
    }

    private static func joined(_ ids: [String], _ all: [UIImage], tall: CGFloat, px: Int) -> SleevePicture? {
        var parts = all
        guard parts.count == 4 || (tall != 1 && !parts.isEmpty) else { return parts.first.map { SleevePicture(ids[0], $0) } }
        if parts.count < 4 { parts = [parts[0]] }
        let across = CGFloat(parts.count == 4 ? 2 : 1), w = CGFloat(px) / across, h = w * tall, format = UIGraphicsImageRendererFormat()
        (format.scale, format.opaque) = (1, true)
        let whole = UIGraphicsImageRenderer(size: CGSize(width: w * across, height: h * across), format: format).image { c in
            for (i, p) in parts.enumerated() {
                let part = CGRect(x: CGFloat(i % 2) * w, y: CGFloat(i / 2) * h, width: w, height: h)
                c.cgContext.saveGState()
                c.cgContext.clip(to: part)
                p.draw(in: CGRect(x: part.minX, y: part.midY - w / 2, width: w, height: w))
                c.cgContext.restoreGState()
            }
        }
        return SleevePicture(ids.joined(separator: " "), whole)
    }

    private struct Drawn: View {
        let picture: SleevePicture?, mark: [GlyphPart]?, place: SleevePlace, whole: Bool, scroll: HeroScroll
        @Environment(\.look) private var look

        var body: some View {
            let y = place.across ? 0 : max(0, scroll.y), pull = place.across ? 0 : max(0, -scroll.y), h = place.rect.height
            SoftSleeve(place: place, blur: 1) { soft in
                ZStack {
                    if let mark { ZStack { look[.surfaceVariant]; Glyph(mark, 84).foregroundStyle(look.veil(0.3)) } } else { look[.surfaceVariant] }
                    if let picture {
                        (soft ? picture.soft(look.band) : picture.sharp).resizable().interpolation(soft ? .medium : .high).frame(width: whole ? place.rect.width : place.side, height: whole ? h : place.side).transition(.opacity)
                    }
                    if !soft { SleeveShade() }
                }
                .frame(width: place.rect.width, height: h)
                .offset(y: y * 0.4)
                .clipped()
            }
            .opacity(1 - min(1, y / h) * 0.5)
            .scaleEffect(1 + pull / h, anchor: .top)
            .offset(y: -y)
        }
    }
}

/// A headed page's name, Play between Shuffle and its own glyph, then the list's words with what the whole list
/// offers. It stays at the top once it gets there, the page's color coming in behind it.
struct Hero: View {
    let page: PageModel
    let scroll: HeroScroll
    /// The clock's room over it; none where the head only stands beside the picture.
    let top: CGFloat
    let open: (Route) -> Void
    let sheet: (PageSheet) -> Void
    /// Off where more than the head stays at the top, over a backing of its own.
    var backed = true
    @Environment(\.look) private var look

    private var item: Item { Item(page.head.isEmpty ? ["t": page.ref.title, "c": page.ref.cover] : page.head) }
    private var kindName: String { page.subject }

    /// An album's artist or a playlist's description; nothing else has a line there.
    static func line(_ page: PageModel) -> String {
        if page.head.isEmpty { return page.ref.line }
        switch page.subject {
        case "album": return page.head["s"] as? String ?? ""
        case "playlist": return page.head["note"] as? String ?? ""
        default: return ""
        }
    }

    var body: some View {
        let bits = page.heroBits
        let note = page.ofPlaylist ? Hero.line(page) : ""
        VStack(spacing: 0) {
            VStack(spacing: 3) {
                Text(page.name).type(page.ofArtist ? 32 : 27, .bold, .title, most: 46, leading: 1.19).tracking(-0.3).multilineTextAlignment(.center).lineLimit(2).minimumScaleFactor(0.7)
                    .accessibilityAddTraits(.isHeader)
                    .offset(y: note.isEmpty ? 0 : -HeroPlace.line)
                if !page.ofPlaylist { subtitle }
            }
            // Keep the controls anchored. Without a note the name sits at the bottom of this space.
            .frame(maxWidth: page.ofPlaylist ? .infinity : nil)
            .padding(.top, page.ofPlaylist ? HeroPlace.line : 0)
            .overlay(alignment: .bottom) {
                if page.ofPlaylist, !note.isEmpty {
                    Text(note).type(17, .medium, most: 28).lineLimit(1).minimumScaleFactor(0.75)
                        .frame(height: HeroPlace.line).transition(.opacity)
                }
            }
            .animation(Theme.shared.moves ? .easeOut(duration: 0.2) : nil, value: note.isEmpty)
            .padding(.horizontal, 44)
            .onLongPressGesture(minimumDuration: 0.4) { if CollectionMenu.offered(item) { Haptics.tap(); sheet(.collection(item)) } }
            HStack(spacing: 4) {
                GlyphButton(glyph: Iconoir.shuffle, label: Say.shuffle, side: 48, lit: bits & 1 != 0) { page.press(shuffle: true) }
                    .disabled(page.vacant).opacity(page.vacant ? 0.4 : 1)
                let pausing = bits & 4 != 0
                Pill(title: pausing ? Say.pause : Say.play, glyph: pausing ? Iconoir.pauseSolid : Iconoir.playSolid, wide: true) { page.press(shuffle: false) }.disabled(page.vacant)
                own
            }
            .padding(.horizontal, Space.tight)
            .padding(.top, 12)
            .animation(Theme.shared.settle(), value: page.vacant)
            HStack(spacing: 0) {
                caption.contentTransition(.opacity).animation(Theme.shared.fade, value: page.line)
                actions.transition(.opacity).animation(Theme.shared.fade, value: page.answered)
            }
            .padding(.leading, Space.gutter)
            .padding(.trailing, Space.tight)
            .frame(minHeight: 48)
            .padding(.top, 6)
            Hairline().padding(.horizontal, Space.gutter)
        }
        .padding(.top, top)
        .padding(.bottom, 10)
        .frame(maxWidth: .infinity)
        .background { Backing(scroll: scroll, on: top > 0 && backed) }
    }

    /// The page behind the head, over its last stretch up, and a soft edge under it.
    struct Backing: View {
        let scroll: HeroScroll, on: Bool
        @Environment(\.look) private var look
        var body: some View {
            if on {
                let shown = 1 - min(1, max(0, (scroll.pins - scroll.y) / 64))
                look.paper.overlay(alignment: .bottom) {
                    LinearGradient(colors: [look.paper, look.paper.opacity(0)], startPoint: .top, endPoint: .bottom).frame(height: 18).offset(y: 18)
                }
                .opacity(shown)
                .allowsHitTesting(false)
            }
        }
    }

    @ViewBuilder private var subtitle: some View {
        let words = Hero.line(page)
        let artist = page.head["artistId"] as? String ?? ""
        if !words.isEmpty {
            Button { open(.page(PageRef(kind: NORI_PAGE_ARTIST, arg: artist, title: words))) } label: {
                Text(words).type(17, .medium, most: 28).lineLimit(1)
            }
            .buttonStyle(Pressed())
            .disabled(artist.isEmpty)
        }
    }

    /// What the list holds: an album's whole fields where they fit beside the actions, fewer where not, and all of
    /// them at a tap.
    @ViewBuilder private var caption: some View {
        let lines = page.captions
        if lines.count > 1 {
            Button { sheet(.details(page.details, nil)) } label: {
                ViewThatFits(in: .horizontal) {
                    Text(lines[0]).type(13).fixedSize()
                    ForEach(Array(lines.enumerated()), id: \.offset) { _, line in Text(line).type(12).fixedSize() }
                }
                .foregroundStyle(look.soft).frame(maxWidth: .infinity, minHeight: 40, alignment: .leading).contentShape(Rectangle())
            }
            .buttonStyle(Pressed())
        } else {
            Text(page.line.isEmpty ? " " : page.line).type(13).foregroundStyle(look.soft).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading).accessibilityHidden(page.line.isEmpty)
        }
    }

    /// After Play: the seal, or a mix's Save as playlist.
    @ViewBuilder private var own: some View {
        let seals = kindName == "playlist" && page.head["seals"] as? Bool == true
        if !item.external, kindName == "album" || kindName == "artist" || seals, Nori.shared.rules.stars || seals {
            Seal(item: item, side: 48)
        } else if Nori.shared.rules.account, ["mix", "genre", "decade"].contains(kindName), (page.head["count"] as? Int ?? 0) > 0 {
            GlyphButton(glyph: Iconoir.plusCircle, label: L("Save as playlist"), side: 48) {
                let (list, name) = (page.list, page.name)
                off({ takeAction(nori_ios_save_list(list, name)) }) { (r: Result<String, BridgeFailure>) in
                    switch r {
                    case .success(let made):
                        Nori.shared.say(Say.playlistCreated(made))
                        Nori.shared.playlistsChanged()
                    case .failure(let e): Nori.shared.say(Say.failure(e, during: Say.couldNotCreatePlaylist))
                    }
                }
            }
        } else { Color.clear.frame(width: 48, height: 44) }
    }

    /// What the whole list offers (`nori_ios_page_actions`).
    private var actions: some View {
        let flag: Int32 = page.head[page.kind == NORI_PAGE_PLAYLIST ? "imported" : "refreshable"] as? Bool == true ? 1 : 0
        let lines = page.sections.isEmpty ? [] : takenValue(nori_ios_page_actions(page.list, page.kind, flag, page.arg)) as? [[String: Int]] ?? []
        return HStack(spacing: 0) {
            if page.head["m3u"] as? Bool == true, !page.sections.isEmpty { button(Iconoir.download, L("Save M3U"), saveM3u) }
            ForEach(Array(lines.enumerated()), id: \.offset) { _, line in action(line) }
        }
    }

    @ViewBuilder private func action(_ line: [String: Int]) -> some View {
        let (list, kind, arg) = (page.list, page.kind, page.arg)
        switch line["a"] {
        case 0:
            let act = line["act"] ?? 0, n = line["n"] ?? 0
            let run = { Downloading.run(Int32(act), n: n) { .success(Int(nori_ios_download_act(list, $0))) } }
            if act == 3 { StopRing(fill: arriving, side: 48, stop: run) } else { button(act == 2 ? Iconoir.checkCircle : Iconoir.download, Say.downloadEntry(act, n), run) }
        case 1: button(Iconoir.download, L("Download everything")) { Downloading.run(0, n: 0) { takeAction(nori_ios_collection_download_act(NORI_PAGE_ARTIST, arg, $0)) } }
        case 2: button(Iconoir.playlist, Say.addToQueue) { if kindName == "artist" { nori_ios_enqueue_collection(kind, arg, 0) } else { nori_ios_enqueue_list(list, -1, 0) } }
        case 3: button(Iconoir.refresh, L("New mix")) { off({ nori_ios_mix_refresh(arg) }) { page.reload() } }
        case 4 where kind == NORI_PAGE_SMART: button(Iconoir.editPencil, Say.editPlaylist) { open(.smartEditor(arg)) }
        case 4: button(Iconoir.editPencil, Say.editPlaylist) { sheet(.editPlaylist(page.head)) }
        case 5: button(Iconoir.sparks, Say.instantMix) { nori_ios_play_artist_mix(arg) }
        case 6: button(Iconoir.refreshDouble, Say.sync, sync)
        case 7: button(Iconoir.shareIos, Say.share) { sheet(.share(Sharing(title: page.name, line: page.head["s"] as? String ?? "", cover: page.cover) { [name = page.name] in takeAction(nori_ios_page_share(kind, arg, name, $0, $1, $2)) })) }
        default: EmptyView()
        }
    }

    /// How much of the page's songs is here, the one arriving in parts.
    private var arriving: DownloadRing.Fill {
        let songs = page.sections.flatMap(\.items).filter { $0.kind == "song" }, marks = Downloads.shared.marks
        let here = songs.reduce(0.0) { sum, song in
            if song.download == 2 { return sum + 1 }
            guard song.download == 1, let mark = marks[song.key] else { return sum }
            return sum + (mark.phase == .downloading ? mark.share ?? 0 : mark.phase == .failed ? 0 : 1)
        }
        return here > 0 ? .share(here / Double(songs.count)) : .unknown
    }

    private func button(_ glyph: [GlyphPart], _ label: String, _ run: @escaping () -> Void) -> some View {
        GlyphButton(glyph: glyph, label: label, size: 22, side: 48, quiet: true, action: run)
    }

    private func saveM3u() {
        let (kind, arg) = (NORI_PAGE_PLAYLIST, page.arg)
        off({ takeAction(nori_ios_collection_menu(kind, arg)) }) { (r: Result<[String: Any], BridgeFailure>) in
            guard case .success(let d) = r, let text = d["m3u"] as? String else { return Nori.shared.say(Say.failed) }
            FilePicker.save(text, as: "playlist.m3u8")
        }
    }

    /// Syncs the imported playlist from its link, and offers the songs not found to choose.
    private func sync() {
        Nori.shared.say(Say.syncing)
        let list = page.list
        off({ takeAction(nori_ios_playlist_sync(list)) }) { (r: Result<[String: Any], BridgeFailure>) in
            switch r {
            case .success(let d) where d["kind"] as? String == "done":
                Nori.shared.say(Say.synced(added: d["added"] as? Int ?? 0, removed: d["removed"] as? Int ?? 0))
                page.reload()
                if (d["ask"] as? Int ?? 0) > 0 { open(.importReview("")) }
            case .success(let d): if d["kind"] as? String == "unreadable" { Nori.shared.say(L("Its link no longer shows this playlist")) }
            case .failure(let e): Nori.shared.say(Say.failure(e, during: Say.couldNotSync))
            }
        }
    }
}

/// Downloads started and removed; a removal only after a yes.
@MainActor enum Downloading {
    static func run(_ act: Int32, n: Int, _ work: @escaping (Int32) -> Result<Int, BridgeFailure>) {
        let go = {
            off({ work(act) }) { r in
                switch r {
                case .success(let count):
                    if act == 2 { Nori.shared.say(Say.downloadsRemoved(count)) }
                    Nori.shared.downloadsChanged()
                case .failure(let e): Nori.shared.say(Say.failure(e, during: Say.couldNotDownload))
                }
            }
        }
        guard act == 2 else { return go() }
        Nori.shared.question = Question(title: Say.removeDownloadsTitle(n), text: Say.removeDownloadsNote(n), yes: Say.remove, no: Say.cancel, destructive: true, accepted: go)
    }
}
