import SwiftUI

/// The place in the song: the played part in ink, the rest at 22 %, the mixes into and out of it at 45 %, the playhead in the
/// accent, the times under it. The core paces it (`nori_ios_pace`): drawn where the song is, half a point at a
/// time, gliding over a jump while the times cross-fade. Held it thickens; the song seeks on letting go.
struct SeekBar: View {
    let now: Now
    let shown: Bool
    let mix: Now.Mix?
    let mixOpen: Bool
    let toggleMix: () -> Void
    @Environment(\.look) private var look

    private var total: Int { (now.song?.seconds ?? 0) * 1000 }
    private var live: Bool { now.song?.station == true }
    private var seekable: Bool { total > 0 && !live && (!now.jam || Nori.shared.jam?.seek != 0) }

    var body: some View {
        ZStack {
            if live {
                VStack(spacing: 2) {
                    if let problem { Text(problem).type(13).foregroundStyle(Color.wrong).frame(maxWidth: .infinity, alignment: .leading) }
                    if let waits { Text(waits).type(13).foregroundStyle(look.soft).frame(maxWidth: .infinity, alignment: .leading) }
                    Text(Say.live).type(14, .semibold, most: 20).foregroundStyle(look.lit).frame(maxWidth: .infinity).frame(minHeight: 32)
                }
                .frame(minHeight: 50)
                .accessibilityElement(children: .ignore).accessibilityLabel(Say.position).accessibilityValue(Say.live)
            } else if let sleeps = now.sleepAt, shown, problem == nil, waits == nil {
                // The minutes left change once a minute, counted back from its end.
                TimelineView(.periodic(from: sleeps.addingTimeInterval(-60 * ceil(max(0, sleeps.timeIntervalSinceNow) / 60)), by: 60)) { at in
                    bar(.init(words: LF("Sleep · %lld min", max(1, Int(ceil(sleeps.timeIntervalSince(at.date) / 60 - 0.01))))))
                }
            } else {
                let status = problem.map { SeekView.Middle(words: $0, wrong: true) }
                    ?? (waits ?? (now.sleepEnds ? L("Sleep · end of track") : nil)).map { SeekView.Middle(words: $0) }
                let button = status == nil && (mix != nil || mixOpen)
                bar(status ?? .init(words: now.mixing && !button ? Say.mixing.uppercased() : "", spaced: true))
                if button {
                    // Reserve the area below the line for Mix. Keep its touch target above the transport.
                    MixButton(live: mix?.live == true, open: mixOpen, action: toggleMix)
                        .padding(.horizontal, 60).offset(y: 23)
                }
            }
        }
    }

    /// Why the music stopped, and what it waits for: said between the times while it lasts.
    private var problem: String? { Nori.shared.problem.map(Say.playbackError) }
    private var waits: String? { now.bridging ? L("Playing downloads until you’re online") : Nori.shared.serverWaits ? Say.waitingForServer : nil }

    private func bar(_ middle: SeekView.Middle) -> some View { Bar(now: now, total: total, look: look, shown: shown, seekable: seekable, words: middle).frame(height: 50) }

    private struct Bar: UIViewRepresentable {
        let now: Now, total: Int, look: Look, shown: Bool, seekable: Bool, words: SeekView.Middle
        func makeUIView(context: Context) -> SeekView { SeekView() }
        func updateUIView(_ v: SeekView, context: Context) { v.show(now, total: total, look: look, shown: shown, seekable: seekable, words: words) }
    }
}

/// UIKit's, as it is drawn several times a second and nothing round it should be.
final class SeekView: UIView {
    private let track = CALayer(), mixIn = CALayer(), mixOut = CALayer(), played = CALayer(), head = CALayer()
    private let left = UILabel(), right = UILabel(), leftWas = UILabel(), rightWas = UILabel(), middle = UILabel()
    private var now = Now(), total = 0, look = Look(NoriPalette()), shown = false
    private var pace: OpaquePointer?, reduced = false
    private var timer: Timer?, link: CADisplayLink?
    private var last = CACurrentMediaTime()
    /// Where a finger holds it, and where one let go until the song is there.
    private var held: CGFloat?, sent: (at: CGFloat, since: Date)?
    private var bar: CGFloat = 0

    private static let strip: CGFloat = 34, thick: CGFloat = 7.3, thickHeld: CGFloat = 11

