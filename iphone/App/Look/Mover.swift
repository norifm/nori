import Observation
import SwiftUI

/// One number that moves: under a finger, on a spring from the finger's own speed, or along a curve. Views that
/// read `value` are drawn again as it moves and nothing else is, so a move can be caught halfway and sent
/// somewhere else from where it is seen. Nothing runs while it stands still.
@MainActor @Observable
final class Mover {
    private(set) var value: CGFloat
    /// How fast it moves, a second.
    @ObservationIgnored private(set) var speed: CGFloat = 0
    /// Where it is going, or stands.
    @ObservationIgnored private(set) var target: CGFloat
    @ObservationIgnored private var step: ((Double) -> CGFloat?)?
    @ObservationIgnored private var done: (() -> Void)?

    init(_ value: CGFloat = 0) { (self.value, target) = (value, value) }

    var moves: Bool { step != nil }

    /// Straight there; a move under way ends where it is.
    func snap(_ to: CGFloat) {
        (step, done, speed, target) = (nil, nil, 0, to)
        if value != to { value = to }
    }

    /// There on a spring without a bounce, carrying on at `speed`; it is there once within `rest` of it. No frame
    /// counts for longer than two, so a slow one slows the move down instead of skipping it.
    func spring(_ to: CGFloat, stiffness: Double, speed: CGFloat = 0, rest: CGFloat = 0.001, done: (() -> Void)? = nil) {
        guard Theme.shared.moves else { return jump(to, done) }
        let w = stiffness.squareRoot(), from = Double(value - to), v = Double(speed) + w * from
        var t = 0.0
        start(to, done) { [weak self] dt in
            t += dt
            let decay = exp(-w * t), x = (from + v * t) * decay
            self?.speed = CGFloat((v - w * (from + v * t)) * decay)
            return abs(x) < Double(rest) ? nil : to + CGFloat(x)
        }
    }

    /// There along `curve` (a cubic Bézier's two control points) in `ms`.
    func glide(_ to: CGFloat, ms: Double = Stage.shared.moveMs, curve: [Double] = Stage.shared.moveEase, done: (() -> Void)? = nil) {
        guard Theme.shared.moves, ms > 0, curve.count == 4 else { return jump(to, done) }
        fade(to, ms: ms, curve: curve, done: done)
    }

    /// As `glide`, for something that only shows or fades: with less motion it still does.
    func fade(_ to: CGFloat, ms: Double, curve: [Double] = [0.4, 0, 0.2, 1], done: (() -> Void)? = nil) {
        guard !Theme.shared.still, ms > 0, value != to else { return jump(to, done) }
        let ease = UnitCurve.bezier(startControlPoint: UnitPoint(x: curve[0], y: curve[1]), endControlPoint: UnitPoint(x: curve[2], y: curve[3]))
        let from = value
        var t = 0.0
        start(to, done) { dt in
            t += dt * 1000 / ms
            return t >= 1 ? nil : from + (to - from) * ease.value(at: t)
        }
    }

    private func jump(_ to: CGFloat, _ done: (() -> Void)?) {
        snap(to)
        done?()
    }

    private func start(_ to: CGFloat, _ done: (() -> Void)?, _ step: @escaping (Double) -> CGFloat?) {
        (target, self.done, self.step) = (to, done, step)
        Beat.shared.add(self)
    }

    /// One frame on.
    fileprivate func beat(_ dt: Double) {
        guard let step else { return }
        if let next = step(dt) {
            value = next
            return
        }
        let done = done
        snap(target)
        done?()
    }
}

/// The display's frames, handed to what moves and stopped when nothing does.
@MainActor
private final class Beat: NSObject {
    static let shared = Beat()
    private var movers: [Mover] = []
    private var link: CADisplayLink?

    func add(_ m: Mover) {
        if !movers.contains(where: { $0 === m }) { movers.append(m) }
        guard link == nil else { return }
        let l = CADisplayLink(target: self, selector: #selector(frame))
        l.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        l.add(to: .main, forMode: .common)
        link = l
    }

    @objc private func frame(_ l: CADisplayLink) {
        let dt = min(l.targetTimestamp - l.timestamp, 1.0 / 30)
        for m in movers { m.beat(dt) }
        // What a finished move started is among them already.
        movers.removeAll { !$0.moves }
        if movers.isEmpty {
            link?.invalidate()
            link = nil
        }
    }
}

/// 0 up to `from`, 1 from `to` on, and a smooth step in between.
func smooth(_ x: CGFloat, _ from: CGFloat, _ to: CGFloat) -> CGFloat {
    let t = min(1, max(0, (x - from) / (to - from)))
    return t * t * (3 - 2 * t)
}

func mix(_ a: CGFloat, _ b: CGFloat, _ t: CGFloat) -> CGFloat { a + (b - a) * t }

/// How a drag goes, decided once as it leaves where it began.
enum Way { case across, down }

extension DragGesture.Value {
    /// Sideways only when plainly so: a drag that puts the player away with any slant at all must not change the song.
    var way: Way { abs(translation.width) > abs(translation.height) * 1.8 ? .across : .down }
}
