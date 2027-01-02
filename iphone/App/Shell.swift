import SwiftUI

@main
struct NoriApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        WindowGroup { Root() }
    }
}

final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(_: UIApplication, didFinishLaunchingWithOptions _: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        MainActor.assumeIsolated { Nori.shared.start() }
        CrashWatch.start()
        return true
    }

    func application(_: UIApplication, configurationForConnecting session: UISceneSession, options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let config = UISceneConfiguration(name: nil, sessionRole: session.role)
        config.delegateClass = SceneDelegate.self
        if let item = options.shortcutItem { MainActor.assumeIsolated { QuickActions.run(item.type) } }
        return config
    }

    func applicationDidReceiveMemoryWarning(_: UIApplication) { MainActor.assumeIsolated { Nori.shared.memoryWarning() } }
}

/// The app's window: the shell once a profile is saved, or the welcome; the questions, notices and links that
/// may come over either.
struct Root: View {
    private var nori: Nori { Nori.shared }
    @Environment(\.colorScheme) private var scheme
    @Environment(\.scenePhase) private var phase

    var body: some View {
        @Bindable var nori = Nori.shared
        let look = Theme.shared.look
        VStack(spacing: 0) {
            Toast()
            JamCalls()
            ZStack {
                look.paper.ignoresSafeArea()
                if nori.stage == .welcome || nori.signingIn { Welcome().transition(.opacity) } else if case .unopened(let name, let reason) = nori.stage { UnopenedPage(name: name, reason: reason).transition(.opacity) } else if nori.stage != .starting { Shell().transition(.opacity) }
            }
            .animation(Theme.shared.fade, value: nori.stage == .welcome || nori.signingIn)
            .wearing(look)
            .environment(\.locale, Locale(identifier: nori.language))
            .id(nori.language)
            .overlay { ThanksOverlay() }
        }
        .background(look.paper.ignoresSafeArea())
        .fullScreenCover(isPresented: $nori.asksSetup, onDismiss: nori.offerLatePairing) { SetupPages().modifier(SheetToast()) }
        .sheet(isPresented: $nori.asksToPair) { SyncUpgrade { nori.wanted = .pair("") } }
        .sheet(item: $nori.signIn) { SignInPage(ask: $0) }
        .sheet(item: $nori.pairing) { PairSheet(profile: $0) }
        .sheet(item: $nori.codeSignIn) { CodeSheet(ask: $0) }
        .modifier(SignInOffered())
        .alert(nori.question?.title ?? "", isPresented: Binding(get: { nori.question != nil }, set: { if !$0 { nori.question = nil } }), presenting: nori.question) { q in
            if !q.no.isEmpty { Button(q.no, role: .cancel, action: q.declined) }
            Button(q.yes, role: q.destructive ? .destructive : nil, action: q.accepted)
        } message: { q in if let text = q.text { Text(text) } }
        .onOpenURL { url in
            if url.isFileURL { PluginFiles.open(url) } else { nori.opened(link: url.absoluteString) }
        }
        // The rings, the Downloads card and the queue follow the downloads while the app is in front.
        .task(id: "\(nori.changes.downloads) \(nori.changes.opened) \(phase == .active)") {
            if phase == .active, nori.stage == .open { await Downloads.shared.follow() }
        }
        .onChange(of: nori.changes.profile) { Downloads.shared.forget() }
        .onChange(of: phase) { _, now in
            if now != .inactive {
                nori.sceneActive(now == .active)
                Awake.shared.sceneActive(now == .active)
            }
        }
        .background(WindowReader { window in
            nori.attach(volumeTo: window)
            window.addGestureRecognizer(TouchTeller())
            window.overrideUserInterfaceStyle = Theme.shared.mode == "SYSTEM" ? .unspecified : Theme.shared.dark ? .dark : .light
        })
        .onChange(of: "\(Theme.shared.mode) \(Theme.shared.dark)") {
            UIApplication.shared.window?.overrideUserInterfaceStyle = Theme.shared.mode == "SYSTEM" ? .unspecified : Theme.shared.dark ? .dark : .light
        }
        .modifier(SystemScheme())
        .modifier(Protected())
        .overlay {
            if nori.showingLaunch {
                LaunchMark().ignoresSafeArea().allowsHitTesting(false).accessibilityHidden(true)
            }
        }
    }
}

/// Follows the system's day and night for the System appearance.
private struct SystemScheme: ViewModifier {
    func body(content: Content) -> some View {
        content.onReceive(NotificationCenter.default.publisher(for: UIApplication.didBecomeActiveNotification)) { _ in read() }
            .background(SchemeWatch { Theme.shared.system(dark: $0) })
    }
    private func read() { Theme.shared.system(dark: UIScreen.main.traitCollection.userInterfaceStyle == .dark) }
}

