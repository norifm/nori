import SwiftUI

/// Words led by the cloud where the item is a provider's, not in the library yet.
struct ItemWords: View {
    let text: String
    let external: Bool
    let size: CGFloat
    var weight: UIFont.Weight = .regular
    /// The largest it grows with the system's text size.
    var most: CGFloat?

    var body: some View {
        HStack(spacing: 4) {
            if external { Glyph(Iconoir.cloudDownload, size + 1) }
            if let most { Text(text).type(size, weight, most: most) } else { Text(text).type(size, weight) }
        }
        .lineLimit(1)
        // A blank line only keeps its room: read out, it would leave a comma after the name.
        .accessibilityHidden(text.allSatisfy(\.isWhitespace))
    }
}

/// The mark of the source an item is from, on its cover's corner.
struct SourceMark: View {
    let mark: Item.Mark
    @Environment(\.look) private var look

    var body: some View {
        SwiftUI.Group {
            if mark.icon == .letter, !mark.letter.isEmpty { Text(mark.letter).font(.system(size: 9, weight: .bold)) } else { Glyph(Glyph.profile(mark.icon, group: false), 11) }
        }
        .foregroundStyle(look.text)
        .frame(width: 18, height: 18)
        .background(look.paper, in: Circle())
        .padding(3)
    }
}

/// One row of a list.
struct ItemRow: View {
    let item: Item
    /// An album's rows show the track number in place of a cover.
    var numbered = false
    var featured = false
    /// Whose the page is, so its own songs don't say it again.
    var artist: String?
    /// Another's playlist says whose it is, and a list of artists stands closer than other lists.
    var owned = false, listed = false
    var menu: (() -> Void)?
    /// The song playing under another id than the row's own.
    var playing = false
    /// Its name alone and an arrow, as a favorite's row stands.
    var plain = false
    /// Room before the dots for the grip that moves the row, laid over it: under the row's own touches a grip would wait for them.
    var gripped = false
    static let menuRoom: CGFloat = 32 + Space.gutter - 6
    @Environment(\.look) private var look

    private var current: Bool { playing || item.kind == "song" && Nori.shared.now.song?.key == item.key }
    private var bare: Bool { ["genre", "decade", "recent", "link", "more", "folder"].contains(item.kind) }

    /// A line that only opens a page: how many songs are on it, and an arrow.
    private var opens: Bool { ["genre", "decade", "folder"].contains(item.kind) }

