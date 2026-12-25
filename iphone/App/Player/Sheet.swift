import Observation
import SwiftUI

/// The player as a sheet over the app: one number, `progress`, from 0 (only the mini player showing) to 1 (the
/// player filling the screen), and every part of the way is drawn from it. The sheet's edge travels between the
/// mini player's top and the screen's, and the cover grows out of the mini player's into the sleeve, or out of the
/// page's own where the page under the player shows the same one. A drag sets the number, so it all follows the finger and holds where it is held; let go, it carries on at the finger's
/// speed. Closing is the same way back.
@MainActor @Observable
final class PlayerSheet {
    static let shared = PlayerSheet()

    let progress = Mover(0)
    /// What it was last asked to be, not where it happens to be: a drag moves it without meaning anything by it.
    private(set) var isOpen = false
    /// On screen at all. What ticks or reaches outside the player runs only while it is.
    private(set) var shown = false
    /// It stands open, over everything.
    private(set) var stands = false

    /// The mini player's cover and its top, on the screen; none while there is no mini player.
    var miniCover = CGRect.zero
    @ObservationIgnored var miniTop: CGFloat = 0
    /// The lyrics' small cover, in the open player's own place.
    var panelCover = CGRect.zero
    /// The whole screen.
    @ObservationIgnored var screen = CGSize.zero
    /// The panel on screen has a cover for the mini player's to fly to.
    var fliesCover = true

    /// The covers of the headed pages on screen, the one in front last.
    @ObservationIgnored private var pages: [PageCover] = []
    /// The player shows its sleeve upright, so a page's cover can grow into it.
    @ObservationIgnored var meetsPage = false
    /// The page's cover this move goes out of or back into; nil: the mini player's.
    private(set) var page: PageCover?

    /// The flying cover is the only one drawn.
    var coverInFlight: Bool { fliesCover && (miniCover != .zero || page != nil) && progress.value > 0 && progress.value < 1 }
    /// How far the sheet's edge goes.
    var travel: CGFloat { max(1, miniTop > 0 ? miniTop : screen.height) }

    private static let closeEase = [0.32, 0.94, 0.60, 1]
    /// Closing docks quicker than opening rises.
    private static let closeShare = 0.7, closeStiffer = 2.1
    /// A release faster than this goes the way it was flicked, points a second; slower, a drag that has come this
    /// share of the way finishes the move it began.
    private static let flick: CGFloat = 340, commit: CGFloat = 0.15

    func open() { go(1) }
    func close() { go(0) }

    /// A headed page came on screen, or left it.
    func stands(_ cover: PageCover, on: Bool) {
        pages.removeAll { $0 === cover }
        if on { pages.append(cover) }
    }

    // MARK: under a finger

    @ObservationIgnored private var from: CGFloat = 0
    @ObservationIgnored private var began: CGFloat = 0
    @ObservationIgnored private(set) var held = false

    /// A finger moved it `d` points towards putting it away since the drag began.
    func drag(_ d: CGFloat) {
        if !held {
            held = true
            (from, began) = (progress.value > 0.5 ? 1 : 0, progress.value)
            show()
        }
        progress.snap(min(1, max(0, began - d / travel)))
    }

    /// The finger let go at `velocity`, points a second towards putting it away.
    func release(_ velocity: CGFloat) {
        guard held else { return }
        held = false
        let moved = progress.value - from
        let to: CGFloat = velocity < -Self.flick ? 1 : velocity > Self.flick ? 0 : moved > Self.commit ? 1 : moved < -Self.commit ? 0 : from
        let speed = -velocity / travel
        go(to, speed: to == 1 ? max(0, speed) : min(0, speed))
    }

    private func show() {
        // Chosen where the move sets out, and kept if a finger catches it on the way.
        if progress.value == 0 || progress.value == 1 {
            let front = meetsPage ? pages.last { $0.shows } : nil, same = front?.holds(SleeveDeck.shared.here.song) == true ? front : nil
            if page !== same { page = same }
        }
        if stands { stands = false }
        if !shown { shown = true }
    }

    private func go(_ to: CGFloat, speed: CGFloat = 0) {
        if isOpen != (to == 1) { isOpen = to == 1 }
        guard progress.value != to || progress.moves else { return settled(to) }
        show()
        let there = { [weak self] () -> Void in self?.settled(to) }
        if speed != 0 {
            progress.spring(to, stiffness: Stage.shared.settle * (to == 0 ? Self.closeStiffer : 1), speed: speed, rest: to == 0 ? 0.004 : 0.001, done: there)
        } else if to == 1 {
            progress.glide(1, done: there)
        } else {
            progress.glide(0, ms: Stage.shared.moveMs * Self.closeShare, curve: Self.closeEase, done: there)
        }
    }

    private func settled(_ to: CGFloat) {
        if shown != (to == 1) { shown = to == 1 }
        if stands != (to == 1) { stands = to == 1 }
    }
}

/// The player over the app, put together once and kept, so opening it only moves it.
struct PlayerLayer: View {
    let push: (Route) -> Void
    @State private var warm = false

