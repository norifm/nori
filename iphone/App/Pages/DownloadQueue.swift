import SwiftUI

/// A thin ring that closes clockwise as a download arrives: its faint track alone while the song waits, a short
/// arc going round while nobody knows its size.
struct DownloadRing: View {
    enum Fill: Equatable { case waiting, unknown, share(Double) }
    let fill: Fill
    var side: CGFloat = 24
    @Environment(\.look) private var look

    var body: some View {
        let line = StrokeStyle(lineWidth: 1.5, lineCap: .round)
        ZStack {
            Circle().stroke(look.soft.opacity(0.3), lineWidth: 1.5)
            switch fill {
            case .waiting: EmptyView()
            case .share(let share): Circle().trim(from: 0, to: min(1, max(0, share))).stroke(look.text, style: line).rotationEffect(.degrees(-90)).animation(Theme.shared.moves ? .linear(duration: 0.5) : nil, value: share)
            case .unknown:
                TimelineView(.animation(paused: !Theme.shared.moves)) { at in
                    let turn = Theme.shared.moves ? at.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 1.6) / 1.6 : 0
                    Circle().trim(from: 0, to: 70 / 360).stroke(look.text, style: line).rotationEffect(.degrees(360 * turn - 90))
                }
            }
        }
        .padding(1)
        .frame(width: side, height: side)
    }
}

extension Downloads.Mark {
    var fill: DownloadRing.Fill { phase != .downloading ? .waiting : share.map { .share($0) } ?? .unknown }
}

/// Where a song row says how its download stands: a ring while it waits and arrives, a tick once it is here, a
/// quiet warning if it failed. It grows in and shrinks away.
struct DownloadMark: View {
    let item: Item
    @Environment(\.look) private var look

    private enum Glyphs { case none, ring(DownloadRing.Fill), failed, done }

    private var glyph: Glyphs {
        if item.download == 2 { return .done }
        if Downloads.shared.failures.contains(item.key) { return .failed }
        guard item.download == 1 else { return .none }
        guard let mark = Downloads.shared.marks[item.key] else { return .ring(.waiting) }
        return mark.phase == .done || mark.processing ? .done : .ring(mark.fill)
    }

    var body: some View {
        let grows = AnyTransition.scale(scale: 0.6).combined(with: .opacity)
        ZStack {
            switch glyph {
            case .none: EmptyView()
            case .ring(let fill): DownloadRing(fill: fill, side: 15).padding(.leading, 4).transition(grows).accessibilityLabel(L("Downloading"))
            case .failed: Glyph(Iconoir.warningCircle, 15).foregroundStyle(look.soft.opacity(0.85)).padding(.leading, 4).transition(grows).accessibilityLabel(L("Download failed"))
            case .done: Glyph(Iconoir.checkCircle, 15).foregroundStyle(look.soft).padding(.leading, 4).transition(grows).accessibilityLabel(L("Downloaded"))
            }
        }
        .animation(Theme.shared.motion, value: kind)
    }

    private var kind: Int { switch glyph { case .none: 0; case .ring: 1; case .failed: 2; case .done: 3 } }
}

/// A ring with a small square in it that stops the download.
struct StopRing: View {
    let fill: DownloadRing.Fill
    var stops = true
    var side: CGFloat = 40
    let stop: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        Button(action: stop) {
            DownloadRing(fill: fill).overlay { RoundedRectangle(cornerRadius: 1.5).fill(look.text).frame(width: 7, height: 7).opacity(stops ? 1 : 0).animation(Theme.shared.fade, value: stops) }
                .frame(width: side, height: max(side, 44)).contentShape(Rectangle())
        }
        .buttonStyle(Pressed())
        .disabled(!stops)
        .accessibilityLabel(L("Stop download"))
    }
}

/// How far what runs is: the seek bar's track and fill, gliding between reads.
struct WorkBar: View {
    let share: Double
    @Environment(\.look) private var look

    var body: some View {
        Capsule().fill(look.text.opacity(0.22)).frame(height: 4)
            .overlay(alignment: .leading) { GeometryReader { g in Capsule().fill(look.text).frame(width: g.size.width * share).animation(Theme.shared.moves ? .linear(duration: 0.9) : nil, value: share) } }
            .accessibilityHidden(true)
    }
}