/// Tells the screen's own scheme as it changes: a window's says the app's, once the app picked one.
private struct SchemeWatch: UIViewRepresentable {
    let changed: (Bool) -> Void
    func makeUIView(context: Context) -> UIView {
        let v = UIView()
        v.isHidden = true
        v.registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (v: UIView, _: UITraitCollection) in
            changed((v.window?.windowScene?.screen ?? UIScreen.main).traitCollection.userInterfaceStyle == .dark)
        }
        return v
    }
    func updateUIView(_: UIView, context: Context) {}
}

/// What a tab, or the welcome, asks of the UIKit stack its pages are in: that VoiceOver stays out while the tab is behind
/// (`accessibilityHidden` stops at the stack, and its pages were still read out), that its page goes back
/// to the top, and that its pages change as `Turns` has it, a swipe right taking the one on top back.
struct StackSeat: UIViewRepresentable {
    var quiet = false
    var tops = 0
    let depth: Int
    /// The tab it is the stack of.
    var tab = -1
    /// The page on top has no way back.
    var held = false
    /// A swipe back brings the page under to the front, or leaves it where it was.
    var fronted: (Bool) -> Void = { _ in }
    /// The pages open on it now, over its first.
    var path: () -> [Route] = { [] }

    /// What a stack was asked, kept with it. Any of its pages can bring it: drawn anew with a page open (another
    /// language), the stack shows that page alone, and its first one stays off the window until gone back to.
    final class Hand: NSObject, UIGestureRecognizerDelegate {
        private static var key: UInt8 = 0
        private weak var stack: UINavigationController?
        private let turns = Turns()
        private lazy var back = UIPanGestureRecognizer(target: turns, action: #selector(Turns.swiped))
        private var asked: StackSeat?

        static func on(_ stack: UINavigationController) -> Hand {
            if let hand = objc_getAssociatedObject(stack, &key) as? Hand { return hand }
            let hand = Hand()
            hand.stack = stack
            objc_setAssociatedObject(stack, &key, hand, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
            hand.back.delegate = hand
            hand.back.maximumNumberOfTouches = 1
            stack.view.addGestureRecognizer(hand.back)
            return hand
        }

        /// A page is on the window: what the stack was asked since it last was stands.
        func brought(_ seat: StackSeat) {
            if asked == nil { ask(seat) }
            take()
        }

        func ask(_ seat: StackSeat) {
            let was = asked
            asked = seat
            (turns.fronted, turns.path) = (seat.fronted, seat.path)
            stack?.view.accessibilityElementsHidden = seat.quiet
            if let was, was.tops < seat.tops { rise() }
            if was?.depth != seat.depth { DispatchQueue.main.async { self.take() } }
        }

        /// UIKit's own swipes are off: they'd slide the pages.
        private func take() {
            guard let stack else { return }
            turns.take(stack)
            stack.interactivePopGestureRecognizer?.isEnabled = false
            if #available(iOS 26, *) { stack.interactiveContentPopGestureRecognizer?.isEnabled = false }
        }

        /// Only a drag plainly sideways and to the right.
        func gestureRecognizerShouldBegin(_ gesture: UIGestureRecognizer) -> Bool {
            guard let stack, let asked else { return false }
            let v = back.velocity(in: stack.view)
            guard !asked.held, stack.viewControllers.count > 1, stack.transitionCoordinator == nil || turns.opening, v.x > 0, v.x > abs(v.y) * 1.5 else { return false }
            guard let ask = Turns.asks[asked.tab] else { return true }
            ask()
            return false
        }

        /// The finger under way came down at the screen's edge, where only going back starts.
        private var atEdge = false

        func gestureRecognizer(_: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
            atEdge = touch.location(in: nil).x < 24
            return true
        }

        /// From the edge, going back comes before a shelf or a row under the finger.
        func gestureRecognizer(_ gesture: UIGestureRecognizer, shouldBeRequiredToFailBy other: UIGestureRecognizer) -> Bool { atEdge && other is UIPanGestureRecognizer }

        /// Anywhere else a shelf scrolls and a row shows its swipe first.
        func gestureRecognizer(_ gesture: UIGestureRecognizer, shouldRequireFailureOf other: UIGestureRecognizer) -> Bool {
            guard !atEdge, other is UIPanGestureRecognizer else { return false }
            guard let page = other.view as? UIScrollView, other === page.panGestureRecognizer else { return true }
            return page.contentSize.width > page.bounds.width + 1
        }

        private func rise() {
            var views: [UIView] = stack?.topViewController.map { [$0.view] } ?? []
            while !views.isEmpty {
                let v = views.removeFirst()
                if let page = v as? UIScrollView, page.bounds.width > 0, page.contentSize.width <= page.bounds.width + 1, page.contentSize.height > page.bounds.height {
                    return page.setContentOffset(CGPoint(x: 0, y: -page.adjustedContentInset.top), animated: Theme.shared.moves)
                }
                views += v.subviews
            }
        }
    }

    final class Seat: UIView {
        var seat: StackSeat { didSet { hand?.ask(seat) } }
        /// Kept, as this seat is off the window while a page is pushed over it.
        private weak var hand: Hand?

        init(_ seat: StackSeat) { self.seat = seat; super.init(frame: .zero); isUserInteractionEnabled = false }
        required init?(coder: NSCoder) { fatalError() }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard window != nil else { return }
            // Before the first page is pushed, so that one turns like the rest.
            DispatchQueue.main.async {
                var next: UIResponder? = self
                while let r = next, self.hand == nil {
                    self.hand = (r as? UINavigationController).map(Hand.on)
                    next = r.next
                }
                self.hand?.brought(self.seat)
            }
        }
    }

