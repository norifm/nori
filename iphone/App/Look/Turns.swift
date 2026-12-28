import SwiftUI
import UIKit

/// A change of page, as on Android. A page opened from a cover grows out of it and goes back into it (`ZoomTurn`).
/// A detail without a visible cover grows as it fades in and follows the same drag back. Other pages cross-fade, each
/// shifting a little the same way (`Stage.pageShift`): run from rest, or held under a finger that swipes right
/// anywhere nothing else takes the drag, and, let go, finished or put back. A tab tapped from deep in its stack only
/// fades: its pages are siblings, not one under the other.
///
/// UIKit asks a stack's delegate for all of it. SwiftUI's own stays behind this one and hears everything else.
@MainActor final class Turns: NSObject, UINavigationControllerDelegate {
    /// The next pop is a tab tapped.
    static var tabbed = false
    /// What a tab's top page asks before it is left, while it has something to lose.
    static var asks: [Int: () -> Void] = [:]
    /// A flick, points a second: faster than this goes back however short it was; and the share of the width past which a slow swipe does.
    private static let flick: CGFloat = 380, commit: CGFloat = 0.35

    private weak var behind: UINavigationControllerDelegate?
    private weak var stack: UINavigationController?
    /// The page under comes to the front, or goes back under: the chrome takes its colors from the start of the swipe.
    var fronted: (Bool) -> Void = { _ in }
    /// The stack's pages by route, over its first.
    var path: () -> [Route] = { [] }
    private var held: Turn?
    /// The page between its cover and the screen, until it is there, and whether a finger has it.
    private var zoom: ZoomTurn?
    private var holds = false
    /// Where each page came from, and where a finger last came down.
    private let opened = NSMapTable<UIViewController, Box>.weakToStrongObjects()
    private final class Box { var from: Opened; init(_ from: Opened) { self.from = from } }
    static var pressed: CGPoint?

    /// A page on its way in or back to its place: a finger may take it.
    var opening: Bool { zoom.map { $0.underway && !$0.into } ?? false }

    /// Stands before the stack's delegate, again wherever another was put in its place.
    func take(_ stack: UINavigationController) {
        self.stack = stack
        guard stack.delegate !== self else { return }
        behind = stack.delegate
        stack.delegate = self
    }

    nonisolated override func responds(to selector: Selector!) -> Bool { super.responds(to: selector) || MainActor.assumeIsolated { behind?.responds(to: selector) ?? false } }
    nonisolated override func forwardingTarget(for selector: Selector!) -> Any? { MainActor.assumeIsolated { behind } }

    func navigationController(_: UINavigationController, animationControllerFor operation: UINavigationController.Operation, from: UIViewController, to: UIViewController) -> UIViewControllerAnimatedTransitioning? {
        let tab = Turns.tabbed
        if operation == .pop { Turns.tabbed = false }
        guard operation != .none else { return nil }
        if let zoom, holds { return zoom }
        if held == nil, !tab, let zoom = zooms(pop: operation == .pop, over: operation == .pop ? from : to, under: operation == .pop ? to : from) { return zoom }
        return held ?? Turn(pop: operation == .pop, fades: operation == .push || tab || !Theme.shared.moves)
    }

    func navigationController(_: UINavigationController, interactionControllerFor turn: UIViewControllerAnimatedTransitioning) -> UIViewControllerInteractiveTransitioning? {
        if let zoom, holds, zoom === turn { return zoom }
        return held.flatMap { $0 === turn ? $0 : nil }
    }

