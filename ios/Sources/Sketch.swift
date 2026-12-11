import UIKit

/// The core's sketch and timing for a page. Only a slow read needs a view and layers.
final class PageSketch {
    private let after: TimeInterval
    let ease: TimeInterval
    fileprivate let pass: TimeInterval
    fileprivate let parts: [(p: Int, a: Int)]

    init?(_ kind: Int32) {
        guard let d = takenJSON(nori_ios_sketch(kind)) as? [String: Any], let parts = d["parts"] as? [[String: Int]] else { return nil }
        let ms = { (k: String) in TimeInterval(d[k] as? Int ?? 0) / 1000 }
        after = ms("after")
        pass = ms("pass")
        ease = ms("ease")
        self.parts = parts.map { ($0["p"] ?? 3, $0["a"] ?? 0) }
    }

    private var waiting: DispatchWorkItem?
    private weak var sketch: SketchView?

    /// Consecutive edits share the wait until something can take the sketch's place.
    func wait(in page: UIView, below heading: UIView? = nil, look: PageLook) {
        guard waiting == nil, sketch == nil else { return }
        let work = DispatchWorkItem { [weak self, weak page, weak heading] in
            guard let self, let page else { return }
            self.waiting = nil
            let s = SketchView(self, look: look)
            self.sketch = s
            let head = heading ?? (page as? UITableView)?.tableHeaderView
            let top = head.map { $0.convert($0.bounds, to: page).maxY } ?? 0
            s.frame = CGRect(x: 0, y: top, width: page.bounds.width, height: max(0, page.bounds.height - top))
            s.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            s.alpha = 0
            page.addSubview(s)
            UIView.animate(withDuration: Motion.plain ? 0 : self.ease) { s.alpha = 1 }
        }
        waiting = work
        DispatchQueue.main.asyncAfter(deadline: .now() + after, execute: work)
    }

    /// Fade only the arriving content. A title, search field or filter already on screen stays put.
    func finish(_ content: @autoclosure () -> [UIView] = []) {
        waiting?.cancel()
        waiting = nil
        guard let s = sketch else { return }
        sketch = nil
        guard !Motion.plain else { return s.removeFromSuperview() }
        var arriving = content()
        if let table = s.superview as? UITableView {
            table.layoutIfNeeded()
            arriving += table.visibleCells
            for section in Set(table.indexPathsForVisibleRows?.map { $0.section } ?? []) {
                if let header = table.headerView(forSection: section) { arriving.append(header) }
            }
        }
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = 0
        fade.duration = ease
        for view in arriving { view.layer.add(fade, forKey: "answer") }
        UIView.animate(withDuration: ease, delay: 0, options: .beginFromCurrentState, animations: {
            s.alpha = 0
        }, completion: { _ in s.removeFromSuperview() })
    }
}

/// A loading page's placeholders, as the core sketches it (`nori_ios_sketch`): plates in the page's quiet
/// ink where its items will stand, each with its real shape. Unless the system reduces motion, one band of
/// a lighter ink crosses them every pass: a single gradient masked to the plates, moved by Core Animation.
private final class SketchView: UIView {
    private let pattern: PageSketch
    private let sheen = CAGradientLayer()
    private let plates = CAShapeLayer()
    private let stencil = CAShapeLayer()