    func makeUIView(context: Context) -> Seat { Seat(self) }
    func updateUIView(_ v: Seat, context: Context) { v.seat = self }
}

/// Paper under the clock, so a page's rows fade out below it as they do above the pill.
struct UnderClock: ViewModifier {
    @Environment(\.look) private var look

    @ViewBuilder func body(content: Content) -> some View {
        let washed = content.overlay(alignment: .top) {
            Color.clear.frame(height: 14)
                .background(LinearGradient(stops: [.init(color: look.paper, location: 0), .init(color: look.paper.opacity(0.94), location: 0.6), .init(color: look.paper.opacity(0), location: 1)], startPoint: .top, endPoint: .bottom), ignoresSafeAreaEdges: .top)
                .allowsHitTesting(false)
        }
        // iOS 26 blurs what passes under the clock by itself, in gray.
        if #available(iOS 26, *) { washed.scrollEdgeEffectHidden(true, for: .top) } else { washed }
    }
}

/// The window a view is in, once it is.
struct WindowReader: UIViewRepresentable {
    let found: (UIWindow) -> Void
    final class Reader: UIView {
        var found: ((UIWindow) -> Void)?
        override func didMoveToWindow() { if let window { found?(window) } }
    }
    func makeUIView(context: Context) -> Reader {
        let v = Reader()
        v.found = found
        v.isUserInteractionEnabled = false
        return v
    }
    func updateUIView(_: Reader, context: Context) {}
}

// Only the front sheet can take a tap. Keep one notice and its original
// timeout as sheets open over one another or return to the page.
@MainActor @Observable private final class ToastSheets {
    static let shared = ToastSheets()
    var stack: [UUID] = []
}

struct SheetToast: ViewModifier {
    var handle = false
    var height: CGFloat?
    @State private var id = UUID()
    @State private var header: CGFloat = 0

    func body(content: Content) -> some View {
        VStack(spacing: 0) {
            // Keep the handle and notice above the scroll view. Short sheets
            // grow by this much so the controls stay where they were tapped.
            VStack(spacing: 0) {
                if handle {
                    Capsule().fill(Theme.shared.look.line).frame(width: 36, height: 4).padding(.top, 10)
                }
                Toast(sheet: id)
            }
            .fixedSize(horizontal: false, vertical: true)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { header = $0 }
            content
        }
        // The system resizes the detent immediately. Animating its contents
        // separately would pull the title up through the notice.
        .animation(nil, value: height == nil ? nil : Nori.shared.toast?.id)
        .sheetHeight(height.map { $0 + header })
        .onAppear {
            if !ToastSheets.shared.stack.contains(id) { ToastSheets.shared.stack.append(id) }
        }
        .onDisappear { ToastSheets.shared.stack.removeAll { $0 == id } }
    }
}

/// What the app says for a moment, at the top of whatever is on the screen; a flick up puts it away.
private struct Toast: View {
    var sheet: UUID?

