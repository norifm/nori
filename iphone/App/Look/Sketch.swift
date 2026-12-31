import SwiftUI

private struct SheenRunsKey: EnvironmentKey { static var defaultValue: Bool { false } }

extension EnvironmentValues {
    /// Whether a sketch's plates shimmer.
    var sheenRuns: Bool { get { self[SheenRunsKey.self] } set { self[SheenRunsKey.self] = newValue } }
}

/// Plates where a slow page's items will stand, as the core sketches it (`nori_ios_sketch`), so that nothing moves as
/// the page fades in over them. They wait out the core's quick-load time: a page that answers at once never shows them.
struct Sketch: View {
    let kind: Int32
    /// Whether the page still waits: its row can outlive the wait by a moment.
    var waits: () -> Bool = { true }
    @State private var due = false
    @State private var shown = false

    var body: some View {
        let d = takenValue(nori_ios_sketch(kind)) as? [String: Any] ?? [:]
        // Under a hero its own head stands already.
        let parts = (d["parts"] as? [[String: Int]] ?? []).filter { $0["p"] != 0 }
        VStack(alignment: .leading, spacing: 0) {
            if due { ForEach(Array(parts.enumerated()), id: \.offset) { _, part in block(part["p"] ?? 3, part["a"] ?? 0) } } else { Color.clear.frame(height: 1) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .environment(\.sheenRuns, Theme.shared.moves)
        .opacity(shown ? 1 : 0)
        .accessibilityHidden(true)
        .task {
            try? await Task.sleep(for: .milliseconds(Stage.shared.quickMs))
            guard !Task.isCancelled, waits() else { return }
            due = true
            withAnimation(Theme.shared.moves ? Theme.shared.fade : nil) { shown = true }
        }
    }

    /// Widths for the lines of a list, so its rows read as titles of their own lengths.
    private static let shares: [CGFloat] = [0.62, 0.46, 0.74, 0.54, 0.68, 0.4, 0.58, 0.7]
    private func share(_ i: Int, _ by: CGFloat = 1) -> CGFloat { Sketch.shares[i % Sketch.shares.count] * by }

    @ViewBuilder private func block(_ p: Int, _ a: Int) -> some View {
        switch p {
        case 1:
            Bar(size: 19, share: 0.36).padding(.horizontal, Space.gutter).padding(.top, Space.section).padding(.bottom, 10)
            // Its cards run past the page's edge, as a shelf's do.
            HStack(alignment: .top, spacing: 12) { ForEach(0..<4, id: \.self) { i in card(a, i).frame(width: 142) } }
                .padding(.horizontal, Space.gutter).fixedSize(horizontal: true, vertical: false).frame(maxWidth: 1, alignment: .leading)
        case 2:
            LazyVGrid(columns: [GridItem(spacing: 12, alignment: .top), GridItem(alignment: .top)], spacing: 12) { ForEach(0..<8, id: \.self) { card(a, $0) } }.padding(.horizontal, Space.gutter)
        default: ForEach(0..<14, id: \.self) { row(a, $0) }
        }
    }

    private func card(_ a: Int, _ i: Int) -> some View {
        VStack(alignment: a == 1 ? .center : .leading, spacing: 0) {
            Plate(radius: a == 1 ? .infinity : Radius.card).aspectRatio(1, contentMode: .fit).padding(.bottom, 8)
            Bar(size: 14, share: share(i) + 0.2, middle: a == 1)
            Bar(size: 12.5, share: share(i + 3, 0.7), middle: a == 1)
        }
    }

    private func row(_ a: Int, _ i: Int) -> some View {
        let side: CGFloat = a == 1 ? 48 : 44
        return HStack(spacing: 0) {
            switch a {
            case 0, 1: Plate(radius: a == 1 ? side / 2 : Radius.cover).frame(width: side, height: side).padding(.trailing, 12)
            case 2: Plate(radius: 5).frame(width: 12, height: 9).frame(width: 26).padding(.trailing, 14)
            default: EmptyView()
            }
            VStack(alignment: .leading, spacing: 0) {
                Bar(size: 16, share: share(i))
                if a != 2 { Bar(size: 13, share: share(i + 3, 0.6)) }
            }
            .padding(.trailing, 40)
        }
        .frame(minHeight: a == 2 ? 40 : side)
        .padding(.horizontal, Space.gutter)
        .padding(.vertical, a == 1 ? 7 : 9)
    }

    /// Where a line of `size` will stand, `share` of the width, as tall as the line's capitals.
    private struct Bar: View {
        let size: CGFloat, share: CGFloat
        var middle = false
        var body: some View {
            Text(" ").type(size).frame(maxWidth: .infinity).overlay { GeometryReader { g in
                Plate(radius: size).frame(width: g.size.width * min(1, share), height: size * 0.62).frame(width: g.size.width, height: g.size.height, alignment: middle ? .center : .leading)
            } }
        }
    }
}

/// A plate in the page's quiet ink, a soft band of a lighter one passing over it left to right.
struct Plate: View {
    let radius: CGFloat
    @Environment(\.look) private var look
    @Environment(\.sheenRuns) private var runs

    var body: some View {
        look[.sketch].overlay { if runs { Sweep(share: 0.6, colors: [look[.sketch], look[.sketchSheen], look[.sketch]]) } }
            .clipShape(RoundedRectangle(cornerRadius: radius, style: radius.isFinite ? .continuous : .circular))
    }
}

/// A band, `share` of the longer side wide, passing over what it lies on in the core's time, again and again. Core
/// Animation carries it: nothing is drawn anew for it.
private struct Sweep: View {
    let share: CGFloat, colors: [Color]
    var slanted = false, eased = false
    @State private var over = false

    var body: some View {
        GeometryReader { g in
            let band = (slanted ? g.size.width : max(g.size.width, g.size.height)) * share
            LinearGradient(colors: colors, startPoint: slanted ? .topLeading : .leading, endPoint: slanted ? .bottomTrailing : .trailing)
                .frame(width: band, height: g.size.height)
                .offset(x: over ? g.size.width : -band)
                .animation((eased ? Animation.timingCurve(0.4, 0, 0.2, 1, duration: Stage.shared.sheenMs / 1000) : .linear(duration: Stage.shared.sheenMs / 1000)).repeatForever(autoreverses: false), value: over)
        }
        .onAppear { over = true }
        .allowsHitTesting(false)
    }
}

/// Over a cover whose picture is on its way, once that has taken long enough to notice.
struct CoverSheen: View {
    @Environment(\.look) private var look
    @State private var shown = false
    var body: some View {
        ZStack { if shown { if Theme.shared.moves { Sweep(share: 0.9, colors: [look.text.opacity(0), look.text.opacity(0.1), look.text.opacity(0)], slanted: true, eased: true) } else { look.text.opacity(0.05) } } }
            .transition(.opacity)
            .task {
                try? await Task.sleep(for: .milliseconds(Stage.shared.quickMs))
                if !Task.isCancelled { withAnimation(Theme.shared.fade) { shown = true } }
            }
    }
}
