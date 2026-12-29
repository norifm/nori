import SwiftUI

/// Keep the system launch screen in place until the first page can show through it.
struct LaunchMark: View {
    @Environment(\.scenePhase) private var phase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.colorScheme) private var scheme
    @State private var progress = 0.0

    var body: some View {
        let nori = Nori.shared
        let skip = reduceMotion || !Theme.shared.moves || nori.now.playing || phase == .background
        let ready = phase == .active && nori.stage != .starting
        let ink = scheme == .dark ? Color(red: 241/255, green: 239/255, blue: 244/255) : Color(white: 28/255)
        RecordReveal(progress: progress, ink: ink)
            .onChange(of: skip, initial: true) {
                if skip { nori.showingLaunch = false }
            }
            .onChange(of: ready, initial: true) {
                guard ready, !skip else {
                    if progress > 0 { nori.showingLaunch = false }
                    return
                }
                withAnimation(.linear(duration: 0.42)) {
                    progress = 1
                } completion: {
                    nori.showingLaunch = false
                }
            }
            .onDisappear { nori.showingLaunch = false }
    }
}

private struct RecordReveal: View, Animatable {
    var progress: Double
    let ink: Color

    var animatableData: Double {
        get { progress }
        set { progress = newValue }
    }

    private static let pieces = Iconoir.mark.map { Path(GlyphPath.parse($0.d).cgPath) }

    var body: some View {
        Canvas { context, size in
            let t = progress
            let u = clamp((t - 0.155) / 0.845)
            // Meet the zoom curve halfway with matching velocity, turning forward from rest.
            func approach(_ start: Double, _ span: Double) -> Double {
                if t >= 0.5 { return start + span * smooth(u) }
                let v = 0.345 / 0.845
                let mid = start + span * smooth(v)
                let slope = span * 6 * v * (1 - v) / 0.845
                return mid * pow(2 * t, 0.5 * slope / mid)
            }

            let spin = approach(-9, 92) + 3 * pow(clamp((t - 0.81) / 0.19), 2)
            let base = size.width / 360
            let zoom = base * exp(approach(log(0.915), 2.42))
            let radius = 51 * zoom
            let bounds = CGRect(origin: .zero, size: size)
            let hole = CGRect(x: bounds.midX - radius, y: bounds.midY - radius, width: 2 * radius, height: 2 * radius)
            var paper = Path(bounds)
            paper.addEllipse(in: hole)
            context.fill(paper, with: .color(Color("Launch")), style: FillStyle(eoFill: true))
            context.fill(Path(ellipseIn: hole), with: .color(Color("Launch").opacity(1 - smooth(u / 0.36))))

            context.translateBy(x: bounds.midX, y: bounds.midY)
            context.rotate(by: .degrees(spin))
            for (piece, (direction, lag)) in zip(Self.pieces, [(250.0, 0.31), (8, 0.2), (45, 0.04), (115, 0.26)]) {
                let angle = direction * .pi / 180
                let distance = 400 * base * pow(smooth((u - lag) / 0.77), 2)
                var sector = context
                sector.translateBy(x: distance * cos(angle), y: distance * sin(angle))
                sector.scaleBy(x: radius / 10.5, y: radius / 10.5)
                sector.translateBy(x: -12, y: -12)
                sector.fill(piece, with: .color(ink))
            }
        }
    }

    private func clamp(_ value: Double) -> Double { min(1, max(0, value)) }

    private func smooth(_ value: Double) -> Double {
        let x = clamp(value)
        return x * x * (3 - 2 * x)
    }
}