    var body: some View {
        if ToastSheets.shared.stack.last == sheet, let said = Nori.shared.toast {
            MessagePill(words: said.words, action: said.action, close: { Nori.shared.hush() }) { Nori.shared.hush(); said.run() }
                .wearing(PlayerSheet.shared.stands ? SleeveDeck.shared.look ?? Theme.shared.look : Theme.shared.look)
                .padding(.horizontal, 12)
                .padding(.top, 8)
                .gesture(DragGesture(minimumDistance: 8).onEnded { if $0.translation.height < -4 || abs($0.translation.width) > 60 { Nori.shared.hush() } })
                .transition(sheet == nil && Theme.shared.moves ? .move(edge: .top).combined(with: .opacity) : .opacity)
        }
    }
}

enum Tab: Int, CaseIterable {
    case home, library, settings, search
    var glyph: [GlyphPart] { [Iconoir.homeSimple, Iconoir.albumList, Iconoir.settings, Iconoir.search][rawValue] }
    var name: String { [L("Home"), Say.library, Say.settingsTitle, Say.search][rawValue] }
}

/// Where the listener is: the tab shown, those opened so far and each one's pages. Kept apart from the views,
/// which are all drawn anew in another language.
@MainActor @Observable private final class Place {
    static let shared = Place()
    var tab = Tab.home
    var seen: Set<Tab> = [.home]
    var paths: [Tab: [Route]] = [:]
}

/// Home, Library, Settings and Search, each a stack of its own, under one outlined pill that holds the mini
/// player over the tabs. The pages scroll under it.
struct Shell: View {
    @State private var paper: [Tab: Look] = [:]
    /// The colors of each of a tab's pages, by how deep it is: a swipe back shows those of the page it uncovers.
    @State private var papers: [Tab: [Int: Look]] = [:]
    /// Counts taps on the tab already shown at its first page: the page goes to its top.
    @State private var tops: [Tab: Int] = [:]
    private var place: Place { Place.shared }
    private var tab: Tab { place.tab }
    @State private var typing = false
    @Environment(\.verticalSizeClass) private var height

    var body: some View {
        @Bindable var nori = Nori.shared
        let tabs = Tab.allCases.filter { $0 != .settings || !nori.rules.settings.isEmpty }
        let look = paper[tab] ?? Theme.shared.look
        ZStack(alignment: .bottom) {
            ForEach(tabs.filter { place.seen.contains($0) }, id: \.self) { t in
                // The tab chosen fades in over the one left, which stays until it is covered.
                stack(t).opacity(t == tab ? 1 : 0).animation(t == tab ? Theme.shared.fade : .linear(duration: 0.01).delay(Stage.shared.fadeMs / 1000), value: tab)
                    .zIndex(t == tab ? 1 : 0).allowsHitTesting(t == tab)
            }
            if !typing {
                // What scrolls on thins out behind the pill to the glass's edge, a trace left for the pill to show.
                PageEdge(look: look, tall: Chrome.reach(height)).zIndex(2)
                Chrome(tabs: tabs, tab: tab, look: look) { select($0) }.transition(.move(edge: .bottom).combined(with: .opacity)).zIndex(2)
            }
        }
        // The keyboard comes up over it all, the pill under it; a page with a form makes its own room.
        .ignoresSafeArea(.keyboard)
        .accessibilityHidden(nori.playerOpen)
        .overlay(alignment: .top) { UpdateBanner().wearing(look) }
        .overlay {
            PlayerLayer { route in
                nori.playerOpen = false
                open(route)
            }
            .ignoresSafeArea()
        }
        .onChange(of: nori.wanted, initial: true) { _, route in
            guard let route else { return }
            nori.wanted = nil
            nori.playerOpen = false
            open(route)
        }
        .onChange(of: nori.wantsSearch, initial: true) { _, wants in
            guard wants else { return }
            (nori.wantsSearch, nori.playerOpen) = (false, false)
            if tab != .search { select(.search) }
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { nori.searchTaps += 1 }
        }
        .onChange(of: nori.wantedSection) { _, kind in
            guard let kind else { return }
            nori.wantedSection = nil
            UserDefaults.standard.set(Int(kind), forKey: "nori.library.section")
            place.paths[.library] = []
            if tab != .library { select(.library) }
        }
        // A page left under another kept the colors of the look before; back on it, its own say what they are now.
        .onChange(of: Theme.shared.look) { for (t, kept) in papers { papers[t] = kept.filter { $0.key == place.paths[t]?.count ?? 0 } } }
        // The old profile's albums and lists close with it; the settings stay where the profile was picked.
        .onChange(of: nori.changes.profile) { for t in [Tab.home, .library, .search] { place.paths[t] = [] } }
        .onChange(of: nori.changes.opened) { if !tabs.contains(tab) { place.tab = .home } }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { _ in withAnimation(Theme.shared.motion) { typing = true } }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in withAnimation(Theme.shared.motion) { typing = false } }
    }

    private func open(_ route: Route) { place.paths[tab, default: []].append(route) }

    private func select(_ t: Tab) {
        guard t == tab else {
            // One not seen before is laid out unseen first, to fade in as the others do.
            if place.seen.insert(t).inserted { DispatchQueue.main.async { place.tab = t } } else { place.tab = t }
            return
        }
        if t == .search { Nori.shared.searchTaps += 1 }
        if place.paths[t]?.isEmpty == false, let ask = Turns.asks[t.rawValue] { return ask() }
        if place.paths[t]?.isEmpty == false { Turns.tabbed = true; place.paths[t] = [] } else { tops[t, default: 0] += 1 }
    }