    /// Songs stand plain; anything else has a hairline from where its words start.
    private var ruled: Bool { (item.kind != "song" || item.station) && !featured }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                lead
                VStack(alignment: .leading, spacing: 0) {
                    ItemWords(text: name, external: item.external && line.isEmpty, size: featured ? 18 : 16, weight: featured ? .semibold : .regular)
                        .foregroundStyle(current ? look.lit : item.kind == "more" ? look.soft : look.text)
                    if !line.isEmpty { ItemWords(text: line, external: item.external, size: 13).foregroundStyle(look.soft) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.trailing, 8)
                trail
                if opens || plain {
                    if item.count > 0, item.kind != "folder" { Text("\(item.count)").type(15, most: 21).foregroundStyle(look.soft).padding(.leading, 2) }
                    Glyph(Iconoir.navArrowRight, 19).foregroundStyle(look.soft.opacity(0.7)).padding(.leading, 6)
                }
            }
            .padding(.leading, Space.gutter)
            .padding(.trailing, menu == nil ? Space.gutter : Space.gutter - 6)
            .padding(.vertical, item.kind == "song" && !item.station ? 9 : listed ? 7 : 11)
            .frame(minHeight: featured ? 80 : numbered ? 56 : nil)
            if ruled { Hairline().padding(.leading, Space.gutter + (bare ? 0 : 60)).padding(.trailing, Space.gutter) }
        }
        .opacity(item.disabled ? 0.4 : 1)
        .contentShape(Rectangle())
    }

    @ViewBuilder private var lead: some View {
        if numbered {
            ZStack {
                if current { Playing(moving: Nori.shared.now.playing).foregroundStyle(look.lit).frame(width: 16, height: 16) } else {
                    Text(item.track > 0 ? "\(item.track)" : "").type(15, .regular, .digits, most: 20).foregroundStyle(look.soft)
                }
            }
            .frame(width: 26)
            .padding(.trailing, 14)
        } else if item.kind == "folder" {
            Glyph(Iconoir.folder, 20).foregroundStyle(look.soft).padding(.trailing, 12)
        } else if !bare {
            Cover(id: item.cover, side: featured ? 64 : plain || item.kind == "song" && !item.station ? 44 : 48, round: item.kind.lowercased().hasSuffix("artist"), mark: item.glyph)
                // A station that plays has its bars over its cover, as it has no number for them to stand in for.
                .overlay {
                    if item.station, current { Playing(moving: Nori.shared.now.playing).foregroundStyle(.white).frame(width: 18, height: 18).frame(width: 48, height: 48).background(.black.opacity(0.55), in: RoundedRectangle(cornerRadius: Radius.cover, style: .continuous)) }
                }
                .overlay(alignment: .bottomTrailing) { if let mark = item.mark { SourceMark(mark: mark) } }
                .opens(item, radius: item.kind.lowercased().hasSuffix("artist") ? (featured ? 32 : 24) : Radius.cover)
                .padding(.trailing, 12)
        }
    }

    @ViewBuilder private var trail: some View {
        if item.kind == "song" {
            if Nori.shared.isAsked(item) { Text(Say.asked).type(12, .medium).foregroundStyle(look.soft) } else {
                DownloadMark(item: item)
                if Nori.shared.rules.stars, Nori.shared.isFavorite(item) { Glyph(Iconoir.seal, 15).foregroundStyle(look.lit).padding(.leading, 8) }
            }
        }
        if gripped { Color.clear.frame(width: 40, height: 40) }
        if let menu { Button(action: menu) { Glyph(Iconoir.moreHoriz, 20).foregroundStyle(look.soft).frame(width: 32, height: 40).contentShape(Rectangle()) }.buttonStyle(Pressed()).accessibilityLabel(Say.more) }
    }

    private var name: String {
        switch item.kind {
        case "smart" where item.title.isEmpty: return Say.smart(item.count)
        case "link": return Say.link(item.title)
        case "more": return Say.more
        case "decade": return Say.decade(item.year)
        default: return item.title.isEmpty ? item.id : item.title
        }
    }

    private var line: String {
        if plain { return "" }
        switch item.kind {
        case "song" where item.station:
            // What is on, while it plays and says so.
            if current, let on = Nori.shared.now.song, on.title != item.title { return [on.title, on.subtitle].filter { !$0.isEmpty }.joined(separator: " · ") }
            return item.subtitle
        case "song" where item.line != nil: return (item.explicit ? "🅴 " : "") + (item.line ?? "")
        case "song":
            // No row has its time: a song's info says how long it is.
            return (item.explicit ? "🅴 " : "") + (item.subtitle.lowercased() == artist?.lowercased() ? "" : item.subtitle)
        case "artist", "downloadedArtist": return item.count > 0 ? Say.albums(item.count) : ""
        case "downloadedPlaylist": return item.counted ? Say.listCaption(item.count, item.seconds) : ""
        case "playlist":
            guard menu != nil else { return item.counted ? item.songs : item.subtitle }
            return [owned ? item.subtitle : "", item.songs, item.seconds > 0 ? Fmt.clock(ms: item.seconds * 1000) : ""].filter { !$0.isEmpty }.joined(separator: " · ")
        case "smart", "more", "genre", "decade": return ""
        default: return item.subtitle
        }
    }
}

