import SwiftUI
import UIKit

/// A page as a card, points of the stack: where it stands, how big it is, and how far it has turned into the cover it
/// came from (`melt`, 0 a page, 1 the cover). A speed is one too, a second. As Android's `CardPose`.
struct CardPose {
    var left: CGFloat = 0, top: CGFloat = 0, width: CGFloat = 0, height: CGFloat = 0, melt: CGFloat = 0

    init(_ left: CGFloat = 0, _ top: CGFloat = 0, _ width: CGFloat = 0, _ height: CGFloat = 0, _ melt: CGFloat = 0) { (self.left, self.top, self.width, self.height, self.melt) = (left, top, width, height, melt) }
    init(_ r: CGRect, melt: CGFloat) { self.init(r.minX, r.minY, r.width, r.height, melt) }

    /// The furthest any of it is from `o`, points; a step of the melt no eye sees counts as a pixel.
    func off(_ o: CardPose) -> CGFloat { max(abs(left - o.left), abs(top - o.top), abs(width - o.width), abs(height - o.height), abs(melt - o.melt) * 85) }

    /// Without artwork, scale around the card center and let melt fade the whole card.
    func faded(_ scale: CGFloat) -> CardPose {
        let inset = (1 - scale) / 2
        return CardPose(left + width * inset, top + height * inset, width * scale, height * scale, 1)
    }

    /// This card as a finger holds it, which took it at `down` and is at `finger`.
    func held(_ down: CGPoint, _ finger: CGPoint, page: CGSize) -> CardPose {
        let along = min(max(0, finger.x - down.x), page.width), scale = 1 - Stage.shared.zoomShrink * along / page.width
        // Up and down it follows only once it is under way: a page barely moved does not slide off its place.
        let y = down.y + (finger.y - down.y) * CardPose.loose(along, page)
        return CardPose(down.x + along - (down.x - left) * scale, y - (down.y - top) * scale, width * scale, height * scale, melt)
    }

    /// How fast that card goes, with the finger at `speed` points a second.
    func heldSpeed(_ down: CGPoint, _ finger: CGPoint, _ speed: CGPoint, page: CGSize) -> CardPose {
        let along = finger.x - down.x
        guard along > 0, along < page.width else { return CardPose() }
        let scaling = -Stage.shared.zoomShrink * speed.x / page.width
        // Early in a drag the vertical weight itself changes as the finger moves sideways.
        let span = page.width * CardPose.verticalRamp, t = min(1, along / span)
        let weightSpeed = 6 * t * (1 - t) * speed.x / span
        let vertical = speed.y * CardPose.loose(along, page) + (finger.y - down.y) * weightSpeed
        return CardPose(speed.x - (down.x - left) * scaling, vertical - (down.y - top) * scaling, width * scaling, height * scaling)
    }

    private static let verticalRamp: CGFloat = 0.15
    private static func loose(_ along: CGFloat, _ page: CGSize) -> CGFloat { smooth(along / page.width, 0, verticalRamp) }
}

/// A spring without a bounce, from `from` at `speed` to `end`. The card's longer side goes `ahead` times as fast: into a
/// cover, what the page holds under its picture is cut away before the card is put down.
private struct CardSpring {
    let from: CardPose, speed: CardPose, end: CardPose, tall: Bool, ahead: CGFloat
    private let w = Stage.shared.zoomStiffness.squareRoot()

    init(from: CardPose, speed: CardPose, end: CardPose, tall: Bool, ahead: CGFloat) { (self.from, self.speed, self.end, self.tall, self.ahead) = (from, speed, end, tall, ahead) }

    func at(_ t: CGFloat) -> CardPose { each { d, v, end, w in end + (d + (v + w * d) * t) * exp(-w * t) } }
    func speed(at t: CGFloat) -> CardPose { each { d, v, _, w in (v - w * (v + w * d) * t) * exp(-w * t) } }

    private func each(_ f: (CGFloat, CGFloat, CGFloat, CGFloat) -> CGFloat) -> CardPose {
        CardPose(f(from.left - end.left, speed.left, end.left, w), f(from.top - end.top, speed.top, end.top, w),
                 f(from.width - end.width, speed.width, end.width, tall ? w : w * ahead), f(from.height - end.height, speed.height, end.height, tall ? w * ahead : w),
                 f(from.melt - end.melt, speed.melt, end.melt, w))
    }
}

extension Route {
    /// What tells its page from another, whatever it opened with.
    var address: String? { if case .page(let ref) = self { "\(ref.kind)/\(ref.arg)" } else { nil } }

    /// Its picture runs out over the page's edges: drawn any smaller, the page would end in a visible line.
    @MainActor var bleeds: Bool { if case .page(let ref) = self { PageModel.headed.contains(ref.kind) } else { false } }