    private func stack(_ t: Tab) -> some View {
        // A list keeps the pill's room and lies under the keyboard; a page with a form ends over it.
        let room = Chrome.reach(height), over = typing ? 0 : room
        let seat = StackSeat(quiet: t != tab || Nori.shared.playerOpen, tops: tops[t] ?? 0, depth: place.paths[t]?.count ?? 0, tab: t.rawValue, fronted: { front in
            let depth = place.paths[t]?.count ?? 0
            if let look = papers[t]?[front ? depth - 1 : depth] { withAnimation(Theme.shared.fade) { paper[t] = look } }
        }, path: { place.paths[t] ?? [] })
        return NavigationStack(path: Binding(get: { place.paths[t] ?? [] }, set: { place.paths[t] = $0 })) {
            SwiftUI.Group {
                switch t {
                case .home: HomePage()
                case .library: LibraryPage()
                case .settings: SettingsRoot()
                case .search: SearchPage()
                }
            }
            // The pill's room under each page: the stack hands none of its own on to them.
            .safeAreaPadding(.bottom, t == .settings ? over : room)
            .ignoresSafeArea(t == .settings ? [] : .keyboard)
            .navigationDestination(for: Route.self) { Destination(route: $0).safeAreaPadding(.bottom, $0.lists ? room : over).ignoresSafeArea($0.lists ? .keyboard : []).background(seat) }
            .background(seat)
        }
        .environment(\.tab, t.rawValue)
        .environment(\.tabShows, t == tab)
        .environment(\.push) { place.paths[t, default: []].append($0) }
        .onPreferenceChange(PaperKey.self) { look in MainActor.assumeIsolated {
            papers[t, default: [:]][place.paths[t]?.count ?? 0] = look
            withAnimation(Theme.shared.fade) { paper[t] = look }
        } }
    }
}

/// What a route shows.
struct Destination: View {
    let route: Route

    var body: some View {
        switch route {
        case .page(let ref) where ref.kind == NORI_PAGE_STARRED: FavoritesPage()
        case .page(let ref): KeptPage(ref: ref)
        case .shelf(let id, let title): ShelfPage(id: id, title: title)
        case .downloads: DownloadsPage()
        case .downloadQueue: DownloadQueuePage()
        case .history: HistoryPage()
        case .stats: StatsPage()
        case .settings(let page): SettingsGroupPage(page: page)
        case .setting(let page, let row): SettingsGroupPage(page: page).environment(\.sought, row)
        case .equalizer: EqualizerPage()
        case .profiles: ProfilesPage()
        case .providers: ProvidersPage()
        case .addProfile(let kind): LoginPage(kind: kind ?? "subsonic")
        case .editProfile(let id, let kind): LoginPage(kind: kind, editing: id)
        case .yourDevices: YourDevicesPage()
        case .pair(let link): PairPage(link: link)
        case .plugins: PluginsPage()
        case .plugin(let id): PluginPage(id: id, sub: nil)
        case .pluginPage(let id, let sub): PluginPage(id: id, sub: sub)
        case .getPlugins: GetPluginsPage()
        case .pluginRepos: PluginReposPage()
        case .support: SupportPage()
        case .licences: LicencesPage()
        case .licence(let name, let file): LicencePage(name: name, file: file)
        case .smartEditor(let id): SmartEditor(id: id)
        case .importReview(let link): ImportPage(link: link)
        }
    }
}

/// A pushed library page, its model kept while it stands.
private struct KeptPage: View {
    @State private var page: PageModel
    init(ref: PageRef) { _page = State(initialValue: PageModel(ref)) }

    var body: some View {
        if page.kind == NORI_PAGE_SMARTS { SmartsPage(page: page) } else if page.kind == NORI_PAGE_FOLDER { FolderPage(page: page) } else { PageView(page: page, title: page.ref.title) }
    }
}

/// The fade of what runs out under the chrome into its page.
private struct PageEdge: View {
    let look: Look, tall: CGFloat
    private static let reach: CGFloat = 24

    var body: some View {
        let whole = tall + Self.reach + (UIApplication.shared.window?.safeAreaInsets.bottom ?? 0), at = Self.reach / whole
        let across: [(CGFloat, Double)] = [(0, 0.86), (0.3, 0.62), (0.6, 0.36), (0.85, 0.16), (1, 0.06)]
        LinearGradient(stops: [.init(color: look.paper.opacity(0), location: 0)] + across.map { .init(color: look.paper.opacity(1 - $1), location: at + (1 - at) * $0) }, startPoint: .top, endPoint: .bottom)
            .frame(height: whole).frame(maxHeight: .infinity, alignment: .bottom).ignoresSafeArea(edges: [.bottom, .horizontal]).allowsHitTesting(false)
    }
}