    override init(frame: CGRect) {
        super.init(frame: frame)
        isAccessibilityElement = true
        for l in [track, mixIn, mixOut, played, head] {
            l.cornerCurve = .circular
            layer.addSublayer(l)
        }
        for l in [mixIn, mixOut] { l.opacity = 0 }
        for l in [left, right, leftWas, rightWas, middle] { addSubview(l) }
        (right.textAlignment, rightWas.textAlignment, middle.textAlignment) = (.right, .right, .center)
        let hold = UILongPressGestureRecognizer(target: self, action: #selector(touched))
        hold.minimumPressDuration = 0
        addGestureRecognizer(hold)
        // Behind a locked screen nothing steps; back in front it goes on from where the song is.
        NotificationCenter.default.addObserver(self, selector: #selector(put), name: UIApplication.didEnterBackgroundNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(back), name: UIApplication.didBecomeActiveNotification, object: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    deinit {
        nori_ios_pace_free(pace)
        timer?.invalidate()
        link?.invalidate()
    }

    /// The strip a finger finds is taller than the line it draws.
    override func point(inside p: CGPoint, with _: UIEvent?) -> Bool { isUserInteractionEnabled && bounds.insetBy(dx: -10, dy: 0).contains(p) && p.y < Self.strip + 4 }

    /// What stands between the times: MIXING has its letters apart, and what went wrong is red.
    struct Middle: Equatable { var words = "", wrong = false, spaced = false }
    private var said = Middle()

    private func say() {
        middle.textColor = said.wrong ? UIColor(.wrong) : left.textColor
        middle.attributedText = NSAttributedString(string: said.words, attributes: said.spaced ? [.kern: 1.4] : [:])
    }

    func show(_ now: Now, total: Int, look: Look, shown: Bool, seekable: Bool, words: Middle) {
        let came = shown && !self.shown, jumped = now.song?.key != self.now.song?.key
        (self.now, self.total, self.shown) = (now, total, shown)
        isUserInteractionEnabled = seekable
        if look != self.look || left.font == nil { dress(look) }
        if said != words {
            said = words
            UIView.transition(with: middle, duration: 0.36, options: .transitionCrossDissolve) { self.say() }
        }
        if let s = sent, jumped || s.since.timeIntervalSinceNow < -3 || abs(CGFloat(now.position) / CGFloat(max(1, total)) - s.at) < 0.02 { sent = nil }
        let less = !Theme.shared.moves
        if pace == nil || less != reduced {
            nori_ios_pace_free(pace)
            reduced = less
            pace = nori_ios_pace(less ? 1 : 0, Float(traitCollection.displayScale))
            step(1)
        } else { step(came ? 1 : 0) }
        placeMixes()
    }

    private func dress(_ l: Look) {
        look = l
        CATransaction.begin()
        CATransaction.setAnimationDuration(Theme.shared.still ? 0 : Stage.shared.colorFadeMs / 1000)
        track.backgroundColor = UIColor(l[.on22]).cgColor
        for m in [mixIn, mixOut] { m.backgroundColor = UIColor(l[.on45]).cgColor }
        played.backgroundColor = UIColor(l[.on]).cgColor
        head.backgroundColor = UIColor(l[.accent]).cgColor
        CATransaction.commit()
        let font = Fonts.digits(11, .semibold)
        for t in [left, right, leftWas, rightWas, middle] { (t.font, t.textColor) = (font, UIColor(l[.onVariant])) }
        say()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let y = Self.strip, h: CGFloat = 16, w = bounds.width
        for l in [left, leftWas] { l.frame = CGRect(x: 0, y: y, width: 80, height: h) }
        for l in [right, rightWas] { l.frame = CGRect(x: w - 80, y: y, width: 80, height: h) }
        middle.frame = CGRect(x: 80, y: y, width: max(0, w - 160), height: h)
        draw(animated: false)
        placeMixes()
    }

    /// The bar, the played part and the playhead at `bar`, or where a finger has it.
    private func draw(animated: Bool) {
        let at = min(1, max(0, held ?? sent?.at ?? bar)), w = bounds.width, thick = held == nil ? Self.thick : Self.thickHeld
        let y = (Self.strip - thick) / 2, r = thick * (held == nil ? 0.7 : 1.45)
        CATransaction.begin()
        if animated { CATransaction.setAnimationDuration(0.18) } else { CATransaction.setDisableActions(true) }
        track.frame = CGRect(x: 0, y: y, width: w, height: thick)
        played.frame = CGRect(x: 0, y: y, width: w * at, height: thick)
        for m in [mixIn, mixOut] { m.frame = CGRect(x: m.frame.minX, y: y, width: m.frame.width, height: thick) }
        head.frame = CGRect(x: w * at - r, y: Self.strip / 2 - r, width: 2 * r, height: 2 * r)
        for l in [track, played, mixIn, mixOut] { l.cornerRadius = thick / 2 }
        head.cornerRadius = r
        CATransaction.commit()
    }

    /// Each mix grows from its end of the bar and goes back there.
    private func placeMixes() {
        let w = bounds.width, (into, out) = now.mixMarks
        CATransaction.begin()
        CATransaction.setAnimationDuration(Theme.shared.moves ? Stage.shared.moveMs / 1000 : 0)
        for (l, from, to) in [(mixIn, 0, into), (mixOut, out, 1)] {
            let r = CGRect(x: w * from, y: track.frame.minY, width: w * (to - from), height: track.frame.height)
            if l.frame != r { l.frame = r }
            l.opacity = to > from ? 1 : 0
        }
        CATransaction.commit()
    }

    private func words(_ at: Int64, _ rest: Int64) -> (String, String) { (Fmt.clock(ms: Int(at) * 1000), total > 0 ? "-" + Fmt.clock(ms: Int(rest) * 1000) : "") }

    /// Steps the core's pace and draws what it says; the next step when it asks for one.
    private func step(_ how: Int32) {
        // Behind a locked screen the music plays on, and a timer would go on with it.
        guard let pace, shown, window != nil || how == 1, UIApplication.shared.applicationState != .background else { return rest() }
        let t = CACurrentMediaTime(), gap = t - last
        last = t
        var s = NoriPaceStep()
        nori_ios_pace_step(pace, how, Int64(now.position), Int64(total), Float(gap > 0.1 && how == 0 && link != nil ? 0 : gap), Float(max(1, bounds.width * traitCollection.displayScale)), now.moving ? 1 : 0, Float(bar), &s)
        guard held == nil else { return rest() }
        bar = CGFloat(s.bar)
        draw(animated: false)
        if sent == nil {
            (left.text, right.text) = words(s.at_s, s.left_s)
            let fades = s.was_at_s >= 0
            if fades { (leftWas.text, rightWas.text) = words(s.was_at_s, s.was_left_s) }
            for l in [left, right] { l.alpha = fades ? CGFloat(s.fade) : 1 }
            for l in [leftWas, rightWas] { l.alpha = fades ? 1 - CGFloat(s.fade) : 0 }
        }
        if s.wait_ms < 0 { rest() } else if s.wait_ms == 0 { frames() } else {
            rest()
            let timer = Timer(timeInterval: Double(s.wait_ms) / 1000, repeats: false) { [weak self] _ in self?.step(0) }
            timer.tolerance = 0.004
            RunLoop.main.add(timer, forMode: .common)
            self.timer = timer
        }
    }

    private func frames() {
        timer?.invalidate()
        guard link == nil else { return }
        let l = CADisplayLink(target: self, selector: #selector(frameCame))
        l.add(to: .main, forMode: .common)
        link = l
    }

    @objc private func frameCame() { step(0) }

    @objc private func put() { rest() }

    @objc private func back() { step(1) }

    private func rest() {
        timer?.invalidate()
        link?.invalidate()
        (timer, link) = (nil, nil)
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil { rest() } else { step(1) }
    }

    @objc private func touched(_ g: UIGestureRecognizer) {
        let x = min(1, max(0, g.location(in: self).x / max(1, bounds.width)))
        switch g.state {
        case .began, .changed:
            if held == nil { Haptics.tap() }
            let first = held == nil
            held = x
            draw(animated: first)
            let at = Int(x * CGFloat(total))
            (left.text, right.text) = (Fmt.clock(ms: at), "-" + Fmt.clock(ms: max(0, total - at)))
        case .ended:
            held = nil
            seek(x)
        default:
            held = nil
            draw(animated: true)
            step(0)
        }
    }

    private func seek(_ x: CGFloat) {
        sent = (x, Date())
        bar = x
        let at = Int64(x * CGFloat(total))
        nori_ios_seek(at)
        if let pace {
            var s = NoriPaceStep()
            nori_ios_pace_step(pace, 2, at, Int64(total), 0, Float(max(1, bounds.width)), 0, Float(x), &s)
        }
        draw(animated: true)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in self?.step(0) }
    }

    // Worked out as VoiceOver asks: a value handed to SwiftUI would stay the one the player was last drawn with.

    /// Where the song is, or where it was just sent.
    private var place: Int {
        if let sent, sent.since.timeIntervalSinceNow > -3 { return Int(sent.at * CGFloat(total)) }
        return total > 0 ? min(total, max(0, now.position)) : max(0, now.position)
    }

    override var accessibilityLabel: String? { get { Say.position } set {} }
    override var accessibilityValue: String? { get { "\(Fmt.clock(ms: place)) / \(Fmt.clock(ms: total))" } set {} }
    override var accessibilityTraits: UIAccessibilityTraits { get { isUserInteractionEnabled ? [.adjustable, .updatesFrequently] : .updatesFrequently } set {} }
    override func accessibilityIncrement() { skip(15_000) }
    override func accessibilityDecrement() { skip(-15_000) }

    private func skip(_ ms: Int) {
        guard isUserInteractionEnabled, total > 0 else { return }
        seek(CGFloat(min(total, max(0, place + ms))) / CGFloat(total))
    }
}