    /// How much taller than wide the picture on its page stands.
    var deeper: CGFloat {
        guard case .page(let ref) = self else { return 0 }
        return [NORI_PAGE_ALBUM, NORI_PAGE_DOWNLOADED_ALBUM, NORI_PAGE_PLAYLIST, NORI_PAGE_DOWNLOADED_PLAYLIST, NORI_PAGE_MIX].contains(ref.kind) ? HeroPlace.deeper : 0
    }
}

extension View {
    /// This is the cover of the page `item` opens: opened, that page grows out of it, and it goes back into it.
    /// `radius` is the corner the cover is drawn with. It costs nothing until such a page opens.
    @ViewBuilder func opens(_ item: Item, radius: CGFloat) -> some View {
        if let address = Route(item, opening: false)?.address { modifier(OpensFrom(address: address, radius: radius)) } else { self }
    }
}

private struct OpensFrom: ViewModifier {
    let address: String, radius: CGFloat
    /// The page took its picture along.
    @State private var lent = false

    func body(content: Content) -> some View {
        content.opacity(lent ? 0 : 1).background { Seat(address: address, radius: radius, lent: $lent) }
    }

    private struct Seat: UIViewRepresentable {
        let address: String, radius: CGFloat
        @Binding var lent: Bool
        func makeUIView(context _: Context) -> ZoomSeat { ZoomSeat() }
        func updateUIView(_ v: ZoomSeat, context _: Context) {
            (v.address, v.radius) = (address, radius)
            v.lend = { on in withTransaction(Transaction(animation: nil)) { lent = on } }
        }
    }
}

/// Where a cover is that opens a page.
final class ZoomSeat: UIView {
    private static let all = NSHashTable<ZoomSeat>.weakObjects()
    var address = "", radius: CGFloat = 0
    /// Leaves its place empty while the page has its picture, and fills it again.
    var lend: (Bool) -> Void = { _ in }

    init() {
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        ZoomSeat.all.add(self)
    }
    required init?(coder: NSCoder) { fatalError() }

    /// The cover in sight on `page` that opens `address`; of several (an album on two shelves) the one nearest `near`.
    static func find(_ address: String, on page: UIView, near: CGPoint?) -> ZoomSeat? {
        func far(_ s: ZoomSeat) -> CGFloat { near.map { hypot(s.place(on: page).midX - $0.x, s.place(on: page).midY - $0.y) } ?? 0 }
        return all.allObjects.filter { $0.address == address && !$0.bounds.isEmpty && $0.isDescendant(of: page) && $0.place(on: page).intersects(page.bounds) }.min { far($0) < far($1) }
    }

    func place(on page: UIView) -> CGRect { convert(bounds, to: page) }
}

/// Where a page was opened from.
struct Opened {
    let route: Route
    var at: CGPoint?
    /// The cover as it was then, and the look it wore.
    var art: UIView?, look: Look?
}

/// One page between its cover and the whole screen: a card that a finger holds by the point it took, and that a spring
/// carries on from there at the finger's speed. It can be taken hold of again until it is on its way back. The page
/// stays live and is only drawn smaller, cut to the cover's shape on its last stretch while the cover's own picture
/// comes in over it, so the card is the cover before it is put down.
///
/// The spring is worked out ahead and handed to Core Animation whole, so a page still loading its rows holds up no frame.
@MainActor final class ZoomTurn: NSObject, UIViewControllerAnimatedTransitioning, UIViewControllerInteractiveTransitioning {
    private let pop: Bool, seat: ZoomSeat?, deeper: CGFloat, bleeds: Bool
    private var art: UIView?
    /// Told once it is over: whether the page on top is to go, which UIKit was not asked for.
    private let done: (_ leaves: Bool) -> Void

    private var context: UIViewControllerContextTransitioning?
    var underway: Bool { context != nil }
    private weak var over: UIView?
    private weak var under: UIView?
    private let card = UIView(), shade = UIView()
    private var page = CGSize.zero, whole = CardPose(), cover = CardPose()
    private var tall: Bool { page.height >= page.width }

    private var pose = CardPose(), speed = CardPose()
    private var from = CardPose(), down = CGPoint.zero, finger = CGPoint.zero
    /// Where the page is bound for: its cover, or the whole screen.
    private(set) var into: Bool
    private var held = false, interactive = false
    private var spring: CardSpring?, started: CFTimeInterval = 0, runs = 0

    init(pop: Bool, seat: ZoomSeat?, opened: Opened, bleeds: Bool, done: @escaping (Bool) -> Void) {
        (self.pop, self.seat, deeper, self.bleeds, art, into, self.done) = (pop, seat, opened.route.deeper, bleeds, opened.art, pop, done)
    }

    func transitionDuration(using _: UIViewControllerContextTransitioning?) -> TimeInterval { 0.45 }