/// The chrome that never leaves: what plays over where to go, in one outline with a hairline between, the page
/// blurred inside it and scrolling under it.
struct Chrome: View {
    static let tabsHeight: CGFloat = 50
    /// The mini player's cover and the room round it; the outline's corners are the cover's, that much further out.
    static let cover: CGFloat = 40, pad: CGFloat = 8
    static var miniHeight: CGFloat { cover + pad * 2 }
    static var corner: CGFloat { Radius.cover + pad }
    /// Wider than the page while its cover lands on the page's margin.
    static var side: CGFloat { Space.gutter - pad }

    /// Off the glass's foot: clear of the home bar where there is one.
    @MainActor private static var foot: (safe: CGFloat, off: CGFloat) {
        let safe = UIApplication.shared.window?.safeAreaInsets.bottom ?? 0
        return (safe, safe > 24 ? 24 : max(safe, 6))
    }
    /// How far up it reaches from the safe area's foot.
    @MainActor static func reach(_ height: UserInterfaceSizeClass?) -> CGFloat { tall(height) + foot.off - foot.safe }
    @MainActor private static func tall(_ height: UserInterfaceSizeClass?) -> CGFloat {
        guard Nori.shared.now.song != nil else { return tabsHeight }
        return height == .compact ? miniHeight : tabsHeight + miniHeight
    }
    @Environment(\.verticalSizeClass) private var height
    @Environment(\.displayScale) private var scale

    let tabs: [Tab]
    let tab: Tab
    let look: Look
    let pick: (Tab) -> Void

    var body: some View {
        let plays = Nori.shared.now.song != nil, wide = height == .compact
        // Alone, the tabs are a pill of their own.
        let shape = RoundedRectangle(cornerRadius: plays ? Chrome.corner : Chrome.tabsHeight / 2, style: .continuous)
        let edge = look[.on].opacity(Look.light(look.page) > 0.5 ? 0.30 : 0.20)
        // Sideways the player stands beside the tabs: one row of a short screen.
        let row = wide ? AnyLayout(HStackLayout(spacing: 0)) : AnyLayout(VStackLayout(spacing: 0))
        row {
            if plays {
                MiniPlayer().transition(.opacity)
                Rectangle().fill(look[.on].opacity(0.09)).frame(width: wide ? 1 / scale : nil, height: wide ? 34 : 1 / scale)
            }
            HStack(spacing: 0) {
                ForEach(tabs, id: \.self) { t in
                    Button { pick(t) } label: {
                        Glyph(t.glyph, 21).foregroundStyle(t == tab ? look.lit : look.soft).frame(maxWidth: .infinity).frame(height: Chrome.tabsHeight).contentShape(Rectangle())
                            .animation(Theme.shared.fade, value: tab)
                    }
                    .buttonStyle(Quiet())
                    .accessibilityLabel(t.name)
                    .accessibilityAddTraits(t == tab ? [.isSelected, .isButton] : .isButton)
                }
            }
            .padding(.horizontal, 6)
            .frame(maxWidth: wide && plays ? 300 : .infinity)
            .accessibilityElement(children: .contain)
        }
        .background { PageBlur(look: look) }
        .clipShape(shape)
        .overlay(shape.strokeBorder(edge, lineWidth: 1 / scale))
        .environment(\.colorScheme, look.dark ? .dark : .light)
        .wearing(look)
        .padding(.horizontal, Chrome.side)
        .offset(y: Chrome.foot.safe - Chrome.foot.off)
        .animation(Theme.shared.motion, value: plays)
    }
}

/// The page behind the pill, blurred, with some of the page's own color over it. A cover passing under it never
/// gets so near its quiet glyphs that they can't be read: on a light page nothing is drawn darker than they
/// allow, on a dark one nothing lighter.
private struct PageBlur: UIViewRepresentable {
    let look: Look
    /// How much of the page's color lies over the blur, and how plainly a glyph stands out at least.
    private static let tint = 0.4, contrast = 3.0

    final class Glass: UIView {
        /// The blur alone: a material would lay its own gray over the page's color.
        final class Blur: UIVisualEffectView {
            override func layoutSubviews() {
                super.layoutSubviews()
                for (i, v) in subviews.enumerated() where i > 0 { v.isHidden = true }
            }
        }
        let blur = Blur(effect: UIBlurEffect(style: .regular)), limit = UIView(), paper = UIView()

