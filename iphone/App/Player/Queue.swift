import SwiftUI

/// The queue in the cover's place: what played above, the song playing, what plays next. Hold a row to move
/// it, swipe to remove, tap to play. The rows and what may move are the core's; a jam guest's is its host's.
struct QueuePanel: View {
    let sheet: (PageSheet) -> Void
    let push: (Route) -> Void
    var back: () -> Void = {}
    @State private var page = PageModel(PageRef(kind: NORI_PAGE_QUEUE))
    @State private var undo: Undo?
    @State private var opened = false
    @Environment(\.look) private var look

    private enum Taken { case song(String), cleared, previous(Int64) }
    private struct Undo { let words: String; let what: Taken; let id = UUID() }

    /// The rows of what has played, the song playing and what plays next, made once per answer: a long queue has too many to make
    /// each time something else of the panel changes.
    @MainActor private final class Lines {
        private var edition = -1
        private(set) var all: [RowLine] = []
        /// How many have played, and whether the row after them plays.
        private(set) var played = 0, playing = false
        /// Where what plays next starts.
        var upcoming: Int { played + (playing ? 1 : 0) }

        func of(_ page: PageModel) -> Lines {
            let sections = page.sections
            guard edition != page.edition else { return self }
            edition = page.edition
            let items = { (key: String) in sections.first { $0.key == key }?.items ?? [] }
            let (history, now) = (items("history"), items("now").prefix(1))
            all = RowLine.all(history + now + items("next"), own: true)
            (played, playing) = (history.count, !now.isEmpty)
            return self
        }
    }
    @State private var kept = Lines()
    private var lines: Lines { kept.of(page) }
    /// The row of the song playing, which the list scrolls to.
    private var currentRow: String? { let lines = lines; return lines.playing ? lines.all[safe: lines.played]?.id : nil }

    private func toCurrent(_ reader: ScrollViewProxy) { if let row = currentRow { reader.scrollTo(row, anchor: .top) } }

    private func part(_ key: String) -> [Item] { page.sections.first { $0.key == key }?.items ?? [] }

    var body: some View {
        let nori = Nori.shared, now = nori.now
        VStack(spacing: 0) {
            header
            modes
            ScrollViewReader { reader in
                List {
                    SwiftUI.Group {
                        if !part("history").isEmpty { caption(Say.history).padding(.top, 4).padding(.bottom, 6) }
                        songs
                        Color.clear.frame(height: 64).accessibilityHidden(true)
                    }
                    .listRowInsets(EdgeInsets(top: 0, leading: QueuePanel.side, bottom: 0, trailing: QueuePanel.side)).listRowSeparator(.hidden).listRowBackground(Color.clear)
                }
                .listStyle(.plain)
                .scrollContentBackground(.hidden)
                .contentMargins(.top, 20, for: .scrollContent)
                .environment(\.defaultMinListRowHeight, 0)
                .scrollIndicators(.hidden)
                .onScrollGeometryChange(for: CGFloat.self) { $0.contentOffset.y } action: { place.scrolled = $1; findWay() }
                .onScrollGeometryChange(for: Bool.self) { $0.contentOffset.y + $0.containerSize.height >= $0.contentSize.height + $0.contentInsets.bottom - 2 } action: { atEnd = $1 }
                // Where the listener left the list is decided as their scroll ends, not as the song changes.
                .onScrollPhaseChange { was, now in
                    if now == .interacting { dragged = true }
                    if now == .idle, dragged { (dragged, rests) = (false, abs(place.scrolled - home) < 28 || atEnd) }
                }
                .onChange(of: page.sections.count, initial: true) {
                    guard !opened, !part("now").isEmpty else { return }
                    opened = true
                    // The song playing first, what has played above it. A list takes a place only once its rows are laid out.
                    Task {
                        for _ in 0..<30 {
                            toCurrent(reader)
                            try? await Task.sleep(for: .milliseconds(16))
                            if part("history").isEmpty || place.scrolled > 0 { break }
                        }
                    }
                }
                .onChange(of: home) { findWay() }
                // The list goes with the song only while it rests on the one playing; scrolled elsewhere it stays.
                .onChange(of: now.song?.key) { _, key in
                    let asked = tapped == key || PlayerSheet.shared.shown == false
                    tapped = nil
                    guard asked || rests, !dragged else { return }
                    rests = true
                    withAnimation(Theme.shared.motion) { toCurrent(reader) }
                }
                // The song moves on before the rows are read again; the list follows once its row is the one playing.
                .onChange(of: currentRow) { was, row in
                    guard was != nil, row != nil, rests, !dragged else { return }
                    withAnimation(Theme.shared.motion) { toCurrent(reader) }
                }
                .onChange(of: returns) { rests = true; withAnimation(Theme.shared.motion) { toCurrent(reader) } }
            }
            .mask {
                VStack(spacing: 0) {
                    LinearGradient(colors: [.clear, .black], startPoint: .top, endPoint: .bottom).frame(height: 20)
                    Color.black
                    LinearGradient(colors: [.black, .clear], startPoint: .top, endPoint: .bottom).frame(height: 64)
                }
            }
            // The fade and the list must both reach the edge of the panel.
            .padding(.horizontal, -QueuePanel.side)
        }
        .overlay(alignment: .bottom) { undoBar }
        .onAppear { page.reload() }
        .onChange(of: "\(now.index) \(now.length) \(now.shuffle) \(now.repeatMode) \(now.modes) \(now.song?.key ?? "")") { changed() }
        // Dismiss and Undo only hide and show the existing header. A swap can change every other
        // row while leaving the playing song and length unchanged.
        .onChange(of: now.previousQueue) { _, id in
            if id != 0, id != offerID { changed() }
        }
        .onChange(of: nori.changes) { changed() }
        .onChange(of: PlayerSheet.shared.shown) { _, shown in if shown, stale { changed() } }
    }