    func animateTransition(using c: UIViewControllerContextTransitioning) {
        lay(c)
        run()
    }

    func startInteractiveTransition(_ c: UIViewControllerContextTransitioning) {
        interactive = true
        lay(c)
        if held { from = pose; follow(finger) } else { run() }
    }

    // MARK: the finger

    /// A finger takes the page at `at`, wherever it is by now.
    func take(_ at: CGPoint) {
        if let spring {
            pose = spring.at(CGFloat(CACurrentMediaTime() - started))
            stop()
            place(pose)
        }
        (held, from, down, finger, speed) = (true, pose, at, at, CardPose())
    }

    func follow(_ at: CGPoint) {
        finger = at
        guard context != nil else { return }
        pose = from.held(down, at, page: page)
        place(pose)
    }

    /// Let go at `speed`: into its cover, or back to the whole screen.
    func letGo(into: Bool, speed: CGPoint) {
        (held, self.into) = (false, into)
        // UIKit has not started it yet; it runs once it does.
        guard context != nil else { return }
        self.speed = from.heldSpeed(down, finger, speed, page: page)
        run()
    }

    // MARK: the card

    private func lay(_ c: UIViewControllerContextTransitioning) {
        context = c
        let box = c.containerView
        guard let to = c.view(forKey: .to), let old = c.view(forKey: .from) else { return }
        if let shown = c.viewController(forKey: .to) { to.frame = c.finalFrame(for: shown) }
        (over, under) = pop ? (old, to) : (to, old)
        guard let over, let under else { return }
        box.backgroundColor = UIColor(Theme.shared.look.paper)
        if pop { box.insertSubview(under, at: 0) } else { box.addSubview(over) }
        for v in [over, under] { v.layoutIfNeeded() }

        page = box.bounds.size
        whole = CardPose(0, 0, page.width, page.height)
        if let seat {
            let place = seat.place(on: under)
            cover = CardPose(place, melt: 1)
            if art == nil { art = under.resizableSnapshotView(from: place, afterScreenUpdates: true, withCapInsets: .zero) }
        } else { cover = whole.faded(Stage.shared.zoomUnder) }

        shade.isUserInteractionEnabled = false
        shade.layer.backgroundColor = UIColor(Theme.shared.look.paper).cgColor
        shade.layer.cornerCurve = .continuous
        (shade.layer.shadowColor, shade.layer.shadowRadius, shade.layer.shadowOffset) = (UIColor.black.cgColor, 18, CGSize(width: 0, height: 8))
        card.layer.cornerCurve = .continuous
        card.clipsToBounds = true
        card.autoresizesSubviews = false
        box.addSubview(shade)
        box.addSubview(card)
        card.addSubview(over)
        if let art {
            art.isUserInteractionEnabled = false
            (art.layer.anchorPoint, art.layer.position) = (.zero, .zero)
            art.layer.bounds.size = CGSize(width: cover.width, height: cover.height)
            card.addSubview(art)
        }
        pose = pop ? whole : cover
        place(pose)
        seat?.lend(true)
    }

    /// Everything on the screen for one pose.
    private struct Drawn {
        var bounds = CGRect.zero, middle = CGPoint.zero, corner: CGFloat = 0, shadow: Float = 0, opacity: Float = 1
        var page = CATransform3DIdentity, art = CATransform3DIdentity, under = CATransform3DIdentity, seen: Float = 0
    }

    private func drawn(_ p: CardPose) -> Drawn {
        var d = Drawn()
        let stage = Stage.shared
        // The card shows the page's top left, as wide as the card is (or as high, on a screen on its side).
        let scale = max(0.001, tall ? p.width / page.width : p.height / page.height)
        let lifted = smooth((page.width - p.width) / page.width, 0, 0.06)
        let melt = seat == nil ? 0 : min(1, max(0, p.melt))
        // Never less of the page than the cover's own shape, nor more than there is of it.
        let width = min(tall ? p.width : max(p.width, p.height * cover.width / cover.height), page.width * scale)
        let height = min(tall ? max(p.height, p.width * cover.height / cover.width) : p.height, page.height * scale)
        d.bounds = CGRect(x: 0, y: 0, width: width, height: height)
        d.middle = CGPoint(x: p.left + width / 2, y: p.top + height / 2)
        d.corner = min(stage.zoomCorner * lifted * (1 - melt) + (seat?.radius ?? 0) * melt, min(width, height) / 2)
        d.shadow = Float(0.3 * lifted * (1 - melt))
        d.page = CATransform3DScale(CATransform3DMakeTranslation(-(1 - scale) * page.width / 2, -(1 - scale) * page.height / 2, 0), scale, scale, 1)
        guard seat != nil else {
            d.opacity = Float(1 - smooth(p.melt, 0, 1))
            return d
        }
        // Over the page's own picture it comes in at that picture's size, so the two are one, and only once it hides it
        // does it take the cover's.
        let larger = 1 + (tall ? deeper : 0) / page.width * (1 - smooth(melt, stage.zoomMeltTo, 1))
        let fit = tall ? width / cover.width * larger : height / cover.height
        d.art = CATransform3DScale(CATransform3DMakeTranslation(tall ? (width - cover.width * fit) / 2 : 0, 0, 0), fit, fit, 1)
        d.seen = Float(smooth(melt, stage.zoomMeltFrom, stage.zoomMeltTo))
        if !bleeds {
            let away = min(1, max(0, (page.width - p.width) / max(1, page.width - cover.width))), s = stage.zoomUnder + (1 - stage.zoomUnder) * away
            d.under = CATransform3DMakeScale(s, s, 1)
        }
        return d
    }