        init() {
            super.init(frame: .zero)
            for v in [blur, limit, paper] {
                v.autoresizingMask = [.flexibleWidth, .flexibleHeight]
                addSubview(v)
            }
            isUserInteractionEnabled = false
        }
        required init?(coder: NSCoder) { fatalError() }
    }

    func makeUIView(context: Context) -> Glass { Glass() }

    func updateUIView(_ v: Glass, context: Context) {
        let linear = { (s: Double) in s <= 0.04045 ? s / 12.92 : pow((s + 0.055) / 1.055, 2.4) }
        let shown = { (l: Double) in l <= 0.0031308 ? l * 12.92 : 1.055 * pow(l, 1 / 2.4) - 0.055 }
        let light = { (c: UInt32) in
            0.2126 * linear(Double((c >> 16) & 0xFF) / 255) + 0.7152 * linear(Double((c >> 8) & 0xFF) / 255) + 0.0722 * linear(Double(c & 0xFF) / 255)
        }
        let page = light(look.page), ink = light(look.quiet), pale = page > ink
        let edge = pale ? min(page, (ink + 0.05) * Self.contrast - 0.05) : max(page, (ink + 0.05) / Self.contrast - 0.05)
        // What lies under the page's color for the two together to come to that.
        let gray = min(1, max(0, (shown(max(0, edge)) - shown(page) * Self.tint) / (1 - Self.tint)))
        let wears = {
            v.limit.backgroundColor = UIColor(white: gray, alpha: 1)
            v.paper.backgroundColor = UIColor(look.paper).withAlphaComponent(Self.tint)
        }
        v.limit.layer.compositingFilter = pale ? "lightenBlendMode" : "darkenBlendMode"
        if v.window == nil { wears() } else { UIView.animate(withDuration: Stage.shared.fadeMs / 1000, animations: wears) }
    }
}

/// The songs in the mini player: what plays, sliding aside for the next or the last one under a finger or by
/// itself, already drawn.
@MainActor @Observable
final class MiniDeck {
    static let shared = MiniDeck()
    private(set) var here: Item?
    private(set) var before: Item?
    private(set) var after: Item?
    let offset = Mover(0)
    @ObservationIgnored private var asked: (key: String, from: String, at: Date)?
    @ObservationIgnored var width: CGFloat = 300
    private static let flick: CGFloat = 340

    func follow(_ now: Now, _ beside: (before: Item?, after: Item?, restarts: Bool)) {
        let song = now.song
        if let asked, song?.key != asked.key, song?.key == asked.from, asked.at.timeIntervalSinceNow > -6 { return }
        let landed = asked?.key == song?.key
        asked = nil
        let was = here, go: CGFloat = song?.key == was?.key ? 0 : song?.key == after?.key ? 1 : song?.key == before?.key ? -1 : 0
        here = song
        (before, after) = (beside.before, beside.after)
        // A song that changes by itself comes in as a swipe brings it, where it can be seen.
        if go != 0, !landed, was != nil, !PlayerSheet.shared.shown, !offset.moves, Theme.shared.moves {
            if go > 0 { before = was } else { after = was }
            offset.snap(go * width)
            offset.spring(0, stiffness: Stage.shared.settle, rest: 0.5)
        }
    }

    func drag(_ x: CGFloat) {
        let allowed = x > 0 ? before != nil : after != nil
        offset.snap(allowed ? min(width, max(-width, x)) : min(width * 0.06, max(-width * 0.06, x * 0.2)))
    }

    func release(_ velocity: CGFloat) {
        let o = offset.value
        let go: CGFloat = o < 0 && after != nil && (velocity < -Self.flick || o < -width * 0.3) ? -1 : o > 0 && before != nil && (velocity > Self.flick || o > width * 0.3) ? 1 : 0
        guard go != 0 else { return offset.spring(0, stiffness: 520, speed: velocity, rest: 0.5) }
        offset.spring(go * width, stiffness: 520, speed: velocity, rest: 1) { [self] in
            guard let next = go < 0 ? after : before else { return offset.snap(0) }
            Haptics.tap()
            asked = (next.key, here?.key ?? "", Date())
            let was = here
            here = next
            (before, after) = go < 0 ? (was, nil) : (nil, was)
            offset.snap(0)
            if go < 0 { nori_ios_next() } else if Nori.shared.now.position <= 3000 { nori_ios_previous() } else { nori_ios_play_at(Int32(next.index), 0) }
        }
    }
}

/// The song playing, over the tabs: a tap or a drag up opens the player, a swipe sideways skips.
struct MiniPlayer: View {
    @Environment(\.look) private var look