    var body: some View {
        // A jam has a queue to show, and a way out, before its host plays anything.
        let sheet = PlayerSheet.shared, stands = Nori.shared.now.song != nil || Nori.shared.now.jam
        ZStack {
            Dimmed()
            if warm || sheet.shown, stands {
                Player(push: push)
                    .modifier(Parked())
                    .allowsHitTesting(sheet.isOpen)
                    .accessibilityHidden(!sheet.isOpen)
                    .accessibilityAction(.escape) { sheet.close() }
            }
        }
        .onGeometryChange(for: CGSize.self) { p in CGSize(width: p.size.width + p.safeAreaInsets.leading + p.safeAreaInsets.trailing, height: p.size.height + p.safeAreaInsets.top + p.safeAreaInsets.bottom) } action: { sheet.screen = $0 }
        .task(id: !stands) {
            // Once the app stands and has nothing else to do.
            guard stands, !warm else { return }
            try? await Task.sleep(for: .milliseconds(600))
            warm = true
        }
        .onChange(of: stands) { if !stands { sheet.close() } }
    }

    private struct Dimmed: View {
        var body: some View {
            let sheet = PlayerSheet.shared
            // Under a cover both share, the page only fades: darkened, it would flash as it comes back.
            Color.black.opacity(sheet.page == nil ? 0.45 * sheet.progress.value : 0).ignoresSafeArea().allowsHitTesting(false)
        }
    }

    /// Put away, nothing of it is drawn.
    private struct Parked: ViewModifier {
        func body(content: Content) -> some View { content.opacity(PlayerSheet.shared.shown ? 1 : 0) }
    }
}

/// The player's shelf, its page and controls: up from the mini player's top with rounded corners, there almost
/// at once and never above the cover.
struct Shelf: ViewModifier {
    /// The cover's own way: it never fades.
    var solid = false
    var on = true

    /// Open, the page reaches past the glass: burn-in protection moves it.
    private struct Top: Shape {
        let radius: CGFloat, reach: CGFloat
        func path(in rect: CGRect) -> Path {
            UnevenRoundedRectangle(topLeadingRadius: radius, topTrailingRadius: radius, style: .continuous).path(in: rect.insetBy(dx: -reach, dy: -reach))
        }
    }

    static func corner(_ t: CGFloat) -> CGFloat { min(14, 14 * (1 - t) * 4) }

    func body(content: Content) -> some View {
        let sheet = PlayerSheet.shared, t = on ? sheet.progress.value : 1, r = Self.corner(t)
        content
            .clipShape(Top(radius: r, reach: t < 1 ? 0 : Awake.reach))
            .opacity(solid ? 1 : min(1, t / 0.1))
            .offset(y: sheet.travel * (1 - t))
    }
}

/// The same out of a page's own cover. The two pages are one color, so nothing slides over the other: the player's
/// comes up where it lies, its wash kept under the cover's foot, and the controls rise in front of it.
struct PageShelf: ViewModifier {
    let on: Bool
    /// The cover's foot at `t`, and at rest; nil: these are the controls.
    var foot: ((CGFloat) -> CGFloat)?
    var rest: CGFloat = 0

    /// How much of the player's page hides the page under it: that one comes in while the controls still leave.
    static func covers(_ t: CGFloat) -> CGFloat { smooth(t, 0, 0.85) }

    func body(content: Content) -> some View {
        let sheet = PlayerSheet.shared, t = on ? sheet.progress.value : 1, h = max(sheet.screen.height, rest + 1)
        content
            .scaleEffect(x: 1, y: t < 1 ? foot.map { (h - $0(t)) / (h - rest) } ?? 1 : 1, anchor: .bottom)
            .offset(y: foot == nil ? sheet.travel * (1 - t) : 0)
            .opacity(foot == nil ? smooth(t, 0.35, 0.75) : Self.covers(t))
    }
}

extension View {
    /// Drags up and down here move the player: up from the mini player, down from the open one. `across` hears
    /// a sideways drag instead.
    func dragsSheet(_ on: Bool = true, across: ((DragGesture.Value, Bool) -> Void)? = nil) -> some View { modifier(DragsSheet(on: on, across: across)) }
}

private struct DragsSheet: ViewModifier {
    let on: Bool
    let across: ((DragGesture.Value, Bool) -> Void)?
    @State private var way: Way?
    @GestureState private var down = false

    func body(content: Content) -> some View {
        content.gesture(
            DragGesture(minimumDistance: 9, coordinateSpace: .global)
                .updating($down) { _, s, _ in s = true }
                .onChanged { g in
                    let sheet = PlayerSheet.shared
                    if way == nil {
                        way = across == nil ? .down : g.way
                        // Only a drag it can go: down from open, up from put away.
                        if way == .down, sheet.progress.value >= 1 ? g.translation.height < 0 : sheet.progress.value <= 0 && g.translation.height > 0 { return way = nil }
                    }
                    if way == .down { sheet.drag(g.translation.height) } else { across?(g, false) }
                }
                .onEnded { g in
                    if way == .down { PlayerSheet.shared.release(g.velocity.height) } else if way == .across { across?(g, true) }
                    way = nil
                },
            isEnabled: on
        )
        // A drag the system took away ends where it was.
        .onChange(of: down) { if !down, way == .down, PlayerSheet.shared.held { PlayerSheet.shared.release(0); way = nil } }
    }
}