    /// The queue changed while the player was put away: read once it shows again.
    @State private var stale = false

    private func changed() {
        stale = !PlayerSheet.shared.shown
        if !stale { page.reload() }
    }

    /// How far the list is scrolled. Not a state: each step of a scroll would draw the whole panel again.
    private final class Place { var scrolled: CGFloat = 0 }
    @State private var place = Place()
    /// Which way the song playing is, while it is out of sight.
    private enum Way { case up, down }
    @State private var way: Way?

    private func findWay() {
        let away = place.scrolled - home, to: Way? = away > 56 ? .up : away < -400 ? .down : nil
        if way != to { way = to }
    }

    @State private var atEnd = false
    /// A finger moved the list since it last rested, and whether it rests on the song playing.
    @State private var dragged = false
    @State private var rests = true
    @State private var tapped: String?
    /// How far up the song playing stands: its history over it, a row and a caption high.
    private var home: CGFloat { CGFloat(part("history").count) * 56 + (part("history").isEmpty ? 0 : 26) }
    @State private var returns = 0

    private var remaining: String? { Say.queueNext(page.head["nextSongs"] as? Int ?? 0, seconds: page.head["nextSeconds"] as? Int ?? 0) }

    /// What the queue is and where it goes on from; the way back to the song playing, and what the whole of it takes.
    private var header: some View {
        let offers = page.head["offers"] as? [String] ?? []
        let about = (page.head["from"] as? String).map(Say.queueFrom) ?? remaining ?? ""
        return HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 0) {
                Text(Say.queue).type(16, .semibold, most: 24).tracking(-0.2).accessibilityAddTraits(.isHeader)
                if !about.isEmpty { Text(about).type(13, most: 19).foregroundStyle(look.soft).lineLimit(1) }
            }
            .padding(.top, 4)
            .padding(.bottom, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
            if !part("now").isEmpty, let way {
                GlyphButton(glyph: way == .up ? Iconoir.arrowUp : Iconoir.arrowDown, label: L("Show current song"), size: 18, lit: true) { returns += 1 }.transition(.opacity)
            }
            if offers.contains("Clear") { Button(Say.clear, action: clear).type(14, .semibold, most: 20).foregroundStyle(look.soft).buttonStyle(Pressed()).padding(.leading, 12).frame(minHeight: 44) }
            if offers.contains("AddToPlaylist") {
                GlyphButton(glyph: Iconoir.plusCircle, label: Say.addToPlaylist, size: 19, quiet: true) {
                    off({ nori_ios_keep_queue() }) { list in if list != 0 { sheet(.playlists(list: list, index: -1)) } }
                }
                .endsAtEdge(19, beyond: 1.25, room: queueColumn)
            }
        }
        .animation(Theme.shared.fade, value: way != nil)
    }

    /// How the queue plays on: autoplay and AutoMix, each a tap from its choices, lit while on; then Shuffle and Repeat.
    private var modes: some View {
        let settings = (page.head["settings"] as? [[String: Any]] ?? []).sorted { a, _ in a["name"] as? String != "autoMix" }, now = Nori.shared.now
        return HStack(spacing: 4) {
            ForEach(settings.indices, id: \.self) { i in
                let s = settings[i], name = s["name"] as? String ?? "", value = s["value"] as? String ?? "", on = s["on"] as? Bool ?? false
                let options = s["options"] as? [String] ?? []
                Menu {
                    ForEach(options, id: \.self) { o in
                        Button { choose(name, o) } label: { if o == value { Label(SettingWords.option(name, o, in: options), systemImage: "checkmark") } else { Text(SettingWords.option(name, o, in: options)) } }
                    }
                } label: {
                    HStack(spacing: 6) {
                        Glyph(name == "autoFill" ? Iconoir.sparks : Iconoir.sineWave, 19)
                        Text(name == "autoFill" ? SettingWords.section("Autoplay") : SettingWords.title(name)).type(13, .semibold, most: 18).lineLimit(1)
                    }
                    .foregroundStyle(on ? look.lit : look.soft)
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .accessibilityLabel("\(SettingWords.title(name)): \(SettingWords.option(name, value, in: options))")
            }
            if settings.isEmpty { Spacer() }
            if !now.jam || Nori.shared.jam?.reorders == true {
                HStack(spacing: 0) {
                    GlyphButton(glyph: Iconoir.shuffle, label: Say.shuffle, size: now.shuffle ? 22 : 19, lit: now.shuffle, quiet: true) { nori_ios_shuffle(now.shuffle ? 0 : 1); Nori.shared.refresh() }
                        .endsAtEdge(now.shuffle ? 22 : 19, beyond: 1.25, room: 34)
                    GlyphButton(glyph: now.repeatMode == 1 ? Iconoir.repeatOnce : Iconoir.repeat, label: L("Repeat"), size: now.repeatMode != 0 ? 22 : 19, lit: now.repeatMode != 0, quiet: true) { nori_ios_cycle_repeat(); Nori.shared.refresh() }
                        .endsAtEdge(now.repeatMode != 0 ? 22 : 19, beyond: 2.25, room: queueColumn)
                }
            }
        }
        .padding(.bottom, 2)
    }

    private var offerID: Int64? {
        ((page.head["previous"] as? [String: Any])?["id"] as? NSNumber)?.int64Value
    }

    /// The queue played before this one, offered back after a tap in the library replaced it: Home's Continue card at a
    /// row's height, over the song playing. Its plate reaches past the rows, so its covers and its × stand under theirs.
    /// A swipe either way or the × lets it go.
    @ViewBuilder private var previous: some View {
        if let kept = page.head["previous"] as? [String: Any], let id = offerID, id == Nori.shared.now.previousQueue, let songs = kept["songs"] as? Int {
            let covers = (kept["covers"] as? [[String: Any]] ?? []).compactMap { $0["cover_art"] as? String }
            let away = RowSwipe(glyph: Iconoir.xmark, words: Say.close) { dismiss(id) }
            HStack(spacing: 0) {
                CoverPile(covers: covers, side: 44)
                VStack(alignment: .leading, spacing: 0) {
                    caption(Say.previousQueue).lineLimit(1)
                    Text(Say.songs(songs)).type(16, most: 23).foregroundStyle(look.text).lineLimit(1)
                }
                .padding(.horizontal, 12)
                .frame(maxWidth: .infinity, alignment: .leading)
                Button { undo = nil; nori_ios_restore_queue(id) } label: {
                    Text(Say.restoreQueue).type(14, .semibold, most: 20).foregroundStyle(look.text).padding(.horizontal, 12).frame(minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(Pressed())
                Button { dismiss(id) } label: { Glyph(Iconoir.xmark, 19).foregroundStyle(look.soft).frame(width: 38, height: 38).contentShape(Rectangle()) }
                    .buttonStyle(Pressed()).accessibilityLabel(Say.close).endsAtEdge(19, beyond: 6, button: 38, room: 24)
            }
            .padding(.horizontal, Space.groupInset).padding(.vertical, Space.tight)
            .background(look.raised, in: RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
            .padding(.horizontal, QueuePanel.side - Space.groupInset)
            .modifier(RowSwipes(right: away, left: away, gone: true, plain: true))
            .padding(.horizontal, -QueuePanel.side)
            .padding(.top, 2).padding(.bottom, 6)
            .id(id)
            .transition(.opacity)
        }
    }

    static let side: CGFloat = 26

    private func dismiss(_ id: Int64) {
        nori_ios_dismiss_queue(id, 0)
        withAnimation(Theme.shared.motion) { Nori.shared.refresh() }
        offer(Say.queueRemoved(Say.previousQueue), .previous(id))
    }

    /// Autoplay or AutoMix, on the device playing the queue.
    private func choose(_ name: String, _ option: String) {
        nori_ios_queue_setting(name, option)
        if Nori.shared.now.device == nil { Nori.shared.settingsChanged() } else { Nori.shared.refresh() }
        page.reload()
    }

    private func caption(_ words: String) -> some View {
        Text(words.uppercased()).type(11, .semibold, most: 16).kerning(0.5).foregroundStyle(look.soft).frame(maxWidth: .infinity, alignment: .leading).accessibilityAddTraits(.isHeader)
    }

    /// A song of the queue: the one playing has its cover darkened under its bars.
    private func row(_ item: Item, current: Bool = false, take: (() -> Void)? = nil) -> some View {
        // The rows and what plays are read apart: after an edit the song playing has a new index in one of them first.
        let plays = item.key == Nori.shared.now.song?.key && (current || item.index == Nori.shared.now.index)
        return HStack(spacing: 0) {
            Cover(id: item.cover, side: 44)
                .overlay { if plays { ZStack { RoundedRectangle(cornerRadius: Radius.cover, style: .continuous).fill(.black.opacity(0.4)); Playing(moving: Nori.shared.now.playing, over: true).foregroundStyle(.white).frame(width: 16, height: 16) } } }
                .overlay(alignment: .bottomTrailing) { if let mark = item.mark { SourceMark(mark: mark) } }
            VStack(alignment: .leading, spacing: 0) {
                Text(Say.title(item.title)).type(16, most: 23).foregroundStyle(plays ? look.lit : look.text).lineLimit(1)
                HStack(spacing: 0) {
                    // Added by hand: plays before the rest of the queue carries on. A jam guest's song says who.
                    if !item.by.isEmpty { AddedBy(name: item.by).padding(.trailing, 6) } else if item.hand { Glyph(Iconoir.playlist, 14).padding(.trailing, 4).accessibilityLabel(L("Added by you")) }
                    if Nori.shared.jam?.unplayable.contains(item.id) == true { Text(L("Skipped here") + " · ").fixedSize() }
                    Text(item.subtitle)
                }
                .type(13, most: 19).foregroundStyle(look.soft).lineLimit(1)
            }
            .padding(.horizontal, 12)
            .frame(maxWidth: .infinity, alignment: .leading)
            if let take { Button(action: take) { Glyph(Iconoir.xmark, 19).foregroundStyle(look.soft).frame(width: 38, height: 38).contentShape(Rectangle()) }.buttonStyle(Pressed()).accessibilityLabel(Say.remove).endsAtEdge(19, beyond: 6, button: 38, room: 24) } else if plays, !now.jam { Color.clear.frame(width: 24, height: 38) }
        }
        .padding(.vertical, 6)
        .contentShape(Rectangle())
    }

    /// A jam guest's queue is the host's to change; anywhere else all but the song playing can go.
    private func takes(_ item: Item) -> Bool { !now.jam && !(page.head["kept"] as? [Int] ?? []).contains(item.index) }

    /// The song playing, with its card over it and the caption of what plays next under it.
    private func current(_ item: Item) -> some View {
        VStack(spacing: 0) {
            // Clear of the list's fade once it rests at the top.
            VStack(spacing: 0) {
                if !now.jam { previous }
                row(item, current: true).held(tap: back)
            }
            .padding(.top, part("history").isEmpty ? 0 : 14)
            if !part("next").isEmpty {
                HStack(spacing: 8) {
                    caption(Say.upNext)
                    if page.head["from"] is String, let remaining { Text(remaining).type(11, .semibold, .digits, most: 15).foregroundStyle(look.soft).lineLimit(1) }
                }
                .padding(.top, 14).padding(.bottom, 6)
            }
        }
    }

    /// One run of rows, so that a song already played can be held and moved back among those to come.
    @ViewBuilder private var songs: some View {
        let lines = lines, moves = page.head["reorderable"] as? Bool ?? false
        ForEach(lines.all) { line in
            let item = line.item, playing = lines.playing && line.at == lines.played
            SwiftUI.Group {
                if playing { current(item) } else {
                    row(item, take: takes(item) ? { remove(item) } : nil).opacity(line.at < lines.played ? 0.45 : 1).held(tap: { play(item) }, hold: nil)
                        .modifier(RowSwipes(right: nil, left: takes(item) ? RowSwipe(glyph: Iconoir.minusCircle, words: Say.remove) { remove(item) } : nil, gone: true, reveal: true, inset: 12))
                }
            }
            .deleteDisabled(true)
            .moveDisabled(playing)
        }
        .onMove(perform: moves ? { from, to in if let source = from.first { move(source, to > source ? to - 1 : to) } } : nil)
    }

    /// Row `source` let go at `to`: among those to come. One already played takes the place of the song playing, which
    /// is right after it once that moved up a row, or a later one; let go sooner, it stays where it was.
    private func move(_ source: Int, _ to: Int) {
        let lines = lines, played = lines.playing && source < lines.played
        let at = played ? to : max(to, lines.upcoming)
        guard at != source, !played || at >= lines.played, let dragged = lines.all[safe: source]?.item, let target = lines.all[safe: at]?.item else { return }
        // Where it was let go at once: a row waiting for the page would go back first.
        if played { page.shift("history", from: source, into: "next", at: at - lines.played) } else { page.shift("next", from: source - lines.upcoming, to: at - lines.upcoming) }
        nori_ios_move(Int32(dragged.index), Int32(target.index))
        Nori.shared.refresh()
        page.reload()
    }

    private var now: Now { Nori.shared.now }

    /// A song tapped is followed to the top wherever the list was: the tap asked for it.
    private func play(_ item: Item) {
        guard !now.jam || Nori.shared.jam?.skip != 0 else { return }
        tapped = item.key
        nori_ios_play_at(Int32(item.index), 0)
    }

    private func remove(_ item: Item) {
        nori_ios_remove(Int32(item.index))
        page.reload()
        offer(Say.queueRemoved(item.title), .song(item.key))
    }

    private func clear() {
        let n = part("next").count
        nori_ios_clear_upcoming()
        page.reload()
        offer(Say.queueCleared(n), .cleared)
    }

    private func offer(_ words: String, _ what: Taken) {
        let made = Undo(words: words, what: what)
        withAnimation(Theme.shared.motion) { undo = made }
        Task {
            try? await Task.sleep(for: .milliseconds(Int(nori_ios_undo_ms())))
            if undo?.id == made.id { withAnimation(Theme.shared.motion) { undo = nil } }
        }
    }

    @ViewBuilder private var undoBar: some View {
        if let undo {
            MessagePill(words: undo.words, action: L("Undo")) {
                switch undo.what {
                case .song(let key): nori_ios_put_back(key)
                case .cleared: nori_ios_put_back_cleared()
                case .previous(let id): nori_ios_dismiss_queue(id, 1)
                }
                withAnimation(Theme.shared.fadeOut) { self.undo = nil }
                if case .previous = undo.what { Nori.shared.refresh() } else { page.reload() }
            }
            .frame(maxWidth: 320)
            .padding(.bottom, 10)
            .transition(.opacity.combined(with: .offset(y: Theme.shared.moves ? 12 : 0)))
        }
    }
}

/// The queue's last column, + over repeat. Clear and shuffle end where it starts, one over the other too.
private let queueColumn: CGFloat = 44

private extension View {
    /// The queue's right edge is one line: +, repeat and every × end their drawing on it, whatever the size of the
    /// `glyph` or of the `button` around it. `beyond`: how many of the glyph's 24 units are empty right of its drawing.
    /// The button takes `room` of its row and reaches past the edge with the rest.
    func endsAtEdge(_ glyph: CGFloat, beyond: CGFloat, button: CGFloat = 44, room: CGFloat) -> some View {
        frame(width: room, alignment: .trailing).offset(x: (button - glyph) / 2 + glyph * beyond / 24)
    }
}

/// Up to three covers as a pile in a cover's place, the first in front, each edged with the plate it lies on.
private struct CoverPile: View {
    let covers: [String]
    let side: CGFloat
    @Environment(\.look) private var look

    var body: some View {
        if covers.count < 2 { Cover(id: covers.first ?? "", side: side) } else {
            let one = side * 0.73
            ZStack(alignment: .bottomLeading) {
                ForEach(covers.indices.reversed(), id: \.self) { i in
                    let step = (side - one) * CGFloat(i) / CGFloat(covers.count - 1)
                    Cover(id: covers[i], side: one, radius: Radius.cover * 0.73)
                        .background { RoundedRectangle(cornerRadius: Radius.cover * 0.73 + 1.5, style: .continuous).fill(look.raised).padding(-1.5) }
                        .offset(x: step, y: -step)
                }
            }
            .frame(width: side, height: side, alignment: .bottomLeading)
            .accessibilityHidden(true)
        }
    }
}