    var body: some View {
        let nori = Nori.shared, now = nori.now
        if let song = now.song {
            HStack(spacing: 0) {
                Tracks(playing: song)
                    .accessibilityElement(children: .combine)
                    .accessibilityAddTraits(.isButton)
                    .accessibilityAction { nori.playerOpen = true }
                HStack(spacing: 0) {
                    JamButton(size: 24)
                    if nori.rules.stars, !song.unsealed, !now.jam { Seal(item: song, size: 22, side: 44, quiet: true) }
                    // A jam's guest controls its host's music only as far as their role goes, and else its own listening.
                    if now.jam, let speaker = nori.jam?.adminSpeaker, speaker != 0 { JamAudioButton(audio: speaker, size: 24, side: 44, speaker: true) }
                    if now.jam, let audio = nori.jam?.guestAudio, audio != 0 { JamAudioButton(audio: audio, size: 26, side: 48) } else if !now.jam || (nori.jam?.play ?? 0) != 0 {
                        let playing = now.jam ? nori.jam?.playing ?? false : now.playing
                        Button { nori_ios_toggle() } label: { PlayPause(playing: playing, waits: now.buffering, size: 26).frame(width: 48, height: 48) }
                            .buttonStyle(Pressed())
                            .accessibilityLabel(playing ? Say.pause : Say.play)
                    }
                }
                .modifier(Leaves())
            }
            .padding(.trailing, 4)
            .frame(height: Chrome.miniHeight)
            .contentShape(Rectangle())
            .onTapGesture { nori.playerOpen = true }
            .dragsSheet { g, ended in
                if ended { MiniDeck.shared.release(g.velocity.width) } else { MiniDeck.shared.drag(g.translation.width) }
            }
            .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { PlayerSheet.shared.miniTop = $0 }
            .onDisappear { (PlayerSheet.shared.miniTop, PlayerSheet.shared.miniCover) = (0, .zero) }
        }
    }

    /// What the flying cover leaves behind goes at once.
    private struct Leaves: ViewModifier {
        func body(content: Content) -> some View {
            let sheet = PlayerSheet.shared
            content.opacity(sheet.coverInFlight ? 1 - smooth(sheet.progress.value, 0, 0.06) : 1)
        }
    }

    private struct Hidden: ViewModifier {
        func body(content: Content) -> some View { content.opacity(PlayerSheet.shared.coverInFlight ? 0 : 1) }
    }

    private struct Tracks: View {
        let playing: Item
        var body: some View {
            let deck = MiniDeck.shared, x = deck.offset.value, w = deck.width
            ZStack {
                // The song itself, as a favorite or a station's title may change under it.
                Track(song: deck.here?.key == playing.key || deck.here == nil ? playing : deck.here!, real: true).offset(x: x)
                if x < 0, let next = deck.after { Track(song: next, real: false).offset(x: x + w) }
                if x > 0, let next = deck.before { Track(song: next, real: false).offset(x: x - w) }
            }
            .clipped()
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { MiniDeck.shared.width = $0 }
        }
    }

    private struct Track: View {
        let song: Item
        let real: Bool
        @Environment(\.look) private var look

        var body: some View {
            let nori = Nori.shared, now = nori.now
            HStack(spacing: 0) {
                if real {
                    Cover(id: song.cover, side: Chrome.cover)
                        .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { r in
                            // Only at rest: slid part way out is not where the cover flies from.
                            if PlayerSheet.shared.progress.value == 0, MiniDeck.shared.offset.value == 0 { PlayerSheet.shared.miniCover = r }
                        }
                        .modifier(Hidden())
                } else { Cover(id: song.cover, side: Chrome.cover) }
                VStack(alignment: .leading, spacing: 1) {
                    ReadOut(text: Say.title(song.title), times: real && now.playing && !PlayerSheet.shared.stands ? 2 : 0) { $0.type(16, most: 20) }
                    let problem = real ? nori.problem.map(Say.playbackError) : nil
                    Text(problem ?? (real ? now.device.map(Say.playingOn) : nil) ?? line).type(13, most: 17).foregroundStyle(problem == nil ? look.soft : .wrong).lineLimit(1)
                }
                .padding(.horizontal, 11)
                .frame(maxWidth: .infinity, alignment: .leading)
                .modifier(Leaves())
            }
            .padding(.leading, Chrome.pad)
        }

        /// Who it is by; of a station, what is on.
        private var line: String {
            guard song.station else { return song.subtitle }
            let on = [song.subtitle, song.album].filter { !$0.isEmpty }.joined(separator: " · ")
            return on.isEmpty ? L("Radio") : on
        }
    }
}

extension UINavigationController {
    /// VoiceOver's two-finger scrub, its way back where no arrow is drawn.
    override open func accessibilityPerformEscape() -> Bool {
        guard viewControllers.count > 1, topViewController?.navigationItem.hidesBackButton != true else { return false }
        popViewController(animated: true)
        return true
    }
}
