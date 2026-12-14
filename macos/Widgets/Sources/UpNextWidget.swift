import AppIntents
import SwiftUI
import WidgetKit

struct UpNextEntry: TimelineEntry {
    let date: Date
    let snapshot: WidgetSnapshot
}

struct UpNextProvider: TimelineProvider {
    func placeholder(in context: Context) -> UpNextEntry {
        UpNextEntry(date: Date(), snapshot: WidgetStore.placeholderSnapshot())
    }

    func getSnapshot(in context: Context, completion: @escaping (UpNextEntry) -> Void) {
        completion(UpNextEntry(date: Date(), snapshot: WidgetStore.loadSnapshot() ?? WidgetStore.placeholderSnapshot()))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<UpNextEntry>) -> Void) {
        let entry = UpNextEntry(date: Date(), snapshot: WidgetStore.loadSnapshot() ?? WidgetStore.placeholderSnapshot())
        completion(Timeline(entries: [entry], policy: .never))
    }
}

struct NoriUpNextWidget: Widget {
    let kind = WidgetKind.upNext

    var body: some WidgetConfiguration {
        StaticConfiguration(kind: kind, provider: UpNextProvider()) { entry in
            UpNextWidgetView(snapshot: entry.snapshot)
        }
        .configurationDisplayName("Queue")
        .description("See upcoming songs and jump to a track.")
        .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
        .contentMarginsDisabled()
    }
}

struct UpNextWidgetView: View {
    let snapshot: WidgetSnapshot
    var overrideFamily: WidgetFamily? = nil

    @Environment(\.widgetFamily) private var envFamily
    @Environment(\.widgetRenderingMode) private var renderingMode
    @Environment(\.showsWidgetContainerBackground) private var showsBackground

    private var family: WidgetFamily { overrideFamily ?? envFamily }

    private var appearance: NoriAppearance {
        NoriAppearance(
            look: snapshot.theme,
            renderingMode: renderingMode,
            showsBackground: showsBackground
        )
    }

    var body: some View {
        let app = appearance
        Group {
            if snapshot.nowPlaying == nil && snapshot.queue.upcoming.isEmpty {
                emptyQueue(app: app)
            } else {
                switch family {
                case .systemSmall:
                    smallQueue(app: app)
                case .systemLarge:
                    largeQueue(app: app)
                default:
                    mediumQueue(app: app)
                }
            }
        }
        .containerBackground(for: .widget) {
            app.containerBackdrop
        }
    }

    // MARK: - Small