/// Over the downloaded music while anything is unfinished: what runs and how far it is; a tap opens the queue.
struct WorkCard: View {
    let open: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        // "Detecting beats for 6 songs…" needs the whole line: the time left goes under it.
        let all = Downloads.shared, pace = all.head?.pace ?? "", below = all.head?.working == true
        Group {
            Button(action: open) {
                VStack(spacing: 10) {
                    HStack(spacing: 0) {
                        Glyph(Iconoir.dataTransferDown, 22).foregroundStyle(all.head == nil && all.waiting == 0 ? Color.wrong : look.text).padding(.trailing, Space.groupInset)
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(alignment: .lastTextBaseline, spacing: 10) {
                                Text(all.title).type(16, .semibold, most: 26).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                                if !below, !pace.isEmpty { Text(pace).type(13, most: 20).foregroundStyle(look.soft).monospacedDigit().lineLimit(1) }
                            }
                            if below, !pace.isEmpty { Text(pace).type(13, most: 20).foregroundStyle(look.soft).monospacedDigit() }
                            if all.head != nil, all.failed > 0 { Text(LF("%lld failed", all.failed)).type(13, most: 20).foregroundStyle(look.soft) }
                        }
                        Glyph(Iconoir.navArrowRight, 20).foregroundStyle(look.soft).padding(.leading, 6)
                    }
                    if let head = all.head { WorkBar(share: head.share) }
                }
                .foregroundStyle(look.text)
                .padding(.horizontal, Space.groupInset).padding(.vertical, 12)
                .contentShape(Rectangle())
            }
            .buttonStyle(Pressed())
        }
        .padding(.top, 6).padding(.bottom, 2)
        .accessibilityAddTraits(.updatesFrequently)
    }
}

/// What is downloading, waiting, failed and finished lately, with a way to stop or retry each.
struct DownloadQueuePage: View {
    @State private var page = PageModel(PageRef(kind: NORI_PAGE_DOWNLOADING))
    @State private var under: CGFloat = 0
    @Environment(\.look) private var look
    @Environment(\.dismiss) private var dismiss

    /// The rows of all sections in one list, a song's named by its key: one moving on slides to its new section.
    private enum Line: Identifiable {
        case title(Section, first: Bool), song(Item, section: String, last: Bool), more(Section, Int)
        var id: String { switch self { case .title(let s, _): "h-\(s.key)"; case .song(let i, _, _): i.key; case .more(let s, _): "more-\(s.key)" } }
    }

