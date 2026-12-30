import SwiftUI
import UIKit

/// What letting a swiped row go does.
struct RowSwipe {
    let glyph: [GlyphPart], words: String
    let run: () -> Void
}

/// A row dragged sideways over a strip that says what letting go does, as on Android. Only a side with something to do
/// moves at all. Past `arm` of the width the row goes heavier, the strip turns to ink, its glyph pops and the phone ticks,
/// so the finger knows before it lifts; let go then, it acts and springs back.
struct RowSwipes: ViewModifier {
    let right: RowSwipe?, left: RowSwipe?
    /// It takes the row away, which slides off first.
    var gone = false
    /// Over a page that shows through the row: the strip only where the row has moved off, and its words this far in.
    var reveal = false
    var inset = Space.gutter
    /// Nothing shows under it: a card swiped away, as Home's Continue card.
    var plain = false
    private static let arm: CGFloat = 0.3, most: CGFloat = 0.6

    @State private var x: CGFloat = 0
    @State private var began: CGFloat = 0
    @State private var came: CGFloat = 0
    @State private var armed = false
    @State private var width: CGFloat = 1
    @Environment(\.look) private var look

    func body(content: Content) -> some View {
        if right == nil, left == nil { content } else {
            content
                .background { if x != 0, !reveal, !plain { look.paper } }
                .offset(x: x)
                .background { if x != 0, !plain, let face = x > 0 ? right : left { strip(face) } }
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = max(1, $0) }
                .gesture(Sideways(takes: { $0 > 0 ? right != nil : left != nil }, began: { (began, came) = (x, 0) }, moved: move, ended: end))
                .accessibilityActions {
                    if let right { Button(right.words, action: right.run) }
                    if let left { Button(left.words, action: left.run) }
                }
        }
    }

    private func strip(_ face: RowSwipe) -> some View {
        let ink = armed ? look.paper : look.soft
        return HStack(spacing: 10) {
            Glyph(face.glyph, 22).scaleEffect(armed ? 1.15 : 1).animation(Theme.shared.moves ? .interpolatingSpring(mass: 1, stiffness: 700, damping: 23.8) : nil, value: armed)
            Text(face.words).type(14, .medium, most: 21).lineLimit(1).fixedSize()
        }
        .foregroundStyle(ink)
        .opacity(min(1, abs(x) / 64))
        .padding(.horizontal, inset)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: x > 0 ? .leading : .trailing)
        .background(armed ? look.text : look[reveal ? .veil13 : .containerHigh])
        .animation(Theme.shared.fade, value: armed)
        .mask(alignment: x > 0 ? .leading : .trailing) { Rectangle().frame(width: reveal ? abs(x) : nil) }
        .accessibilityHidden(true)
    }

    private func move(_ by: CGFloat) {
        let step = by - came, limit = width * Self.arm
        came = by
        let heavy = abs(x) > limit && (step > 0) == (x > 0)
        x = min(right == nil ? 0 : width * Self.most, max(left == nil ? 0 : -width * Self.most, x + (heavy ? step * 0.4 : step)))
        let now = abs(x) > limit
        if now != armed { armed = now; Haptics.tap() }
    }

    private func end(_ finished: Bool) {
        let act = armed && finished ? x > 0 ? right : left : nil
        if gone, let act {
            withAnimation(Theme.shared.fadeOut) { x = x > 0 ? width : -width } completion: {
                act.run()
                // Still here a while after, it did not go: the row comes back.
                DispatchQueue.main.asyncAfter(deadline: .now() + 1) { armed = false; withAnimation(Theme.shared.settle()) { x = 0 } }
            }
            return
        }
        act?.run()
        armed = false
        withAnimation(Theme.shared.settle()) { x = 0 }
    }
}

/// A drag plainly sideways, at least twice as far across as down; anything steeper is the list's.
private struct Sideways: UIGestureRecognizerRepresentable {
    let takes: (CGFloat) -> Bool
    let began: () -> Void, moved: (CGFloat) -> Void, ended: (Bool) -> Void

    final class Sense: NSObject, UIGestureRecognizerDelegate {
        var takes: (CGFloat) -> Bool = { _ in false }
        func gestureRecognizerShouldBegin(_ g: UIGestureRecognizer) -> Bool {
            guard let v = (g as? UIPanGestureRecognizer)?.velocity(in: g.view) else { return false }
            return abs(v.x) >= 2 * abs(v.y) && takes(v.x)
        }
        /// The list waits to hear it is not one of these.
        func gestureRecognizer(_: UIGestureRecognizer, shouldBeRequiredToFailBy other: UIGestureRecognizer) -> Bool { (other.view as? UIScrollView)?.panGestureRecognizer === other }
    }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Sense { Sense() }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let g = UIPanGestureRecognizer()
        g.maximumNumberOfTouches = 1
        g.delegate = context.coordinator
        context.coordinator.takes = takes
        return g
    }

    func updateUIGestureRecognizer(_: UIPanGestureRecognizer, context: Context) { context.coordinator.takes = takes }

    func handleUIGestureRecognizerAction(_ g: UIPanGestureRecognizer, context: Context) {
        switch g.state {
        case .began: began()
        case .changed: moved(g.translation(in: g.view?.window).x)
        case .ended: ended(true)
        case .cancelled, .failed: ended(false)
        default: break
        }
    }
}