    private func smallQueue(app: NoriAppearance) -> some View {
        VStack(alignment: .leading, spacing: WidgetSpacing.gap) {
            if let np = snapshot.nowPlaying {
                HStack(spacing: 8) {
                    Button(intent: OpenNoriRouteIntent(route: "queue")) {
                        VStack(alignment: .leading, spacing: 1) {
                            Text(np.title)
                                .font(NoriFonts.display(13, weight: .semibold))
                                .foregroundStyle(app.primaryInk)
                                .lineLimit(1)
                            Text(np.artist)
                                .font(NoriFonts.body(11, weight: .medium))
                                .foregroundStyle(app.secondaryInk)
                                .lineLimit(1)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(.plain)

                    miniPlayButton(playing: np.playing && snapshot.appRunning, app: app, size: 24)
                }
            }

            Rectangle()
                .fill(app.hairline)
                .frame(height: 0.75)

            if snapshot.queue.upcoming.isEmpty {
                Spacer(minLength: 0)
                Text("End of queue")
                    .font(NoriFonts.body(11))
                    .foregroundStyle(app.secondaryInk)
                Spacer(minLength: 0)
            } else {
                queueList(rows: Array(snapshot.queue.upcoming.prefix(2)), app: app, coverSize: 32, showDuration: false)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .padding(WidgetSpacing.inset)
    }

    // MARK: - Medium

    private func mediumQueue(app: NoriAppearance) -> some View {
        HStack(spacing: 14) {
            VStack(alignment: .leading, spacing: 6) {
                if let np = snapshot.nowPlaying {
                    Button(intent: OpenNoriRouteIntent(route: "player")) {
                        NoriCoverView(
                            image: WidgetStore.loadCover(np.coverFile, maxPixelSize: 220),
                            appearance: app,
                            cornerRadius: 10
                        )
                        .frame(width: 64, height: 64)
                    }
                    .buttonStyle(.plain)

                    VStack(alignment: .leading, spacing: 1.5) {
                        Text(np.title)
                            .font(NoriFonts.display(12, weight: .semibold))
                            .foregroundStyle(app.primaryInk)
                            .lineLimit(1)
                        Text(np.artist)
                            .font(NoriFonts.body(11, weight: .medium))
                            .foregroundStyle(app.secondaryInk)
                            .lineLimit(1)
                    }

                    HStack(spacing: 10) {
                        miniPlayButton(playing: np.playing && snapshot.appRunning, app: app, size: 26)
                        Button(intent: NextTrackIntent()) {
                            Image(systemName: "forward.fill")
                                .font(.system(size: 11.5, weight: .semibold))
                                .foregroundStyle(app.primaryInk)
                                .frame(width: 24, height: 24)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
            .frame(width: 120, alignment: .leading)

            Rectangle()
                .fill(app.hairline)
                .frame(width: 0.75)

            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 6) {
                    Button(intent: OpenNoriRouteIntent(route: "queue")) {
                        Text("Up Next")
                            .font(NoriFonts.body(13, weight: .semibold))
                            .foregroundStyle(app.secondaryInk)
                    }
                    .buttonStyle(.plain)
                    Spacer()
                    queueModeBadges(app: app)
                }

                if snapshot.queue.upcoming.isEmpty {
                    Spacer(minLength: 0)
                    Text("No upcoming tracks")
                        .font(NoriFonts.body(11.5))
                        .foregroundStyle(app.secondaryInk)
                    Spacer(minLength: 0)
                } else {
                    GeometryReader { bounds in
                        let size = min(34, (bounds.size.height - 2 * WidgetSpacing.compact) / 3)
                        queueList(rows: Array(snapshot.queue.upcoming.prefix(3)), app: app, coverSize: size, showDuration: false)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .padding(WidgetSpacing.inset)
    }

    // MARK: - Large

    private func largeQueue(app: NoriAppearance) -> some View {
        VStack(alignment: .leading, spacing: WidgetSpacing.gap) {
            if let np = snapshot.nowPlaying {
                HStack(spacing: 12) {
                    Button(intent: OpenNoriRouteIntent(route: "player")) {
                        NoriCoverView(
                            image: WidgetStore.loadCover(np.coverFile, maxPixelSize: 180),
                            appearance: app,
                            cornerRadius: 9
                        )
                        .frame(width: 52, height: 52)
                    }
                    .buttonStyle(.plain)

                    Button(intent: OpenNoriRouteIntent(route: "queue")) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(np.title)
                                .font(NoriFonts.display(17, weight: .semibold))
                                .foregroundStyle(app.primaryInk)
                                .lineLimit(1)
                            Text(np.artist)
                                .font(NoriFonts.body(11.5, weight: .medium))
                                .foregroundStyle(app.secondaryInk)
                                .lineLimit(1)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(.plain)

                    miniPlayButton(playing: np.playing && snapshot.appRunning, app: app, size: 32)
                }
            }

            Rectangle()
                .fill(app.hairline)
                .frame(height: 0.75)

            HStack(spacing: 6) {
                Button(intent: OpenNoriRouteIntent(route: "queue")) {
                    Text(snapshot.queue.from.map { "Up Next · \($0)" } ?? "Up Next")
                        .font(NoriFonts.body(13, weight: .semibold))
                        .foregroundStyle(app.secondaryInk)
                        .lineLimit(1)
                }
                .buttonStyle(.plain)
                Spacer()
                queueModeBadges(app: app)
            }

            if snapshot.queue.upcoming.isEmpty {
                Spacer(minLength: 0)
                Text("Queue complete. Open nori to pick what plays next.")
                    .font(NoriFonts.body(12))
                    .foregroundStyle(app.secondaryInk)
                Spacer(minLength: 0)
            } else {
                GeometryReader { bounds in
                    let size = min(42, (bounds.size.height - 4 * 10) / 5)
                    queueList(rows: Array(snapshot.queue.upcoming.prefix(5)), app: app, coverSize: size, showDuration: true)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .padding(WidgetSpacing.inset)
    }

    // MARK: - Queue

    private func queueList(rows: [QueueRowSnapshot], app: NoriAppearance, coverSize: CGFloat, showDuration: Bool) -> some View {
        VStack(alignment: .leading, spacing: showDuration ? 10 : WidgetSpacing.compact) {
            ForEach(Array(rows.enumerated()), id: \.element.id) { offset, row in
                Button(intent: JumpToQueueEntryIntent(revision: snapshot.queue.revision, index: row.index)) {
                    HStack(spacing: 8) {
                        NoriCoverView(
                            image: WidgetStore.loadCover(row.coverFile, maxPixelSize: 100),
                            appearance: app,
                            cornerRadius: 5.5
                        )
                        .frame(width: coverSize, height: coverSize)

                        VStack(alignment: .leading, spacing: 1) {
                            Text(row.title)
                                .font(NoriFonts.body(showDuration ? 13 : 11.5, weight: offset == 0 ? .semibold : .medium))
                                .minimumScaleFactor(0.9)
                                .foregroundStyle(app.primaryInk)
                                .lineLimit(1)
                            Text(row.artist)
                                .font(NoriFonts.body(showDuration ? 11 : 10, weight: .regular))
                                .foregroundStyle(app.secondaryInk)
                                .lineLimit(1)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)

                        if showDuration && row.durationMs > 0 {
                            Text(NoriTime.track(row.durationMs))
                                .font(NoriFonts.digits(11.5, weight: .regular))
                                .foregroundStyle(app.secondaryInk)
                        }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
    }

    @ViewBuilder
    private func queueModeBadges(app: NoriAppearance) -> some View {
        HStack(spacing: 5) {
            if snapshot.queue.shuffle {
                Image(systemName: "shuffle")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(app.accentInk)
                    .widgetAccentable(true)
            }
            if snapshot.queue.repeatMode != "off" {
                Image(systemName: snapshot.queue.repeatMode == "one" ? "repeat.1" : "repeat")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(app.accentInk)
                    .widgetAccentable(true)
            }
        }
    }

    private func miniPlayButton(playing: Bool, app: NoriAppearance, size: CGFloat) -> some View {
        Button(intent: TogglePlaybackIntent()) {
            ZStack {
                Circle()
                    .fill(app.pillFill)
                    .overlay {
                        if app.isGlass {
                            Circle().strokeBorder(Color.primary.opacity(0.24), lineWidth: 0.75)
                        }
                    }
                Image(systemName: playing ? "pause.fill" : "play.fill")
                    .font(.system(size: size * 0.40, weight: .bold))
                    .offset(x: playing ? 0 : 0.75)
                    .foregroundStyle(app.pillInk)
            }
            .frame(width: size, height: size)
        }
        .buttonStyle(.plain)
    }

    private func emptyQueue(app: NoriAppearance) -> some View {
        Button(intent: OpenNoriRouteIntent(route: "library")) {
            VStack(spacing: 6) {
                Image(systemName: "text.line.first.and.arrowtriangle.forward")
                    .font(.system(size: 18, weight: .medium))
                    .foregroundStyle(app.secondaryInk)
                Text("Queue is empty")
                    .font(NoriFonts.display(13.5, weight: .semibold))
                    .foregroundStyle(app.primaryInk)
                Text("Browse library in nori")
                    .font(NoriFonts.body(11))
                    .foregroundStyle(app.secondaryInk)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .padding(WidgetSpacing.inset)
        }
        .buttonStyle(.plain)
    }
}