    private var lines: [Line] {
        page.sections.enumerated().flatMap { at, s -> [Line] in
            let more = s.raw["more"] as? Int ?? 0
            return [.title(s, first: at == 0)] + s.items.enumerated().map { .song($1, section: s.key, last: $0 == s.items.count - 1) } + (more > 0 ? [.more(s, more)] : [])
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            PushedTitle(L("Download queue"))
            if Downloads.shared.active { head.transition(.opacity) }
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    if page.answered, page.sections.isEmpty { empty }
                    ForEach(lines) { line($0).transition(.opacity) }
                }
                .padding(.bottom, Space.section)
            }
            .onScrollGeometryChange(for: CGFloat.self) { min(1, max(0, ($0.contentOffset.y + $0.contentInsets.top) / 64)) } action: { under = $1 }
            .overlay(alignment: .top) { LinearGradient(colors: [look.paper, look.paper.opacity(0)], startPoint: .top, endPoint: .bottom).frame(height: 18).opacity(under).allowsHitTesting(false) }
        }
        .background(look.paper.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
        .onAppear { page.reload() }
        .onChange(of: Nori.shared.changes.downloads) { page.reload() }
        .onChange(of: Nori.shared.changes.opened) { page.reload() }
        .onChange(of: Downloads.shared.turn) { page.reload() }
    }

    private var head: some View {
        let all = Downloads.shared, pace = all.head?.pace ?? "", below = all.head?.working == true
        return VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .lastTextBaseline, spacing: 12) {
                Text(all.title).type(16, .semibold, most: 26).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                if !below, !pace.isEmpty { Text(pace).type(14, most: 21).monospacedDigit().foregroundStyle(look.soft).lineLimit(1) }
            }
            if below, !pace.isEmpty { Text(pace).type(14, most: 21).monospacedDigit().foregroundStyle(look.soft).padding(.top, 2) }
            if let head = all.head {
                WorkBar(share: head.share).padding(.top, 10)
                if all.failed > 0 { Text(LF("%lld failed", all.failed)).type(13, most: 20).foregroundStyle(look.soft).padding(.top, 8) }
            }
            HStack(spacing: 8) {
                // Stopping is for songs still to arrive, not for the work on saved ones.
                if all.head?.working != true, all.waiting > 0 { plate(L("Stop all"), Iconoir.xmark) { all.stopAll() } }
                if all.failed > 0 { plate(L("Retry all"), Iconoir.refresh) { all.retryAll() } }
            }
            .padding(.top, 14)
        }
        .foregroundStyle(look.text)
        .padding(.horizontal, Space.gutter).padding(.top, 2).padding(.bottom, 16)
    }

    private func plate(_ words: String, _ glyph: [GlyphPart], _ run: @escaping () -> Void) -> some View {
        Button(action: run) {
            HStack(spacing: 7) { Glyph(glyph, 18); Text(words).type(15, .medium, most: 22).lineLimit(1) }
                .foregroundStyle(look.text).padding(.horizontal, 16).frame(minHeight: 44).background(look[.pillPlate], in: Capsule())
        }
        .buttonStyle(Pressed())
    }

    private var empty: some View {
        VStack(spacing: 0) {
            Glyph(Iconoir.dataTransferDown, 44).foregroundStyle(look.soft.opacity(0.5))
            Text(L("No downloads")).type(16, .semibold, most: 26).foregroundStyle(look.text).padding(.top, 14)
            Text(L("Songs you download show here while they arrive, and for a while after.")).type(14, most: 22).foregroundStyle(look.soft).multilineTextAlignment(.center).padding(.top, 6)
        }
        .frame(maxWidth: .infinity).padding(.horizontal, Space.gutter * 2).padding(.vertical, 96)
    }

    @ViewBuilder private func line(_ line: Line) -> some View {
        switch line {
        case .title(let s, let first):
            HStack {
                SectionTitle(text: name(s.key), first: first)
                if s.key == "finished" {
                    Button(L("Show all")) { dismiss() }.type(14, .semibold, most: 21).foregroundStyle(look.text).buttonStyle(Pressed()).padding(.trailing, Space.gutter).padding(.top, first ? 2 : Space.section - 10)
                }
            }
        case .more(_, let n): Text(LP("downloads_more", n, "%d more", "%d more")).type(13, most: 20).foregroundStyle(look.soft).padding(.leading, Space.gutter + 58).padding(.top, 6).padding(.bottom, 8)
        case .song(let item, let section, let last): row(item, section, last)
        }
    }

    private func name(_ key: String) -> String { key == "active" ? L("Downloading") : key == "queued" ? L("Waiting") : key == "failed" ? L("Failed") : L("Finished") }

    private func row(_ item: Item, _ section: String, _ last: Bool) -> some View {
        let mark = Downloads.shared.marks[item.key], list = page.list
        return VStack(spacing: 0) {
            HStack(spacing: 0) {
                Cover(id: item.cover, side: 46)
                VStack(alignment: .leading, spacing: 0) {
                    Text(item.title).type(16).foregroundStyle(look.text).lineLimit(1)
                    Text(second(item, section, mark)).type(13).monospacedDigit().foregroundStyle(look.soft).lineLimit(1).contentTransition(.opacity)
                }
                .frame(maxWidth: .infinity, alignment: .leading).padding(.leading, 12).padding(.trailing, 8)
                switch section {
                case "failed":
                    GlyphButton(glyph: Iconoir.refresh, label: L("Retry"), size: 20, side: 40) {
                        let retry = Ask.downloadsRetry(list: list, index: item.index)
                        off({ retry.send() }) { _ in page.reload() }
                    }
                    GlyphButton(glyph: Iconoir.xmark, label: Say.remove, size: 19, side: 40, quiet: true) { act(list, item, .stopDownload) }
                case "finished": Glyph(Iconoir.checkCircle, 15).foregroundStyle(look.soft).frame(width: 40, height: 44).accessibilityLabel(L("Downloaded"))
                default: StopRing(fill: mark?.processing == true ? .unknown : mark?.fill ?? .waiting, stops: mark?.processing != true) { act(list, item, .stopDownload) }
                }
            }
            .padding(.leading, Space.gutter).padding(.trailing, 6).padding(.vertical, 9)
            if !last { Hairline().padding(.leading, Space.gutter + 58).padding(.trailing, Space.gutter) }
        }
        .contentShape(Rectangle())
        .onTapGesture { if section == "finished", nori_ios_tap_song(list, Int32(item.index)) == 1 { Nori.shared.playerOpen = true } }
        .accessibilityElement(children: .contain)
    }

    /// What went wrong, what a saved song still waits for, how an arrival is doing, else the artist.
    private func second(_ item: Item, _ section: String, _ mark: Downloads.Mark?) -> String {
        if section == "failed" { return item.downloadFailure.map { Say.downloadFailure($0.kind, $0.detail) } ?? Say.couldNotDownload }
        guard section == "active", let mark else { return item.subtitle }
        switch mark.phase {
        case .lyrics: return L("Finding lyrics…")
        case .analysing: return L("Analyzing…")
        case .beats: return L("Detecting beats…")
        default: return [item.subtitle, mark.percent >= 0 ? LF("%lld%%", mark.percent) : "", Say.speed(mark.speed), Say.timeLeft(mark.left)].filter { !$0.isEmpty }.joined(separator: " · ")
        }
    }

    private func act(_ list: UInt64, _ item: Item, _ action: SongAction) {
        off({ nori_ios_song_act(list, Int32(item.index), action.rawValue, 0) }) { _ in page.reload() }
    }
}
