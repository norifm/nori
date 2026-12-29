import AppIntents
import SwiftUI
import WidgetKit

struct ListeningJournalEntry: TimelineEntry {
    let date: Date
    let snapshot: WidgetSnapshot
}

struct ListeningJournalProvider: TimelineProvider {
    func placeholder(in context: Context) -> ListeningJournalEntry {
        ListeningJournalEntry(date: Date(), snapshot: WidgetStore.placeholderSnapshot())
    }

    func getSnapshot(in context: Context, completion: @escaping (ListeningJournalEntry) -> Void) {
        completion(ListeningJournalEntry(date: Date(), snapshot: WidgetStore.loadSnapshot() ?? WidgetStore.placeholderSnapshot()))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<ListeningJournalEntry>) -> Void) {
        let snap = WidgetStore.loadSnapshot() ?? WidgetStore.placeholderSnapshot()
        let entry = ListeningJournalEntry(date: Date(), snapshot: snap)
        let midnight = Calendar.current.nextDate(
            after: Date(),
            matching: DateComponents(hour: 0, minute: 2),
            matchingPolicy: .nextTime
        ) ?? Date().addingTimeInterval(43_200)
        completion(Timeline(entries: [entry], policy: .after(midnight)))
    }
}

struct NoriListeningJournalWidget: Widget {
    let kind = WidgetKind.listeningJournal

    var body: some WidgetConfiguration {
        StaticConfiguration(kind: kind, provider: ListeningJournalProvider()) { entry in
            ListeningJournalWidgetView(snapshot: entry.snapshot)
        }
        .configurationDisplayName("Stats")
        .description("See your listening time and most played albums from the last seven days.")
        .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
        .contentMarginsDisabled()
    }
}