/// The best answer to a search: raised paper its cover runs into, what it is, its name, its line and Play.
struct TopResult: View {
    let item: Item
    let open: () -> Void
    let play: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        HStack(alignment: .top, spacing: 0) {
            Cover(id: item.cover, side: 178, radius: 0, plate: false, fallsBack: true, mark: item.glyph)
                .mask(LinearGradient(stops: [.init(color: .black, location: 0.55), .init(color: .clear, location: 1)], startPoint: .leading, endPoint: .trailing))
            VStack(alignment: .leading, spacing: 0) {
                Text(kind.uppercased()).type(11.5, .semibold, most: 15).kerning(0.7).opacity(0.65)
                Text(item.title).type(21, .semibold, .title, most: 26, leading: 1.14).tracking(-0.3).lineLimit(2).padding(.top, 6)
                ItemWords(text: line, external: item.external, size: 13).opacity(0.7).padding(.top, 2)
                Spacer(minLength: 4)
                Button(action: play) {
                    HStack(spacing: 6) { Glyph(Iconoir.playSolid, 18); Text(Say.play).type(14, .semibold, most: 19) }
                        .foregroundStyle(look[.containerHigh]).padding(.horizontal, 14).frame(height: 38).background(look.text, in: Capsule())
                }
                .buttonStyle(Pressed())
            }
            .padding(.leading, 6).padding(.top, 16).padding(.trailing, 16).padding(.bottom, 14)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .foregroundStyle(look.text)
        .frame(height: 178)
        .background(look[.containerHigh])
        .clipShape(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
        .opens(item, radius: Radius.tile)
        .contentShape(Rectangle())
        .padding(.horizontal, Space.gutter)
        .accessibilityElement(children: .contain)
    }

    private var kind: String { [("album", L("Album")), ("artist", L("Artist")), ("playlist", L("Playlist"))].first { $0.0 == item.kind }?.1 ?? L("Song") }
    private var line: String {
        switch item.kind {
        case "artist": return item.count > 0 ? Say.albums(item.count) : ""
        case "playlist": return item.counted ? item.songs : item.subtitle
        default: return item.subtitle
        }
    }
}

/// The library's decades along a line, each with its tick.
struct Timeline: View {
    let decades: [Item]
    let tap: (Item) -> Void

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 0) {
                ForEach(Array(decades.enumerated()), id: \.offset) { i, item in
                    Button { tap(item) } label: { Color.clear }.buttonStyle(Stop(name: Say.decade(item.year), first: i == 0, last: i == decades.count - 1)).accessibilityLabel(Say.decade(item.year))
                }
            }
            .padding(.horizontal, Space.gutter)
        }
    }

    private struct Stop: ButtonStyle {
        let name: String, first: Bool, last: Bool
        @Environment(\.look) private var look

        func makeBody(configuration: Configuration) -> some View {
            let held = configuration.isPressed
            let gap: CGFloat = last ? 0 : 28
            Text(name).type(17, .semibold, .title, most: 26).tracking(-0.3).foregroundStyle(held ? look.lit : look.text).fixedSize()
                .padding(.top, 4).padding(.trailing, gap).padding(.bottom, 14)
                .overlay(alignment: .bottom) {
                    GeometryReader { bounds in
                        let center = (bounds.size.width - gap) / 2
                        ZStack {
                            look.line.frame(height: 0.5)
                                .padding(.leading, first ? center : 0)
                                .padding(.trailing, last ? center : 0)
                            (held ? look.lit : look.text.opacity(0.45)).frame(width: 1, height: 7)
                                .padding(.trailing, gap)
                        }
                    }
                    .frame(height: 7).padding(.bottom, 2.5)
                }
                .contentShape(Rectangle())
        }
    }
}

/// Four bars where the playing song's number would be: they move while the music does, never in step, and stand
/// as a shape while it is paused.
struct Playing: View {
    let moving: Bool
    /// On the player itself, not on a page it covers.
    var over = false
    private static let resting: [CGFloat] = [0.532, 0.856, 0.64, 0.748]

    var body: some View {
        let runs = moving && !Theme.shared.still && over == PlayerSheet.shared.stands
        // About twenty steps a second still read as moving with the music.
        TimelineView(.animation(minimumInterval: 1 / 20, paused: !runs)) { at in
            Canvas { c, size in
                let t = at.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 3600), w = size.width / 7
                for i in 0..<4 {
                    let level = runs ? 0.28 + 0.72 * (0.5 + 0.5 * sin(t * (5.1 + Double(i) * 1.3) + Double(i) * 1.7)) : Double(Self.resting[i])
                    let h = size.height * CGFloat(level)
                    c.fill(Path(roundedRect: CGRect(x: CGFloat(i) * w * 2, y: size.height - h, width: w, height: h), cornerRadius: w / 2), with: .foreground)
                }
            }
        }
        .accessibilityHidden(true)
    }
}

/// A thin bar, `share` of it filled.
struct Bar: View {
    let share: Double
    @Environment(\.look) private var look
    var body: some View {
        GeometryReader { g in
            Capsule().fill(look.veil(0.22)).overlay(alignment: .leading) { Capsule().fill(look.text).frame(width: g.size.width * min(1, max(0, share))) }
        }
        .frame(height: 3)
        .accessibilityHidden(true)
    }
}

/// A print on a shelf or in a grid: its cover, its name and a quiet line; a mix is a card of its own.
struct Card: View {
    let item: Item
    let side: CGFloat
    /// Under its artist's name: only its year is said.
    var dated = false
    /// On a shelf with prints of other kinds: an artist's name has one line as theirs do, so a shelf keeps its
    /// height as one scrolls in.
    var among = false
    @Environment(\.look) private var look