    /// A detail can be pulled back even when it came from text or its cover scrolled away.
    private func zooms(pop: Bool, over: UIViewController, under: UIViewController) -> ZoomTurn? {
        guard Theme.shared.moves, let stack else { return nil }
        let path = path(), at = stack.viewControllers.firstIndex(of: over) ?? stack.viewControllers.count
        guard var from = opened.object(forKey: over)?.from ?? path[safe: at - 1].map({ Opened(route: $0) }), let address = from.route.address else { return nil }
        // Turned on its side, or never drawn, since it was left.
        if pop, let size = over.view?.bounds.size, under.view.bounds.size != size { under.view.frame.size = size; under.view.layoutIfNeeded() }
        let seat = ZoomSeat.find(address, on: under.view, near: pop ? from.at : Turns.pressed.map { under.view.convert($0, from: nil) })
        if let seat {
            let place = seat.place(on: under.view)
            if !pop {
                from.at = CGPoint(x: place.midX, y: place.midY)
                (from.art, from.look) = (under.view.resizableSnapshotView(from: place, afterScreenUpdates: false, withCapInsets: .zero), Theme.shared.look)
            } else if from.look != Theme.shared.look || from.art?.bounds.size != place.size { from.art = nil }
        } else { from.art = nil }
        if !pop { opened.setObject(Box(from), forKey: over) }
        guard seat != nil || from.route.bleeds else { return nil }
        let below = stack.viewControllers.firstIndex(of: under).flatMap { path[safe: $0 - 1] }
        let turn = ZoomTurn(pop: pop, seat: seat, opened: from, bleeds: below?.bleeds ?? false) { [weak self] leaves in
            guard let self else { return }
            (zoom, holds) = (nil, false)
            if leaves { self.stack?.popViewController(animated: false) }
        }
        zoom = turn
        return turn
    }

    /// The finger's way, right of where it came down, takes the page back.
    @objc func swiped(_ pan: UIPanGestureRecognizer) {
        guard let stack, let view = pan.view else { return }
        let x = max(0, pan.translation(in: view).x), width = max(1, view.bounds.width), at = pan.location(in: view)
        switch pan.state {
        case .began where opening:
            holds = true
            zoom?.take(at)
            fronted(true)
        case .began:
            guard stack.viewControllers.count > 1, stack.transitionCoordinator == nil else { return }
            let pages = stack.viewControllers
            if let zoom = zooms(pop: true, over: pages[pages.count - 1], under: pages[pages.count - 2]) {
                holds = true
                zoom.take(at)
            } else { held = Turn(pop: true, fades: !Theme.shared.moves) }
            fronted(true)
            stack.popViewController(animated: true)
        case .changed: if holds { zoom?.follow(at) } else { held?.go(to: x / width) }
        case .ended, .cancelled, .failed:
            guard holds || held != nil else { return }
            let speed = pan.velocity(in: view)
            let back = pan.state == .ended && (speed.x > Turns.flick || x > width * Turns.commit && speed.x > -Turns.flick)
            if !back { fronted(false) }
            if holds {
                holds = false
                return zoom?.letGo(into: back, speed: speed) ?? ()
            }
            held?.letGo(back: back)
            held = nil
        default: break
        }
    }
}

/// One change of page between two views, told by one number: how much of the page on top is gone.
@MainActor private final class Turn: NSObject, UIViewControllerAnimatedTransitioning, UIViewControllerInteractiveTransitioning {
    private let pop: Bool, fades: Bool
    private var context: UIViewControllerContextTransitioning?
    private weak var over: UIView?
    private weak var under: UIView?
    private var gone: CGFloat = 0
    /// Let go before UIKit had started it.
    private var ends: Bool?

    init(pop: Bool, fades: Bool) { (self.pop, self.fades) = (pop, fades) }

    private var length: Double { Theme.shared.still ? 0 : (fades ? Stage.shared.fadeMs : Stage.shared.pageMs) / 1000 }

    func transitionDuration(using _: UIViewControllerContextTransitioning?) -> TimeInterval { length }

    func animateTransition(using c: UIViewControllerContextTransitioning) {
        lay(c)
        run(to: pop ? 1 : 0, share: 1) { c.completeTransition(!c.transitionWasCancelled) }
    }

    func startInteractiveTransition(_ c: UIViewControllerContextTransitioning) {
        lay(c)
        if let ends { letGo(back: ends) }
    }

