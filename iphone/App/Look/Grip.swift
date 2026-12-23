import SwiftUI

/// The row a finger has by its grip: it stands out, and its other touches wait.
@MainActor @Observable final class Lifted {
    static let shared = Lifted()
    fileprivate(set) var row: String?
    @ObservationIgnored fileprivate var until = Date.distantPast

    /// A touch now, or just before, is the grip's.
    var takes: Bool { row != nil || Date.now.timeIntervalSince(until) < 0.2 }
}

/// Three lines that move the row they are on, at a touch: the list's own reordering, which lets the others make
/// way. The list needs `onMove`.
struct Grip: View {
    /// The row by its id, and its place among the `count` that move.
    let row: String, at: Int, count: Int
    let move: (Int, Int) -> Void
    @Environment(\.look) private var look

    var body: some View {
        GripLines()
            .foregroundStyle(look.soft).frame(width: 40, height: 40)
            // As high as its row, so a finger a little off it takes it all the same.
            .overlay(Handle(row: row).padding(.vertical, -9))
            .accessibilityElement().accessibilityLabel(Say.reorder)
            .accessibilityAction(named: Say.moveUp) { if at > 0 { move(at, at - 1) } }
            .accessibilityAction(named: Say.moveDown) { if at + 1 < count { move(at, at + 1) } }
    }

    private struct Handle: UIViewRepresentable {
        let row: String
        func makeUIView(context: Context) -> HandleView { HandleView() }
        func updateUIView(_ view: HandleView, context: Context) { view.row = row }
    }

    private final class HandleView: UIView {
        var row = ""
        private weak var list: UICollectionView?
        /// Where the finger is in the window, how far it is from the middle of its row, and that row's height.
        private var finger: CGFloat = 0, off: CGFloat = 0, height: CGFloat = 0
        private var scrolling: CADisplayLink?

        init() {
            super.init(frame: .zero)
            let touch = UILongPressGestureRecognizer(target: self, action: #selector(dragged))
            touch.minimumPressDuration = 0
            addGestureRecognizer(touch)
        }

        required init?(coder: NSCoder) { nil }

        private var around: UICollectionView? { sequence(first: superview, next: { $0?.superview }).first { $0 is UICollectionView } as? UICollectionView }

        /// The list's own way to move a row, holding it, would take a finger that rests on the grip: the grip is the one way.
        override func didMoveToWindow() {
            super.didMoveToWindow()
            around?.dragInteractionEnabled = false
        }

        @objc private func dragged(_ g: UILongPressGestureRecognizer) {
            switch g.state {
            case .began:
                guard let list = around, !list.isDecelerating, let at = list.indexPathForItem(at: g.location(in: list)), let cell = list.cellForItem(at: at),
                      list.beginInteractiveMovementForItem(at: at) else { return g.state = .cancelled }
                (off, height) = (cell.center.y - g.location(in: list).y, cell.bounds.height)
                self.list = list
                Lifted.shared.row = row
                Haptics.tap()
                follow(g)
            case .changed: follow(g)
            case .ended:
                list?.endInteractiveMovement()
                done()
            default:
                list?.cancelInteractiveMovement()
                done()
            }
        }

        private func done() {
            scrolling?.invalidate()
            (scrolling, list) = (nil, nil)
            (Lifted.shared.row, Lifted.shared.until) = (nil, .now)
        }

        private func follow(_ g: UIGestureRecognizer) {
            finger = g.location(in: list).y - (list?.contentOffset.y ?? 0)
            place()
            if speed != 0, scrolling == nil {
                let link = CADisplayLink(target: self, selector: #selector(step))
                link.add(to: .main, forMode: .common)
                scrolling = link
            }
        }

        private func place() {
            guard let list else { return }
            list.updateInteractiveMovementTargetPosition(CGPoint(x: list.bounds.midX, y: list.contentOffset.y + finger + off))
        }

        /// Rows a second, up to ten, within a row of the list's edges as they show: under a pinned head, over the
        /// chrome (Android's `queueScrollSpeed`).
        private var speed: CGFloat {
            guard let list else { return 0 }
            let heads = list.visibleSupplementaryViews(ofKind: UICollectionView.elementKindSectionHeader).map { $0.frame.maxY - list.contentOffset.y }
            let top = max(list.adjustedContentInset.top, heads.min() ?? 0), foot = list.bounds.height - list.adjustedContentInset.bottom, band = min(height, (foot - top) / 4)
            guard band > 0 else { return 0 }
            let depth = finger < top + band ? finger - top - band : finger > foot - band ? finger - foot + band : 0
            return 10 * min(1, max(-1, depth / band))
        }

        @objc private func step(_ link: CADisplayLink) {
            guard let list, speed != 0 else {
                link.invalidate()
                return scrolling = nil
            }
            let least = -list.adjustedContentInset.top, most = max(least, list.contentSize.height + list.adjustedContentInset.bottom - list.bounds.height)
            let to = min(most, max(least, list.contentOffset.y + speed * height * (link.targetTimestamp - link.timestamp)))
            guard to != list.contentOffset.y else { return }
            list.contentOffset.y = to
            place()
        }
    }
}