    init(_ pattern: PageSketch, look: PageLook) {
        self.pattern = pattern
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        clipsToBounds = true
        plates.fillColor = look.veil(0.08).cgColor
        layer.addSublayer(plates)
        let band = look.veil(0.13)
        sheen.colors = [band.withAlphaComponent(0).cgColor, band.cgColor, band.withAlphaComponent(0).cgColor]
        sheen.startPoint = CGPoint(x: 0, y: 0.5)
        sheen.endPoint = CGPoint(x: 1, y: 0.5)
        stencil.fillColor = UIColor.black.cgColor
        sheen.mask = stencil
        if !Motion.plain { layer.addSublayer(sheen) }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func layoutSubviews() {
        super.layoutSubviews()
        let path = shapes(width: bounds.width)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        plates.frame = bounds
        plates.path = path
        let band = bounds.width * 0.6
        sheen.frame = CGRect(x: -band, y: 0, width: band, height: bounds.height)
        stencil.frame = CGRect(x: band, y: 0, width: bounds.width, height: bounds.height)
        stencil.path = path
        CATransaction.commit()
        guard !Motion.plain, sheen.animation(forKey: "pass") == nil, bounds.width > 0 else { return }
        // The band moves across; its stencil (its mask) moves back as far, so the plates it shows stay put.
        let travel = bounds.width + band
        let move = CABasicAnimation(keyPath: "position.x")
        move.byValue = travel
        move.duration = pattern.pass
        move.repeatCount = .infinity
        sheen.add(move, forKey: "pass")
        let hold = CABasicAnimation(keyPath: "position.x")
        hold.byValue = -travel
        hold.duration = pattern.pass
        hold.repeatCount = .infinity
        stencil.add(hold, forKey: "pass")
    }

    /// The plates' outlines across `width`, top to bottom, cut at the view's foot.
    private func shapes(width w: CGFloat) -> CGPath {
        let path = CGMutablePath()
        let g = Space.gutter
        var y: CGFloat = 8
        let shares: [CGFloat] = [0.62, 0.46, 0.74, 0.54, 0.68, 0.4, 0.58, 0.7]
        func plate(_ r: CGRect, _ radius: CGFloat) { path.addRoundedRect(in: r, cornerWidth: min(radius, r.width / 2), cornerHeight: min(radius, r.height / 2)) }
        func bar(_ x: CGFloat, _ top: CGFloat, _ width: CGFloat, _ height: CGFloat = 9) { plate(CGRect(x: x, y: top, width: max(width, 8), height: height), height / 2) }
        func card(_ x: CGFloat, _ top: CGFloat, _ side: CGFloat, round: Bool, _ i: Int) {
            plate(CGRect(x: x, y: top, width: side, height: side), round ? side / 2 : Radius.cover)
            bar(x, top + side + 11, side * (shares[i % 8] + 0.2))
            bar(x, top + side + 27, side * shares[(i + 3) % 8] * 0.7, 8)
        }
        for (p, a) in pattern.parts where y < bounds.height {
            switch p {
            case 0:
                let side = min(w - 2 * g, 260)
                plate(CGRect(x: (w - side) / 2, y: y, width: side, height: side), a == 1 ? side / 2 : Radius.card)
                y += side + 18
                bar(w * 0.2, y, w * 0.6, 16)
                bar(w * 0.32, y + 26, w * 0.36, 11)
                y += 64
            case 1:
                bar(g, y + 10, w * 0.36, 13)
                y += 40
                var x = g
                for i in 0..<6 where x < w {
                    card(x, y, ShelfCell.print, round: a == 1, i)
                    x += ShelfCell.print + 12
                }
                y += ShelfCell.print + 44 + 20
            case 2:
                let side = (w - 2 * g - 12) / 2
                var i = 0
                while y < bounds.height {
                    card(g, y, side, round: a == 1, i)
                    card(g + side + 12, y, side, round: a == 1, i + 1)
                    y += side + 44 + 12
                    i += 2
                }
            default:
                var i = 0
                while y < bounds.height {
                    var x = g
                    switch a {
                    case 0, 1: plate(CGRect(x: x, y: y + 6, width: 44, height: 44), a == 1 ? 22 : Radius.cover); x += 56
                    case 2: bar(x + 4, y + 23, 14, 9); x += 36
                    default: break
                    }
                    let room = w - x - g - 40
                    if a == 3 {
                        bar(x, y + 23, room * shares[i % 8], 10)
                    } else {
                        bar(x, y + 15, room * shares[i % 8], 10)
                        bar(x, y + 32, room * shares[(i + 3) % 8] * 0.6, 8)
                    }
                    y += 56
                    i += 1
                }
            }
        }
        return path
    }
}
