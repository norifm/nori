import SwiftUI

/// What the settings ask of the screen, by the core's rules: kept on, its clock put away, and moved and
/// dimmed by burn-in protection while it is kept on. Read again only as something it goes by changes.
@MainActor @Observable
final class Awake {
    static let shared = Awake()

    private(set) var hidesBar = false
    /// Burn-in protection is at work: the page is drawn moved by `drift` and `dim` of its light is off.
    private(set) var protecting = false
    private(set) var drift = CGSize.zero
    private(set) var dim = 0.0
    /// How far the drift reaches, so the paper behind can run past the glass (`nori_look::burn_in::REACH_DP`).
    static let reach: CGFloat = 6

    @ObservationIgnored var wide = false { didSet { if wide != oldValue { read() } } }
    /// The lyrics are on the screen.
    @ObservationIgnored var lyrics = false { didSet { if lyrics != oldValue { read() } } }
    @ObservationIgnored private var active = true
    @ObservationIgnored private var dimAfter: Double?
    @ObservationIgnored private var dimBy = 0.0
    @ObservationIgnored private var since: Int64 = 0
    @ObservationIgnored private var moving: Task<Void, Never>?
    @ObservationIgnored private var dimming: Task<Void, Never>?
    @ObservationIgnored private var charger: NSObjectProtocol?

    func read() {
        let charging = [.charging, .full].contains(UIDevice.current.batteryState)
        guard case .success(let value) = Ask.screen(wide: wide, charging: charging, lyrics: lyrics).send(), let s = value as? [String: Any] else { return }
        watchCharger(s["watchesCharging"] as? Bool == true)
        UIApplication.shared.isIdleTimerDisabled = s["awake"] as? Bool == true
        if hidesBar != (s["hideBar"] as? Bool == true) { hidesBar.toggle() }
        dimAfter = (s["dimAfterMs"] as? Double).map { $0 / 1000 }
        dimBy = s["dim"] as? Double ?? 0
        protect(s["protecting"] as? Bool == true)
    }

    /// The app came to the front or left it: nothing runs while it is away.
    func sceneActive(_ on: Bool) {
        active = on
        if on { read() } else { protect(protecting) }
    }

    /// The screen was touched: its light comes back.
    func touched() {
        guard protecting else { return }
        if dim > 0 { withAnimation(.easeOut(duration: 0.18)) { dim = 0 } }
        dimming?.cancel()
        guard active, let after = dimAfter else { return }
        dimming = Task {
            try? await Task.sleep(for: .seconds(after))
            if !Task.isCancelled { withAnimation(.easeInOut(duration: 0.8)) { self.dim = self.dimBy } }
        }
    }

    private func protect(_ on: Bool) {
        if on, !protecting { since = Self.now }
        if protecting != on { protecting = on }
        guard on, active else {
            moving?.cancel()
            dimming?.cancel()
            (moving, dimming) = (nil, nil)
            if !on { (drift, dim) = (.zero, 0) }
            return
        }
        touched()
        guard moving == nil else { return }
        moving = Task {
            while !Task.isCancelled {
                guard case .success(let value) = Ask.drift(now: Self.now, since: since).send(), let d = value as? [String: Double] else { return }
                withAnimation(.easeInOut(duration: 1.2)) { drift = CGSize(width: d["x"] ?? 0, height: d["y"] ?? 0) }
                try? await Task.sleep(for: .milliseconds(max(1000, d["nextMs"] ?? 60000)))
            }
        }
    }

    /// The charger is watched only for a setting that asks about it.
    private func watchCharger(_ on: Bool) {
        guard on != (charger != nil) else { return }
        UIDevice.current.isBatteryMonitoringEnabled = on
        if on {
            charger = NotificationCenter.default.addObserver(forName: UIDevice.batteryStateDidChangeNotification, object: nil, queue: .main) { _ in MainActor.assumeIsolated { Awake.shared.read() } }
            read()
        } else {
            charger.map(NotificationCenter.default.removeObserver)
            charger = nil
        }
    }

    private static var now: Int64 { Int64(Date().timeIntervalSince1970 * 1000) }
}

/// The app's window under burn-in protection, and its clock put away where the settings say.
struct Protected: ViewModifier {
    func body(content: Content) -> some View {
        let awake = Awake.shared
        content
            .offset(awake.drift)
            .overlay { if awake.dim > 0 { Color.black.opacity(awake.dim).ignoresSafeArea().allowsHitTesting(false) } }
            .statusBarHidden(awake.hidesBar)
            .onGeometryChange(for: Bool.self) { $0.size.width > $0.size.height } action: { Awake.shared.wide = $0 }
            .onChange(of: Nori.shared.changes.settings, initial: true) { Awake.shared.read() }
            .onChange(of: Nori.shared.stage) { Awake.shared.read() }
    }
}

/// Tells of every touch on the window without taking any.
final class TouchTeller: UIGestureRecognizer, UIGestureRecognizerDelegate {
    override init(target: Any?, action: Selector?) {
        super.init(target: target, action: action)
        cancelsTouchesInView = false
        delaysTouchesEnded = false
        delegate = self
    }
    override func touchesBegan(_ touches: Set<UITouch>, with _: UIEvent) {
        Awake.shared.touched()
        Turns.pressed = touches.first?.location(in: nil)
        // Followed to its end only where a loop has to know.
        if PlayerSheet.shared.shown, SleeveLoop.shared.present { SleeveLoop.shared.touching = true } else { state = .failed }
    }
    override func touchesEnded(_: Set<UITouch>, with event: UIEvent) { lifted(event) }
    override func touchesCancelled(_: Set<UITouch>, with event: UIEvent) { lifted(event) }
    /// The last finger left.
    private func lifted(_ event: UIEvent) {
        guard event.allTouches?.allSatisfy({ $0.phase == .ended || $0.phase == .cancelled }) ?? true else { return }
        if SleeveLoop.shared.touching { SleeveLoop.shared.touching = false }
        state = .failed
    }
    func gestureRecognizer(_: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith _: UIGestureRecognizer) -> Bool { true }
}