    var body: some View {
        if item.kind == "mix" { MixCard(item: item, width: side) } else {
            VStack(alignment: round ? .center : .leading, spacing: 0) {
                SwiftUI.Group {
                    // What has no picture of its own shows a few of what it holds.
                    if item.covers.count >= 4 { Collage(covers: item.covers, side: side).background(look.raised).clipShape(RoundedRectangle(cornerRadius: Radius.card, style: .continuous)) } else {
                        Cover(id: item.cover, side: side, radius: Radius.card, round: round, mark: item.glyph)
                    }
                }
                .overlay(alignment: .bottomTrailing) { if let mark = item.mark { SourceMark(mark: mark) } }
                .opens(item, radius: round ? side / 2 : Radius.card)
                .padding(.bottom, round ? 7 : 8)
                if round {
                    // Two lines, always: names that start alike are told apart by how they end.
                    Text(item.title).type(15, most: 24).foregroundStyle(look.text).multilineTextAlignment(.center).lineLimit(among ? 1 : 2, reservesSpace: true)
                } else { Text(item.title).type(14, .medium, most: 23).foregroundStyle(look.text).lineLimit(1) }
                ItemWords(text: line.isEmpty ? " " : line, external: item.external, size: round ? 13 : 12.5).foregroundStyle(look.soft)
            }
            .frame(width: side)
            .opacity(item.disabled ? 0.4 : 1)
            .accessibilityElement(children: .combine)
        }
    }

    private var round: Bool { item.kind == "artist" }
    private var line: String {
        if dated { return item.year > 0 ? "\(item.year)" : "" }
        switch item.kind {
        case "artist": return item.count > 0 ? Say.albums(item.count) : ""
        case "playlist": return item.counted ? item.songs : item.subtitle
        case "album" where item.subtitle.isEmpty: return item.year > 0 ? "\(item.year)" : ""
        default: return item.subtitle
        }
    }
}

/// A mix: its covers running into paper dyed with their color, its name low on it.
struct MixCard: View {
    let item: Item
    let width: CGFloat
    @State private var dyed: Look?

    private var seal: Bool { item.count == 0 }

    var body: some View {
        let look = dyed ?? Theme.shared.mixCard(item.id)
        ZStack(alignment: .bottomLeading) {
            look.paper
            VStack(spacing: 0) {
                ZStack {
                    if seal || item.covers.isEmpty { Glyph(seal ? Iconoir.seal : Iconoir.sparks, width * (seal ? 0.46 : 0.32)).foregroundStyle(seal ? look.lit : look.text) }
                    if !seal, !item.covers.isEmpty { Collage(covers: item.covers, side: width) }
                }
                .frame(width: width, height: width)
                .mask(LinearGradient(stops: [.init(color: .black, location: 0.52), .init(color: .black.opacity(0.84), location: 0.65), .init(color: .black.opacity(0.16), location: 0.87), .init(color: .clear, location: 1)], startPoint: .top, endPoint: .bottom))
                Spacer(minLength: 0)
            }
            Text(Say.mix(item.count)).type(18, .semibold, .title, most: 24, leading: 1.17).tracking(-0.3).foregroundStyle(look.text).lineLimit(2).minimumScaleFactor(0.8).padding(Space.row)
        }
        .frame(width: width, height: width + 30)
        .clipShape(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
        .opens(item, radius: Radius.tile)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Say.mix(item.count))
        .accessibilityAddTraits(.isButton)
        .task(id: "\(item.covers.first ?? "") \(Theme.shared.look.page)") {
            let found = seal ? nil : await Theme.shared.dyed(item.covers.first ?? "")
            withAnimation(Theme.shared.fade) { dyed = found }
        }
    }
}

extension View {
    /// The scroll target stays at its index. Only the two overlapping contents blend, so
    /// the page color doesn't show through halfway between two opaque covers.
    @ViewBuilder func homeSlot(_ item: Item, enabled: Bool) -> some View {
        if enabled && Theme.shared.moves {
            let identity = [item.kind, item.ref, item.key, item.cover, item.title, item.subtitle] + item.covers
            ZStack {
                self.compositingGroup()
                    .id(identity)
                    .transition(.opacity)
                    .blendMode(.plusLighter)
            }
            .compositingGroup()
            .animation(.linear(duration: 0.22), value: identity)
        } else {
            self
        }
    }
}

/// Songs as rows, three to a column, the columns scrolled sideways with the next one showing at the edge.
struct SongColumns: View {
    let songs: [Item]
    let width: CGFloat
    let play: (Item) -> Void
    let menu: (Item) -> Void
    @Environment(\.look) private var look