    func go(to share: CGFloat) {
        guard let context else { return }
        place(min(1, share))
        context.updateInteractiveTransition(gone)
    }

    /// The rest of the way by itself, in the share of the time that is left.
    func letGo(back: Bool) {
        guard let context else { return ends = back }
        if back { context.finishInteractiveTransition() } else { context.cancelInteractiveTransition() }
        run(to: back ? 1 : 0, share: back ? 1 - gone : gone) { context.completeTransition(back) }
    }

    private func lay(_ c: UIViewControllerContextTransitioning) {
        context = c
        guard let to = c.view(forKey: .to), let from = c.view(forKey: .from) else { return }
        if let page = c.viewController(forKey: .to) { to.frame = c.finalFrame(for: page) }
        c.containerView.backgroundColor = UIColor(Theme.shared.look.paper)
        if pop { c.containerView.insertSubview(to, belowSubview: from) } else { c.containerView.addSubview(to) }
        (over, under) = pop ? (from, to) : (to, from)
        place(pop ? 0 : 1)
    }

    private func place(_ share: CGFloat) {
        gone = share
        over?.alpha = 1 - share
        guard !fades else { return }
        over?.transform = CGAffineTransform(translationX: Stage.shared.pageShift * share, y: 0)
        under?.alpha = share
        under?.transform = CGAffineTransform(translationX: -Stage.shared.pageShift * (1 - share), y: 0)
    }

    private func run(to end: CGFloat, share: CGFloat, then done: @escaping () -> Void) {
        let e = fades || Stage.shared.pageEase.count != 4 ? [0, 0, 0.2, 1] : Stage.shared.pageEase
        let finish = { [over, under] in
            // Both as they were: the page gone may be shown again.
            for v in [over, under] { v?.alpha = 1; v?.transform = .identity }
            done()
        }
        let time = length * Double(share)
        guard time > 0.01 else { place(end); return finish() }
        let animator = UIViewPropertyAnimator(duration: time, controlPoint1: CGPoint(x: e[0], y: e[1]), controlPoint2: CGPoint(x: e[2], y: e[3])) { self.place(end) }
        animator.addCompletion { _ in finish() }
        animator.startAnimation()
    }
}

/// Over a list: a picture of its rows as they were, fading out while others take their place and fade in.
struct LeavingRows: UIViewRepresentable {
    let page: PageModel

    final class Over: UIView {
        /// The list this lies over, the nearest that fills the same place.
        private var list: UICollectionView? {
            guard let window else { return nil }
            let mine = convert(bounds, to: nil)
            var from: UIView? = superview
            while let v = from {
                if let found = Over.lists(in: v).first(where: { $0.window === window && $0.convert($0.bounds, to: nil).insetBy(dx: -2, dy: -2).contains(CGPoint(x: mine.midX, y: mine.midY)) }) { return found }
                from = v.superview
            }
            return nil
        }

        private static func lists(in v: UIView) -> [UICollectionView] {
            // A shelf within a list is a scroll view of its own, never one of these.
            if let c = v as? UICollectionView { return [c] }
            return v.subviews.flatMap(lists)
        }

        func leave() {
            guard Theme.shared.motionKind != "EINK", let list, let was = list.snapshotView(afterScreenUpdates: false) else { return }
            was.frame = convert(list.bounds, from: list)
            clipsToBounds = true
            addSubview(was)
            let going = UIViewPropertyAnimator(duration: Stage.shared.fadeOutMs / 1000, controlPoint1: CGPoint(x: 0.4, y: 0), controlPoint2: CGPoint(x: 1, y: 1)) { was.alpha = 0 }
            going.addCompletion { _ in was.removeFromSuperview() }
            going.startAnimation()
        }
    }

    func makeUIView(context: Context) -> Over { let v = Over(); v.isUserInteractionEnabled = false; return v }
    func updateUIView(_ v: Over, context: Context) { page.leave = { [weak v] in v?.leave() } }
}