    /// Each layer's part in it: a layer, what of it, and its value in a pose.
    private var parts: [(CALayer?, String, (Drawn) -> Any)] {
        [(card.layer, "bounds", { NSValue(cgRect: $0.bounds) }), (card.layer, "position", { NSValue(cgPoint: $0.middle) }), (card.layer, "cornerRadius", { $0.corner }),
         (shade.layer, "bounds", { NSValue(cgRect: $0.bounds) }), (shade.layer, "position", { NSValue(cgPoint: $0.middle) }), (shade.layer, "cornerRadius", { $0.corner }), (shade.layer, "shadowOpacity", { $0.shadow }),
         (over?.layer, "transform", { NSValue(caTransform3D: $0.page) }), (under?.layer, "transform", { NSValue(caTransform3D: $0.under) }),
         (art?.layer, "transform", { NSValue(caTransform3D: $0.art) }), (art?.layer, "opacity", { $0.seen }),
         (seat == nil ? card.layer : nil, "opacity", { $0.opacity }), (seat == nil ? shade.layer : nil, "opacity", { $0.opacity })]
    }

    private func place(_ p: CardPose) {
        let d = drawn(p)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for (layer, key, value) in parts { layer?.setValue(value(d), forKey: key) }
        CATransaction.commit()
    }

    /// The rest of the way by itself.
    private func run() {
        let landing = into && seat != nil
        let end: CardPose
        if !into { end = whole }
        else if landing { end = cover }
        else { end = pose.faded(Stage.shared.zoomUnder) }
        let spring = CardSpring(from: pose, speed: speed, end: end, tall: tall, ahead: landing ? 2.1 : 1)
        var way: [Drawn] = [], t: CGFloat = 0
        let step: CGFloat = 1 / 120
        while t < 2, spring.at(t).off(end) > 0.4 || spring.speed(at: t).off(CardPose()) > 20 {
            way.append(drawn(spring.at(t)))
            t += step
        }
        way.append(drawn(end))
        // A page opened is drawn for the first time now, however long that takes: the spring starts after it.
        if !pop { CATransaction.flush() }
        (self.spring, started) = (spring, CACurrentMediaTime())
        runs += 1
        let run = runs
        CATransaction.begin()
        CATransaction.setCompletionBlock { [self] in if run == runs { arrive(end) } }
        for (layer, key, value) in parts {
            guard let layer else { continue }
            let a = CAKeyframeAnimation(keyPath: key)
            a.values = way.map(value)
            a.duration = CFTimeInterval(step) * CFTimeInterval(max(1, way.count - 1))
            a.beginTime = layer.convertTime(started, from: nil)
            a.preferredFrameRateRange = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
            (a.fillMode, a.isRemovedOnCompletion) = (.both, false)
            layer.add(a, forKey: "zoom.\(key)")
        }
        CATransaction.commit()
    }

    private func stop() {
        runs += 1
        spring = nil
        for (layer, key, _) in parts { layer?.removeAnimation(forKey: "zoom.\(key)") }
    }

    private func arrive(_ end: CardPose) {
        stop()
        pose = end
        place(end)
        seat?.lend(false)
        // The cover is drawn in its place again before the card on it goes.
        if into && seat != nil { DispatchQueue.main.asyncAfter(deadline: .now() + 0.034) { self.finish() } } else { finish() }
    }

    private func finish() {
        guard let context else { return }
        self.context = nil
        if let over { context.containerView.addSubview(over) }
        for v in [over, under] { v?.layer.transform = CATransform3DIdentity }
        for v in [card, shade] { v.removeFromSuperview() }
        // A page opened and taken back: it is there first, and leaves in the same frame.
        let leaves = !pop && into
        if interactive { if into { context.finishInteractiveTransition() } else { context.cancelInteractiveTransition() } }
        context.completeTransition(pop ? into : true)
        done(leaves)
    }
}