    var body: some View {
        let wide = min(420, width - Space.gutter * 2 - 50)
        let columns = stride(from: 0, to: songs.count, by: 3).map { Array(songs[$0..<min($0 + 3, songs.count)]) }
        ScrollView(.horizontal, showsIndicators: false) {
            LazyHStack(alignment: .top, spacing: 16) {
                ForEach(Array(columns.enumerated()), id: \.offset) { _, column in
                    VStack(spacing: 0) {
                        ForEach(Array(column.enumerated()), id: \.offset) { _, song in
                            HStack(spacing: 12) {
                                Cover(id: song.cover, side: 44).overlay(alignment: .bottomTrailing) { if let mark = song.mark { SourceMark(mark: mark) } }
                                VStack(alignment: .leading, spacing: 0) {
                                    ItemWords(text: song.title, external: song.external, size: 15, weight: .medium).foregroundStyle(look.text)
                                    Text(song.subtitle).type(13).foregroundStyle(look.soft).lineLimit(1)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                            }
                            .frame(minHeight: 52)
                            .accessibilityElement(children: .combine)
                            .held(tap: { play(song) }, hold: { menu(song) })
                        }
                    }
                    .frame(width: wide)
                }
            }
            .padding(.horizontal, Space.gutter)
            .scrollTargetLayout()
        }
        .scrollTargetBehavior(.viewAligned)
        // Sideways it runs on under the clear margins to the glass's edge.
        .scrollClipDisabled()
    }
}

/// Two rows of small tiles scrolled sideways: albums to go back to, or genres and decades by their covers.
struct Tiles: View {
    let home: Bool
    let items: [Item]
    let tap: (Item) -> Void
    let hold: (Item) -> (() -> Void)?

    private var browses: Bool { items.first.map { ["genre", "decade"].contains($0.kind) } ?? false }

    var body: some View {
        let height: CGFloat = browses ? 72 : 60, gap: CGFloat = browses ? 12 : 8, rows = browses && items.count < 2 ? 1 : 2
        ScrollView(.horizontal, showsIndicators: false) {
            LazyHGrid(rows: Array(repeating: GridItem(.fixed(height), spacing: gap), count: rows), spacing: gap) {
                ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                    SwiftUI.Group { if browses { GenreTile(item: item).frame(width: 170) } else { AlbumTile(item: item).frame(width: 220) } }
                        .homeSlot(item, enabled: home)
                        .held(tap: { tap(item) }, hold: hold(item))
                }
            }
            .padding(.horizontal, Space.gutter)
        }
        .scrollClipDisabled()
        .frame(height: height * CGFloat(rows) + gap * CGFloat(rows - 1))
    }
}

/// An album to go back to: its cover on a plate, its name and line beside it.
private struct AlbumTile: View {
    let item: Item
    @Environment(\.look) private var look

    var body: some View {
        HStack(spacing: 0) {
            Cover(id: item.cover, side: 44).overlay(alignment: .bottomTrailing) { if let mark = item.mark { SourceMark(mark: mark) } }.opens(item, radius: Radius.cover).padding(.leading, 8)
            VStack(alignment: .leading, spacing: 0) {
                Text(item.title).type(14, .medium, most: 18).foregroundStyle(look.text).lineLimit(1)
                ItemWords(text: item.subtitle, external: item.external, size: 12.5, most: 16).foregroundStyle(look.soft)
            }
            .padding(.horizontal, 12)
            Spacer(minLength: 0)
        }
        .frame(height: 60)
        .background(look.raised, in: RoundedRectangle(cornerRadius: Radius.cover + 8, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: Radius.cover + 8, style: .continuous).strokeBorder(look.line, lineWidth: 0.5))
        .accessibilityElement(children: .combine)
    }
}

/// A genre or a decade: its name on the surface, covers of its songs running into it at the end.
struct GenreTile: View {
    let item: Item
    @Environment(\.look) private var look

    var body: some View {
        ZStack(alignment: .leading) {
            HStack(spacing: 0) {
                Spacer(minLength: 0)
                SwiftUI.Group { if item.covers.count >= 4 { Collage(covers: item.covers, side: 72) } else { Cover(id: item.cover, side: 72, radius: 0, plate: !item.cover.isEmpty) } }
                    .mask(LinearGradient(stops: [.init(color: .clear, location: 0), .init(color: .black, location: 0.75)], startPoint: .leading, endPoint: .trailing))
            }
            VStack(alignment: .leading, spacing: 0) {
                Text(item.kind == "decade" ? Say.decade(item.year) : item.title).type(17, .semibold, .title, most: 22).tracking(-0.3).foregroundStyle(look.text).lineLimit(1)
                Text(Say.songs(item.count)).type(13, most: 17).foregroundStyle(look.soft).lineLimit(1)
            }
            .padding(.leading, 14)
            .padding(.trailing, 36)
        }
        .frame(height: 72)
        .background(look.raised)
        .clipShape(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous).strokeBorder(look.line, lineWidth: 0.5))
        .opens(item, radius: Radius.tile)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
    }
}
