import AppIntents
import SwiftUI
import WidgetKit

struct NowPlayingEntry: TimelineEntry {
    let date: Date
    let snapshot: WidgetSnapshot
}

struct NowPlayingProvider: TimelineProvider {
    func placeholder(in context: Context) -> NowPlayingEntry {
        NowPlayingEntry(date: Date(), snapshot: WidgetStore.placeholderSnapshot())
    }

    func getSnapshot(in context: Context, completion: @escaping (NowPlayingEntry) -> Void) {
        let snap = WidgetStore.loadSnapshot() ?? WidgetStore.placeholderSnapshot()
        completion(NowPlayingEntry(date: Date(), snapshot: snap))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<NowPlayingEntry>) -> Void) {
        let now = Date()
        let snap = WidgetStore.loadSnapshot() ?? WidgetStore.placeholderSnapshot()
        let entry = NowPlayingEntry(date: now, snapshot: snap)
        // Event-driven reloads come from the desktop app via WidgetCenter; never poll.
        completion(Timeline(entries: [entry], policy: .never))
    }
}

struct NoriNowPlayingWidget: Widget {
    let kind = WidgetKind.nowPlaying

    var body: some WidgetConfiguration {
        StaticConfiguration(kind: kind, provider: NowPlayingProvider()) { entry in
            NowPlayingWidgetView(snapshot: entry.snapshot)
        }
        .configurationDisplayName("Now Playing")
        .description("Control playback and save the current song to Favorites.")
        .supportedFamilies([.systemSmall, .systemMedium])
        .contentMarginsDisabled()
    }
}

struct NowPlayingWidgetView: View {
    let snapshot: WidgetSnapshot
    var overrideFamily: WidgetFamily? = nil

    @Environment(\.widgetFamily) private var envFamily
    @Environment(\.widgetRenderingMode) private var renderingMode
    @Environment(\.showsWidgetContainerBackground) private var showsBackground

    private var family: WidgetFamily { overrideFamily ?? envFamily }

    private var activeLook: LookSnapshot {
        if let np = snapshot.nowPlaying, let coverLook = np.coverLook, snapshot.theme.coversTint {
            return coverLook
        }
        return snapshot.theme
    }

    private var appearance: NoriAppearance {
        NoriAppearance(
            look: activeLook,
            renderingMode: renderingMode,
            showsBackground: showsBackground
        )
    }

    var body: some View {
        let app = appearance
        Group {
            if let np = snapshot.nowPlaying {
                let art = WidgetStore.loadCover(np.coverFile, maxPixelSize: 320)
                switch family {
                case .systemSmall:
                    smallView(np: np, art: art, app: app)
                default:
                    mediumView(np: np, art: art, app: app)
                }
            } else {
                emptyView(app: app)
            }
        }
        .containerBackground(for: .widget) {
            app.containerBackdrop
        }
    }

    private func smallView(np: NowPlayingSnapshot, art: NSImage?, app: NoriAppearance) -> some View {
        VStack(alignment: .leading, spacing: WidgetSpacing.compact) {
            HStack(spacing: WidgetSpacing.gap) {
                artwork(np, art, app)
                VStack(spacing: 0) {
                    FavoriteButton(filled: np.favorite, appearance: app)
                    Spacer(minLength: 0)
                    if let device = np.remoteDevice {
                        Image(systemName: "hifispeaker.fill").accessibilityLabel(device)
                            .foregroundStyle(app.secondaryInk)
                        Spacer(minLength: 0)
                    }
                    playButton(playing: np.playing && snapshot.appRunning, app: app, size: 32, glyphSize: 13)
                }
            }
            trackLabel(np, app, size: 13, lines: 1)
        }
        .padding(WidgetSpacing.inset)
    }