struct ListeningJournalWidgetView: View {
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
            switch family {
            case .systemSmall:
                smallJournal(app: app)
            case .systemLarge:
                if snapshot.journal.topAlbums.isEmpty && snapshot.journal.recentPlays.isEmpty {
                    smallJournal(app: app)
                        .frame(maxWidth: 240, maxHeight: 180)
                } else {
                    largeJournal(app: app)
                }
            default:
                mediumJournal(app: app)
            }
        }
        .widgetURL(family == .systemSmall ? nil : WidgetCommand.openURL)
        .containerBackground(for: .widget) {
            app.containerBackdrop
        }
    }

    // MARK: - Small

    private func smallJournal(app: NoriAppearance) -> some View {
        widgetButton(intent: OpenNoriRouteIntent(route: "stats")) {
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .firstTextBaseline) {
                    Text("Last 7 days")
                        .font(NoriFonts.body(12, weight: .semibold))
                        .foregroundStyle(app.secondaryInk)
                    Spacer()
                }

                Spacer(minLength: 4)

                Text(NoriTime.duration(snapshot.journal.totalMs))
                    .font(NoriFonts.display(26, weight: .bold))
                    .foregroundStyle(app.primaryInk)
                    .minimumScaleFactor(0.75)
                    .lineLimit(1)

                Text("\(snapshot.journal.plays) \(snapshot.journal.plays == 1 ? "play" : "plays")")
                    .font(NoriFonts.digits(11, weight: .medium))
                    .foregroundStyle(app.secondaryInk)
                    .padding(.top, 1)

                Spacer(minLength: 10)

                sevenDayBars(days: snapshot.journal.days, app: app, maxHeight: 36, showLabels: true)
            }
            .padding(WidgetSpacing.inset)
        }
        .buttonStyle(.plain)
    }

    // MARK: - Medium

    private func mediumJournal(app: NoriAppearance) -> some View {
        HStack(spacing: 14) {
            // Left: Weekly total + 7-day ink strokes
            widgetButton(intent: OpenNoriRouteIntent(route: "stats")) {
                VStack(alignment: .leading, spacing: 0) {
                    HStack(alignment: .firstTextBaseline) {
                        Text("Last 7 days")
                            .font(NoriFonts.body(12, weight: .semibold))
                            .foregroundStyle(app.secondaryInk)
                        Spacer()
                    }

                    Text(NoriTime.duration(snapshot.journal.totalMs))
                        .font(NoriFonts.display(25, weight: .bold))
                        .lineLimit(1)
                        .minimumScaleFactor(0.75)
                        .foregroundStyle(app.primaryInk)
                        .padding(.top, 4)

                    Text("\(snapshot.journal.plays) \(snapshot.journal.plays == 1 ? "play" : "plays")")
                        .font(NoriFonts.digits(11, weight: .medium))
                        .foregroundStyle(app.secondaryInk)

                    Spacer(minLength: 8)

                    sevenDayBars(days: snapshot.journal.days, app: app, maxHeight: 40, showLabels: true)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(.plain)

            Rectangle()
                .fill(app.hairline)
                .frame(width: 0.75)

            // Right: Most-played album of the week
            if let top = snapshot.journal.topAlbums.first {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Most played")
                        .font(NoriFonts.body(12, weight: .semibold))
                        .foregroundStyle(app.secondaryInk)

                    widgetButton(intent: PlayAlbumIntent(albumId: top.id, source: top.source)) {
                        NoriCoverView(
                            image: WidgetStore.loadCover(top.coverFile, maxPixelSize: 220),
                            appearance: app,
                            cornerRadius: 10
                        )
                        .aspectRatio(1, contentMode: .fit)
                        .frame(maxHeight: 78)
                    }
                    .buttonStyle(.plain)

                    VStack(alignment: .leading, spacing: 1) {
                        Text(top.title)
                            .font(NoriFonts.display(12, weight: .semibold))
                            .foregroundStyle(app.primaryInk)
                            .lineLimit(1)
                        Text(top.artist.isEmpty ? "\(top.plays) plays" : "\(top.artist) · \(top.plays)×")
                            .font(NoriFonts.body(10.5, weight: .medium))
                            .foregroundStyle(app.secondaryInk)
                            .lineLimit(1)
                    }
                }
                .frame(width: 138, alignment: .leading)
            } else {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Most played")
                        .font(NoriFonts.body(12, weight: .semibold))
                        .foregroundStyle(app.secondaryInk)
                    Spacer()
                    Text("Play music to see your stats.")
                        .font(NoriFonts.body(11))
                        .foregroundStyle(app.secondaryInk)
                    Spacer()
                }
                .frame(width: 138, alignment: .leading)
            }
        }
        .padding(WidgetSpacing.inset)
    }

    // MARK: - Large

    private func largeJournal(app: NoriAppearance) -> some View {
        VStack(alignment: .leading, spacing: 11) {
            // Top: Weekly total + 7-day ink bars
            widgetButton(intent: OpenNoriRouteIntent(route: "stats")) {
                HStack(alignment: .bottom, spacing: 12) {
                    VStack(alignment: .leading, spacing: 1.5) {
                        HStack(spacing: 5) {
                            Text("Last 7 days")
                                .font(NoriFonts.body(12, weight: .semibold))
                                .foregroundStyle(app.secondaryInk)
                        }
                        Text(NoriTime.duration(snapshot.journal.totalMs))
                            .font(NoriFonts.display(24, weight: .bold))
                            .lineLimit(1)
                            .minimumScaleFactor(0.75)
                            .foregroundStyle(app.primaryInk)
                        Text("\(snapshot.journal.plays) \(snapshot.journal.plays == 1 ? "play" : "plays") · \(snapshot.journal.activeDays)d active")
                            .font(NoriFonts.digits(10.5, weight: .medium))
                            .foregroundStyle(app.secondaryInk)
                    }

                    Spacer(minLength: 4)

                    sevenDayBars(days: snapshot.journal.days, app: app, maxHeight: 38, showLabels: true)
                        .frame(width: 138)
                }
            }
            .buttonStyle(.plain)

            Rectangle()
                .fill(app.hairline)
                .frame(height: 0.75)

            // Middle: Top 3 Albums (equal full-width squares)
            VStack(alignment: .leading, spacing: 6) {
                Text("Top albums")
                    .font(NoriFonts.body(12, weight: .semibold))
                    .foregroundStyle(app.secondaryInk)

                HStack(spacing: 12) {
                    ForEach(Array(snapshot.journal.topAlbums.prefix(3).enumerated()), id: \.offset) { _, album in
                        widgetButton(intent: PlayAlbumIntent(albumId: album.id, source: album.source)) {
                            VStack(alignment: .leading, spacing: 4) {
                                NoriCoverView(
                                    image: WidgetStore.loadCover(album.coverFile, maxPixelSize: 220),
                                    appearance: app,
                                    cornerRadius: 8.5
                                )
                                .aspectRatio(1, contentMode: .fit)
                                .frame(maxWidth: 104)
                                Text(album.title)
                                    .font(NoriFonts.body(11, weight: .semibold))
                                    .foregroundStyle(app.primaryInk)
                                    .lineLimit(1)
                                Text("\(album.plays) \(album.plays == 1 ? "play" : "plays")")
                                    .font(NoriFonts.digits(10, weight: .regular))
                                    .foregroundStyle(app.secondaryInk)
                                    .lineLimit(1)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }

            Rectangle()
                .fill(app.hairline)
                .frame(height: 0.75)

            // Bottom: Recently heard
            VStack(alignment: .leading, spacing: 6) {
                widgetButton(intent: OpenNoriRouteIntent(route: "history")) {
                    Text("Recently played")
                        .font(NoriFonts.body(12, weight: .semibold))
                        .foregroundStyle(app.secondaryInk)
                }
                .buttonStyle(.plain)

                ForEach(Array(snapshot.journal.recentPlays.prefix(2))) { item in
                    HStack(spacing: 8) {
                        NoriCoverView(
                            image: WidgetStore.loadCover(item.coverFile, maxPixelSize: 80),
                            appearance: app,
                            cornerRadius: 4.5
                        )
                        .frame(width: 24, height: 24)

                        Text(item.title)
                            .font(NoriFonts.body(11.5, weight: .medium))
                            .foregroundStyle(app.primaryInk)
                            .lineLimit(1)

                        Text(item.artist)
                            .font(NoriFonts.body(11, weight: .regular))
                            .foregroundStyle(app.secondaryInk)
                            .lineLimit(1)

                        Spacer(minLength: 4)

                        Text(NoriTime.relative(item.playedAtMs))
                            .font(NoriFonts.digits(10, weight: .regular))
                            .foregroundStyle(app.secondaryInk)
                    }
                }
            }
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .padding(WidgetSpacing.inset)
    }

    // MARK: - 7-Day Minimal Ink Strokes Chart

    private func sevenDayBars(days: [JournalDaySnapshot], app: NoriAppearance, maxHeight: CGFloat, showLabels: Bool) -> some View {
        let shown = days.isEmpty
            ? (0..<7).map { i in JournalDaySnapshot(label: ["M", "T", "W", "T", "F", "S", "S"][i], weekday: UInt8(i), ms: 0, plays: 0, isToday: i == 6) }
            : days
        let peak = max(1, shown.map(\.ms).max() ?? 1)

        return HStack(alignment: .bottom, spacing: 6) {
            ForEach(shown) { day in
                let ratio = day.ms > 0 ? max(0.16, Double(day.ms) / Double(peak)) : 0.08
                let barH = max(3, CGFloat(ratio) * maxHeight)

                VStack(spacing: 4) {
                    Spacer(minLength: 0)
                    RoundedRectangle(cornerRadius: 2.5, style: .continuous)
                        .fill(barFill(day: day, app: app))
                        .frame(width: day.isToday ? 7.5 : 5.5, height: barH)
                        .widgetAccentable(day.isToday)

                    if showLabels {
                        Text(day.label)
                            .font(NoriFonts.body(9.5, weight: day.isToday ? .bold : .medium))
                            .foregroundStyle(day.isToday ? app.primaryInk : app.secondaryInk)
                    }
                }
                .frame(maxWidth: .infinity)
            }
        }
        .frame(height: maxHeight + (showLabels ? 15 : 0))
    }

    private func barFill(day: JournalDaySnapshot, app: NoriAppearance) -> Color {
        if day.ms == 0 {
            return app.primaryInk.opacity(0.16)
        }
        if day.isToday {
            return app.accentInk
        }
        return app.primaryInk.opacity(app.isFullColor ? 0.55 : 0.60)
    }
}