    private func artwork(_ np: NowPlayingSnapshot, _ art: NSImage?, _ app: NoriAppearance) -> some View {
        Button(intent: albumOpenIntent(np)) {
            NoriCoverView(image: art, appearance: app, cornerRadius: 8)
                .aspectRatio(1, contentMode: .fit)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(np.album.isEmpty ? np.title : np.album)
    }

    private func trackLabel(_ np: NowPlayingSnapshot, _ app: NoriAppearance, size: CGFloat, lines: Int) -> some View {
        Button(intent: OpenNoriRouteIntent(route: "player")) {
            VStack(alignment: .leading, spacing: 2) {
                Text(np.title)
                    .font(NoriFonts.display(size))
                    .foregroundStyle(app.primaryInk)
                    .lineLimit(lines)
                    .minimumScaleFactor(0.88)
                Text(np.artist)
                    .font(NoriFonts.body(family == .systemSmall ? 11 : 12))
                    .foregroundStyle(app.secondaryInk)
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .multilineTextAlignment(.leading)
        }
        .buttonStyle(.plain)
    }

    private func mediumView(np: NowPlayingSnapshot, art: NSImage?, app: NoriAppearance) -> some View {
        HStack(spacing: WidgetSpacing.inset) {
            artwork(np, art, app)
            VStack(alignment: .leading, spacing: 8) {
                Spacer(minLength: 0)
                HStack(spacing: 4) {
                    trackLabel(np, app, size: 16, lines: np.remoteDevice == nil ? 2 : 1)
                    FavoriteButton(filled: np.favorite, appearance: app)
                }
                if let device = np.remoteDevice {
                    Label(device, systemImage: "hifispeaker.fill")
                        .font(NoriFonts.body(11))
                        .foregroundStyle(app.secondaryInk)
                        .lineLimit(1)
                }
                Spacer(minLength: 0)
                progressBar(np: np, app: app)
                transport(np, app)
            }
        }
        .padding(WidgetSpacing.inset)
    }

    private func transport(_ np: NowPlayingSnapshot, _ app: NoriAppearance) -> some View {
        return HStack(spacing: 16) {
            Button(intent: PreviousTrackIntent()) {
                Image(systemName: "backward.fill").frame(width: 32, height: 32)
            }
            playButton(playing: np.playing && snapshot.appRunning, app: app,
                       size: 34, glyphSize: 14)
            Button(intent: NextTrackIntent()) {
                Image(systemName: "forward.fill").frame(width: 32, height: 32)
            }
        }
        .buttonStyle(.plain)
        .font(.system(size: 14, weight: .semibold))
        .foregroundStyle(app.primaryInk)
        .frame(maxWidth: .infinity)
    }

    private func playButton(playing: Bool, app: NoriAppearance, size: CGFloat, glyphSize: CGFloat) -> some View {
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
                    .font(.system(size: glyphSize, weight: .bold))
                    .offset(x: playing ? 0 : 1)
                    .foregroundStyle(app.pillInk)
            }
            .frame(width: size, height: size)
            .widgetAccentable(app.isGlass && playing)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(playing ? "Pause" : "Play")
    }

    /// Nori Seasons seek bar: track at 22% ink, played portion in ink, playhead in accent.
    private func progressBar(np: NowPlayingSnapshot, app: NoriAppearance) -> some View {
        let fraction = np.progressFraction
        return GeometryReader { geo in
            let w = geo.size.width
            let filled = max(3, min(w, w * fraction))
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(app.primaryInk.opacity(0.22))
                    .frame(height: 2.5)
                Capsule()
                    .fill(app.primaryInk.opacity(0.90))
                    .frame(width: filled, height: 2.5)
                Circle()
                    .fill(app.accentInk)
                    .frame(width: 6, height: 6)
                    .offset(x: max(0, min(w - 6, filled - 3)))
                    .widgetAccentable(true)
            }
            .frame(maxHeight: .infinity, alignment: .center)
        }
        .frame(height: 8)
    }

    private func albumOpenIntent(_ np: NowPlayingSnapshot) -> OpenNoriRouteIntent {
        if let albumId = np.albumId, !albumId.isEmpty {
            return OpenNoriRouteIntent(route: "album", itemId: albumId, source: np.source)
        }
        return OpenNoriRouteIntent(route: "player")
    }

    private func emptyView(app: NoriAppearance) -> some View {
        Button(intent: OpenNoriRouteIntent(route: "library")) {
            VStack(spacing: 8) {
                Image(systemName: "music.note")
                    .font(NoriFonts.display(28, weight: .regular))
                    .foregroundStyle(app.tertiaryInk)
                Text("Nothing playing")
                    .font(NoriFonts.display(14, weight: .semibold))
                    .foregroundStyle(app.primaryInk)
                Text("Open nori to start listening")
                    .font(NoriFonts.body(11.5))
                    .foregroundStyle(app.secondaryInk)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(16)
        }
        .buttonStyle(.plain)
    }
}
