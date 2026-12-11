import UIKit

/// Home, Library, Settings and Search, as on Android: each a navigation stack, with the bottom chrome (the
/// mini player over the tabs, one outlined pill) floating over them; the pages scroll under it.
final class ShellController: UIViewController {
    private(set) var tabs: [UINavigationController] = []
    private(set) var selectedIndex = 0
    let chrome = BottomChrome()
    /// What the pages hold fading into the page behind the chrome, in the shown page's own paper.
    private let chromeFade = GradientView(colours: [Theme.background.withAlphaComponent(0), Theme.background])
    private static let chromeReach: CGFloat = 24

    /// The tab shown.
    var current: UINavigationController { tabs[selectedIndex] }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Theme.background
        tabs = [
            tab(Say.home, HomePage()),
            tab(Say.library, LibraryPage()),
            tab(Say.settingsTitle, SettingsPage()),
            tab(Say.search, SearchPage()),
        ]
        chrome.tabs.picked = { [weak self] i in self?.select(i) }
        chrome.mini.opened = { [weak self] in self?.openPlayer() }
        chrome.mini.dragged = { [weak self] in self?.dragPlayer($0) }
        chrome.mini.jamOpened = { [weak self] in
            let card = PlayerCard()
            card.opensQueue = true
            self?.present(card, animated: true)
        }
        chrome.resized = { [weak self] in self?.view.setNeedsLayout() }
        view.addSubview(chromeFade)
        view.addSubview(chrome)
        NotificationCenter.default.addObserver(self, selector: #selector(paperChanged(_:)), name: .noriPaper, object: nil)
        lay()
        select(0)
        NotificationCenter.default.addObserver(self, selector: #selector(lay), name: .noriOpened, object: nil)
    }

    /// The tabs the open profile has: Settings where it opens any (a jam guest's: this iPod's own).
    @objc private func lay() {
        let settings = !Core.shared.rules.settings.isEmpty
        chrome.tabs.shown(settings ? [0, 1, 2, 3] : [0, 1, 3])
        if !settings && selectedIndex == 2 { select(0) }
    }

    /// Shows tab `i`; the tab already shown goes back to its first page.
    func select(_ i: Int) {
        guard tabs.indices.contains(i) else { return }
        if i == selectedIndex, current.parent != nil {
            current.popToRootViewController(animated: true)
            return
        }
        let old = current
        old.willMove(toParent: nil)
        old.view.removeFromSuperview()
        old.removeFromParent()
        selectedIndex = i
        let nav = current
        addChild(nav)
        nav.view.frame = view.bounds
        nav.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.insertSubview(nav.view, belowSubview: chromeFade)
        nav.didMove(toParent: self)
        (nav as? NavController)?.tellPaper()
        chrome.tabs.chosen = i
        setNeedsStatusBarAppearanceUpdate()
    }

    override var childForStatusBarStyle: UIViewController? { current }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let height = chrome.height
        chrome.frame = CGRect(x: BottomChrome.side, y: view.bounds.height - BottomChrome.below - height,
                              width: view.bounds.width - BottomChrome.side * 2, height: height)
        let reach = ShellController.chromeReach
        chromeFade.frame = CGRect(x: 0, y: chrome.frame.minY - reach, width: view.bounds.width, height: view.bounds.height - chrome.frame.minY + reach)
        (chromeFade.layer as? CAGradientLayer)?.locations = [0, NSNumber(value: Double(reach / max(1, chromeFade.frame.height)))]
        // The pages end above the chrome; what they hold scrolls under it.
        for nav in tabs { nav.additionalSafeAreaInsets.bottom = height + BottomChrome.below }
    }

    @objc private func paperChanged(_ note: Notification) {
        guard let page = note.object as? UIColor else { return }
        (chromeFade.layer as? CAGradientLayer)?.colors = [page.withAlphaComponent(0).cgColor, page.cgColor]
    }

    func openPlayer() {
        guard Core.shared.now.song != nil else { return }
        present(PlayerCard(), animated: true)
    }

    /// The card's opening while a finger drags the mini player up.
    private var rising: UIPercentDrivenInteractiveTransition?

    /// Follows a drag up from the mini player: the card's top under the finger, then open or back down
    /// as far and fast as it went.
    private func dragPlayer(_ g: UIPanGestureRecognizer) {
        let height = view.bounds.height
        let lift = -g.translation(in: view).y
        switch g.state {
        case .began:
            guard Core.shared.now.song != nil, presentedViewController == nil else { return }
            let card = PlayerCard()
            let drive = UIPercentDrivenInteractiveTransition()
            card.transition.interaction = drive
            rising = drive
            present(card, animated: true)
        case .changed:
            rising?.update(min(1, max(0, lift / height)))
        case .ended, .cancelled:
            guard let drive = rising else { return }
            rising = nil
            let opens = g.state == .ended && (lift > height * 0.3 || g.velocity(in: view).y < -800)
            if opens { drive.finish() } else { drive.cancel() }
        default:
            break
        }
    }

    private func tab(_ title: String, _ root: UIViewController) -> UINavigationController {
        root.title = title
        let nav = NavController(rootViewController: root)
        nav.view.backgroundColor = Theme.background
        return nav
    }
}

extension Notification.Name {
    static let noriPaper = Notification.Name("noriPaper")
}

/// A tab's stack: the status bar is the theme's, but over a page's artwork that page's own.
class NavController: UINavigationController, UIGestureRecognizerDelegate, UINavigationControllerDelegate {
    override func viewDidLoad() {
        super.viewDidLoad()
        // Every page carries its own name (`PageTitle` or a hero) and is left with the edge swipe, as on
        // Android; UIKit's own delegate turns that swipe off while the bar is hidden.
        setNavigationBarHidden(true, animated: false)
        interactivePopGestureRecognizer?.delegate = self
        delegate = self
    }

    func navigationController(_ navigationController: UINavigationController, willShow viewController: UIViewController, animated: Bool) {
        tell(viewController)
    }

    /// Says what paper the page on top wears, for the fade behind the chrome.
    func tellPaper() {
        if let top = topViewController { tell(top) }
    }

    private func tell(_ page: UIViewController) {
        NotificationCenter.default.post(name: .noriPaper, object: (page as? PageController)?.look.page ?? Theme.background)
    }

    override var preferredStatusBarStyle: UIStatusBarStyle { Theme.statusBar }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        viewControllers.count > 1
    }

    override var childForStatusBarStyle: UIViewController? {
        (topViewController as? PageController)?.headed == true ? topViewController : nil
    }
}

/// The chrome at the foot of the screen: one outline holding the mini player (while something plays), a
/// hairline, and the tabs; the page shows faintly through it. No blur: the iPod draws it as a flat plate.
final class BottomChrome: UIView {
    /// Its margins from the screen's sides and foot.
    static let side: CGFloat = 10
    static let below: CGFloat = 6
    private static let tabsHeight: CGFloat = 50
    /// How far up from the screen's foot the chrome reaches at most: what a message keeps clear of.
    static var reach: CGFloat { below + tabsHeight + MiniPlayer.height }

    let mini = MiniPlayer()
    let tabs = TabRow()
    private let divider = UIView()
    var resized: (() -> Void)?

    var height: CGFloat { mini.isHidden ? BottomChrome.tabsHeight : BottomChrome.tabsHeight + MiniPlayer.height }

    override init(frame: CGRect) {
        super.init(frame: frame)
        let page = Theme.page
        backgroundColor = page.page.withAlphaComponent(0.94)
        layer.borderWidth = hairlineWidth
        layer.borderColor = page.ink.withAlphaComponent(0.2).cgColor
        clipsToBounds = true
        divider.backgroundColor = page.ink.withAlphaComponent(0.09)
        for v in [mini, divider, tabs] { addSubview(v) }
        mini.shown = { [weak self] in
            self?.setNeedsLayout()
            self?.resized?()
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func layoutSubviews() {
        super.layoutSubviews()
        let w = bounds.width
        mini.frame = CGRect(x: 0, y: 0, width: w, height: mini.isHidden ? 0 : MiniPlayer.height)
        divider.isHidden = mini.isHidden
        divider.frame = CGRect(x: 0, y: mini.frame.maxY, width: w, height: hairlineWidth)
        tabs.frame = CGRect(x: 0, y: mini.frame.maxY, width: w, height: BottomChrome.tabsHeight)
        // A pill alone; with the mini player, the cover's corner and its inset.
        layer.cornerRadius = mini.isHidden ? bounds.height / 2 : 16
    }
}

/// The tabs, each an equal share of the row: a glyph, quiet until it is the one shown, which takes the
/// accent. The names are for VoiceOver.
final class TabRow: UIView {
    private let glyphs = [Glyph.home, Glyph.library, Glyph.settings, Glyph.search]
    private let names = [Say.home, Say.library, Say.settingsTitle, Say.search]
    private var buttons: [UIButton] = []
    private var order: [Int] = []
    var picked: ((Int) -> Void)?
    var chosen = 0 { didSet { paint() } }

    override init(frame: CGRect) {
        super.init(frame: frame)
        buttons = glyphs.enumerated().map { i, g in
            let b = UIButton(type: .custom)
            b.setImage(g, for: .normal)
            b.tag = i
            b.accessibilityLabel = names[i]
            b.addTarget(self, action: #selector(tap(_:)), for: .touchUpInside)
            addSubview(b)
            return b
        }
        order = Array(buttons.indices)
        paint()
    }

    required init?(coder: NSCoder) { fatalError() }

    /// The tabs offered, by index.
    func shown(_ tabs: [Int]) {
        order = tabs
        for (i, b) in buttons.enumerated() { b.isHidden = !tabs.contains(i) }
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let inset: CGFloat = 6
        let each = (bounds.width - inset * 2) / CGFloat(max(1, order.count))
        for (n, i) in order.enumerated() {
            buttons[i].frame = CGRect(x: inset + each * CGFloat(n), y: 0, width: each, height: bounds.height)
        }
    }

    private func paint() {
        for (i, b) in buttons.enumerated() {
            b.tintColor = i == chosen ? Theme.accent : Theme.secondary
            b.accessibilityTraits = i == chosen ? [.button, .selected] : .button
        }
    }

    @objc private func tap(_ b: UIButton) { picked?(b.tag) }
}

/// What plays: the cover, the song, where the sound goes, the seal and play/pause. Tap, or drag it up, for
/// the card; swipe it left or right for the next or previous song. No progress line: it would tick.
final class MiniPlayer: UIView {
    static let height: CGFloat = 56

    var opened: (() -> Void)?
    var dragged: ((UIPanGestureRecognizer) -> Void)?
    /// The jam's button was tapped: its queue.
    var jamOpened: (() -> Void)?
    /// It came or went with the song.
    var shown: (() -> Void)?
    private let cover = CoverView()
    private let title = label(Fonts.font(16), Theme.label)
    private let artist = label(Fonts.font(13, .regular, .footnote), Theme.secondary)
    /// While a jam is on: this bar's way to it.
    private let jam = UIButton(type: .custom)
    /// The jam button's width, none without a jam.
    private lazy var jamWidth = jam.widthAnchor.constraint(equalToConstant: 0)
    private let seal = UIButton(type: .custom)
    private let play = UIButton(type: .custom)
    /// Which way the drag under way goes, decided as it starts: up for the card, sideways to skip.
    private var sideways = false
    /// The cover and the song's lines: what follows a sideways swipe.
    private var sliding: [UIView] = []

    override init(frame: CGRect) {
        super.init(frame: frame)
        let text = UIStackView(arrangedSubviews: [title, artist])
        text.axis = .vertical
        text.spacing = 1
        cover.layer.cornerRadius = Radius.cover
        play.tintColor = Theme.label
        play.addTarget(self, action: #selector(toggle), for: .touchUpInside)
        jam.addTarget(self, action: #selector(jamTapped), for: .touchUpInside)
        seal.accessibilityLabel = Say.favorite
        seal.addTarget(self, action: #selector(sealTapped), for: .touchUpInside)
        sliding = [cover, text]
        // The song's side, clipped where the controls start: a swiped song leaves at that edge rather
        // than passing under the controls.
        let lane = UIView()
        lane.clipsToBounds = true
        lane.isUserInteractionEnabled = false
        for v in [lane, jam, seal, play] {
            v.translatesAutoresizingMaskIntoConstraints = false
            addSubview(v)
        }
        for v in [cover, text] {
            v.translatesAutoresizingMaskIntoConstraints = false
            lane.addSubview(v)
        }
        NSLayoutConstraint.activate([
            lane.leadingAnchor.constraint(equalTo: leadingAnchor),
            lane.trailingAnchor.constraint(equalTo: jam.leadingAnchor),
            lane.topAnchor.constraint(equalTo: topAnchor),
            lane.bottomAnchor.constraint(equalTo: bottomAnchor),
            cover.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8),
            cover.centerYAnchor.constraint(equalTo: centerYAnchor),
            cover.widthAnchor.constraint(equalToConstant: 40),
            cover.heightAnchor.constraint(equalToConstant: 40),
            text.leadingAnchor.constraint(equalTo: cover.trailingAnchor, constant: 11),
            text.centerYAnchor.constraint(equalTo: centerYAnchor),
            text.trailingAnchor.constraint(lessThanOrEqualTo: jam.leadingAnchor, constant: -2),
            jam.trailingAnchor.constraint(equalTo: seal.leadingAnchor),
            jam.centerYAnchor.constraint(equalTo: centerYAnchor),
            jam.heightAnchor.constraint(equalToConstant: 48),
            jamWidth,
            seal.trailingAnchor.constraint(equalTo: play.leadingAnchor),
            play.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -4),
        ])
        for b in [seal, play] {
            NSLayoutConstraint.activate([
                b.centerYAnchor.constraint(equalTo: centerYAnchor),
                b.widthAnchor.constraint(equalToConstant: 40),
                b.heightAnchor.constraint(equalToConstant: 48),
            ])
        }
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
        addGestureRecognizer(UIPanGestureRecognizer(target: self, action: #selector(panned(_:))))
        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(changed), name: .noriNow, object: nil)
        center.addObserver(self, selector: #selector(changed), name: .noriJam, object: nil)
        center.addObserver(self, selector: #selector(paintSeal), name: .noriFavorites, object: nil)
        center.addObserver(self, selector: #selector(changed), name: UIApplication.didBecomeActiveNotification, object: nil)
        changed()
    }

    required init?(coder: NSCoder) { fatalError() }

    @objc private func changed() {
        let now = Core.shared.now
        let hidden = now.song == nil
        if isHidden != hidden {
            isHidden = hidden
            shown?()
        }
        guard let song = now.song else { return }
        title.text = song.title
        artist.text = song.subtitle
        artist.isHidden = song.subtitle.isEmpty
        cover.show(song.cover, points: 40)
        // A jam guest plays as its role lets it (the core's jam controls); its skip is a swipe.
        let jam = now.jam ? Core.shared.jam : nil
        play.isHidden = now.jam && (jam?.play ?? 0) == 0
        paintJam()
        paintSeal()
        let playing = jam?.playing ?? now.playing
        play.setImage(playing ? Glyph.pause : Glyph.play, for: .normal)
        play.accessibilityLabel = playing ? Say.pause : Say.play
    }

    /// The jam's button, there while one is on.
    private func paintJam() {
        let on = Core.shared.now.jam
        jamWidth.constant = on ? 40 : 0
        jam.isHidden = !on
        guard on else { return }
        jam.setImage(Glyph.jam, for: .normal)
        jam.tintColor = (Core.shared.jam?.listeners.count ?? 0) > 0 ? Theme.accent : Theme.secondary
        jam.accessibilityLabel = Core.shared.jam?.strip ?? Say.jamGuest
    }

    @objc private func toggle() {
        nori_ios_toggle()
    }

    /// The seal where songs carry favorites, in the accent when the song is one.
    @objc private func paintSeal() {
        guard let song = Core.shared.now.song, !song.external, Core.shared.rules.stars, !Core.shared.now.jam else {
            seal.isHidden = true
            return
        }
        seal.isHidden = false
        let on = Core.shared.isFavorite(song)
        seal.setImage(on ? Glyph.sealedSmall : Glyph.sealSmall, for: .normal)
        seal.tintColor = on ? Theme.accent : Theme.secondary
        seal.accessibilityTraits = on ? [.button, .selected] : .button
    }

    @objc private func sealTapped() {
        guard let song = Core.shared.now.song else { return }
        Core.shared.favorite(song, !Core.shared.isFavorite(song))
        paintSeal()
    }

    @objc private func jamTapped() { jamOpened?() }

    @objc private func tapped() {
        opened?()
    }

    @objc private func panned(_ g: UIPanGestureRecognizer) {
        if g.state == .began {
            let v = g.velocity(in: self)
            sideways = abs(v.x) > abs(v.y) && Core.shared.now.song != nil && !Core.shared.now.jam
        }
        guard sideways else { return dragged?(g) ?? () }
        let dx = g.translation(in: self).x
        let moving = sliding
        switch g.state {
        case .changed:
            moving.forEach { $0.transform = CGAffineTransform(translationX: dx, y: 0) }
        case .ended, .cancelled:
            let vx = g.velocity(in: self).x
            let goes = g.state == .ended && (abs(dx) > bounds.width * 0.25 || abs(vx) > 700)
            guard goes else {
                UIView.animate(withDuration: Motion.plain ? 0 : 0.25) { moving.forEach { $0.transform = .identity } }
                return
            }
            // Left for the next song, right for the previous; the new one comes in from the other side.
            let left = (dx != 0 ? dx : vx) < 0
            let away = left ? -bounds.width : bounds.width
            let plain = Motion.plain
            UIView.animate(withDuration: plain ? 0 : 0.18, animations: {
                moving.forEach { $0.transform = CGAffineTransform(translationX: away, y: 0) }
            }, completion: { _ in
                if left { nori_ios_next() } else { nori_ios_previous() }
                moving.forEach { $0.transform = CGAffineTransform(translationX: -away, y: 0) }
                UIView.animate(withDuration: plain ? 0 : 0.22) { moving.forEach { $0.transform = .identity } }
            })
        default:
            break
        }
    }
}

/// The output playing now, as the core reads it (`nori_ios_output_look`).
enum OutputLook {
    static func now() -> (glyph: Int, port: Int, name: String?) {
        let d = takenJSON(nori_ios_output_look()) as? [String: Any] ?? [:]
        return (d["glyph"] as? Int ?? 0, d["port"] as? Int ?? 0, d["name"] as? String)
    }
}

/// What the downloads are doing, as the Downloads page shows it under its title: the words, then a bar of
/// the stages (the bytes, then the work on the saved songs), a 22 % ink track with an ink fill.
final class WorkCard: UIView {
    private let title = label(Fonts.font(15, .semibold, .body), Theme.label)
    private let line = label(Fonts.font(13, .regular, .footnote), Theme.secondary)
    private let bar = UIStackView()

    init() {
        super.init(frame: .zero)
        bar.axis = .horizontal
        bar.spacing = 3
        bar.distribution = .fillEqually
        let column = UIStackView(arrangedSubviews: [title, line, bar])
        column.axis = .vertical
        column.spacing = 4
        column.setCustomSpacing(10, after: line)
        let card = GroupCard([column])
        card.translatesAutoresizingMaskIntoConstraints = false
        addSubview(card)
        column.isLayoutMarginsRelativeArrangement = true
        column.layoutMargins = UIEdgeInsets(top: 12, left: Space.groupInset, bottom: 14, right: Space.groupInset)
        NSLayoutConstraint.activate([
            card.leadingAnchor.constraint(equalTo: leadingAnchor),
            card.trailingAnchor.constraint(equalTo: trailingAnchor),
            card.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            card.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -12),
            bar.heightAnchor.constraint(equalToConstant: 3),
        ])
        isAccessibilityElement = true
        accessibilityTraits = .updatesFrequently
    }

    required init?(coder: NSCoder) { fatalError() }

    /// How many lines of words it shows.
    var lines: Int { line.isHidden ? 1 : 2 }

    func show(_ w: [String: Any]) {
        let words = Say.work(w)
        title.text = words.title
        line.text = words.line
        line.isHidden = words.line.isEmpty
        accessibilityLabel = [words.title, words.line].filter { !$0.isEmpty }.joined(separator: ", ")
        let stages = max(1, w["stages"] as? Int ?? 1), at = w["at"] as? Int ?? 0
        let done = CGFloat(min(max(w["permille"] as? Int ?? 0, 0), 1000)) / 1000
        while bar.arrangedSubviews.count < stages { bar.addArrangedSubview(Stage()) }
        while bar.arrangedSubviews.count > stages { bar.arrangedSubviews.last?.removeFromSuperview() }
        for (i, v) in bar.arrangedSubviews.enumerated() {
            (v as? Stage)?.share = i < at ? 1 : i == at ? done : 0
        }
    }

    /// One stage of the bar: its track, and how much of it is done.
    private final class Stage: UIView {
        private let fill = UIView()
        var share: CGFloat = 0 { didSet { setNeedsLayout() } }

        init() {
            super.init(frame: .zero)
            backgroundColor = Theme.label.withAlphaComponent(0.22)
            fill.backgroundColor = Theme.label
            layer.cornerRadius = 1.5
            clipsToBounds = true
            addSubview(fill)
        }

        required init?(coder: NSCoder) { fatalError() }

        override func layoutSubviews() {
            super.layoutSubviews()
            fill.frame = CGRect(x: 0, y: 0, width: bounds.width * share, height: bounds.height)
        }
    }
}

/// Downloads, with the line saying they run only while the app is open or playing.
final class DownloadsPage: PageController {
    init() { super.init(kind: NORI_PAGE_DOWNLOADS, title: Say.downloads) }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        let note = label(Fonts.font(13, .regular, .footnote), Theme.secondary, lines: 2)
        note.frame = CGRect(x: 0, y: 0, width: UIScreen.main.bounds.width, height: 44)
        note.text = Say.downloadsRun
        note.textAlignment = .center
        tableView.tableFooterView = note
        NotificationCenter.default.addObserver(self, selector: #selector(stopAgain), name: UIApplication.didEnterBackgroundNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(resume), name: UIApplication.didBecomeActiveNotification, object: nil)
    }

    /// Read again a second on while something downloads and the page is on a lit screen.
    private var again: Timer?
    /// A row is swiped open: reading again would reload the table and close it, so it waits.
    private var swiped = false

    /// What the downloads are doing, under the title while they do something.
    private let card = WorkCard()
    /// Kind filter chips (All, Albums, Artists, Songs, Playlists) when downloads exist.
    private let chips = ChipStrip(spacing: 6)
    private var kinds: [String] = []
    private let headStack: UIStackView = {
        let s = UIStackView()
        s.axis = .vertical
        s.spacing = 8
        return s
    }()

    override func took(_ a: PageAnswer, appending: Bool) {
        super.took(a, appending: appending)
        let nextKinds = a.raw["kinds"] as? [String] ?? []
        let active = a.raw["kind"] as? String
        let hasWork = a.raw["work"] is [String: Any]
        if let w = a.raw["work"] as? [String: Any] { card.show(w) }
        kinds = nextKinds
        let labels = [Say.searchAll] + nextKinds.map { Say.shelf($0) }
        let chosen = active.flatMap { k in nextKinds.firstIndex(of: k).map { $0 + 1 } } ?? 0
        chips.set(labels, chosen: chosen)
        chips.picked = { [weak self] i in
            guard let self else { return }
            let next = i == 0 ? "" : (self.kinds[safe: i - 1] ?? "")
            self.arg = self.arg == next ? "" : next
            self.reload()
        }
        headStack.arrangedSubviews.forEach { headStack.removeArrangedSubview($0); $0.removeFromSuperview() }
        if !nextKinds.isEmpty { headStack.addArrangedSubview(chips) }
        if hasWork { headStack.addArrangedSubview(card) }
        underName = headStack.arrangedSubviews.isEmpty ? nil : headStack
        stopAgain()
        guard a.raw["running"] as? Bool == true, view.window != nil,
              UIApplication.shared.applicationState == .active else { return }
        again = Timer.scheduledTimer(withTimeInterval: 1, repeats: false) { [weak self] _ in
            guard let self, !self.swiped else { return }
            self.reload()
        }
        again?.tolerance = 0.2
    }

    @objc private func stopAgain() {
        again?.invalidate()
        again = nil
    }

    @objc private func resume() {
        if answer?.raw["running"] as? Bool == true, view.window != nil { reload() }
    }

    override func tableView(_ tableView: UITableView, willBeginEditingRowAt indexPath: IndexPath) {
        swiped = true
    }

    override func tableView(_ tableView: UITableView, didEndEditingRowAt indexPath: IndexPath?) {
        swiped = false
        if answer?.raw["running"] as? Bool == true, again?.isValid != true { reload() }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if answer != nil { reload() }
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        stopAgain()
    }
}

/// The index at every key, the server after a typing pause. Under the field, the kind chips (All, then
/// the kinds found): one picked shows that kind whole (the core's layout, as every client's).
final class SearchPage: PageController, UITextFieldDelegate {
    private let search = UITextField()
    private let chips = ChipStrip(spacing: 6)
    private let filters = UIStackView()
    private let libraryOnly = UISwitch()
    private let libraryRow = UIStackView()
    /// The kinds the chips after All stand for, as the page names them.
    private var kinds: [String] = []
    private var pending: DispatchWorkItem?
    /// The pause before the server is asked (the core's), seconds.
    private let delay = Double(nori_ios_search_delay_ms()) / 1000

    init() { super.init(kind: NORI_PAGE_SEARCH, title: Say.search) }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        refreshControl = nil
        tableView.keyboardDismissMode = .onDrag
        search.delegate = self
        search.returnKeyType = .search
        search.autocapitalizationType = .none
        search.autocorrectionType = .no
        search.keyboardAppearance = Theme.keyboard
        search.tintColor = Theme.accent
        search.textColor = Theme.label
        search.font = Fonts.font(16)
        search.adjustsFontForContentSizeCategory = true
        search.attributedPlaceholder = NSAttributedString(string: Say.searchHint, attributes: [.foregroundColor: Theme.secondary])
        search.accessibilityLabel = Say.search
        search.addTarget(self, action: #selector(edited), for: .editingChanged)
        search.backgroundColor = Theme.row
        search.layer.cornerRadius = 22
        search.layer.borderColor = Theme.hairline.cgColor
        search.layer.borderWidth = hairlineWidth
        search.heightAnchor.constraint(equalToConstant: 44).isActive = true
        let glass = UIImageView(image: Glyph.search)
        glass.frame = CGRect(x: 0, y: 0, width: 44, height: 44)
        glass.contentMode = .center
        glass.widthAnchor.constraint(equalToConstant: 44).isActive = true
        glass.tintColor = Theme.secondary
        search.leftView = glass
        search.leftViewMode = .always
        let clear = GlyphButton(Glyph.xmark, Say.clear, quiet: true, side: 44)
        clear.frame = glass.frame
        clear.tapped = { [weak self] in
            self?.search.text = ""
            self?.edited()
            self?.search.becomeFirstResponder()
        }
        search.rightView = clear
        search.rightViewMode = .never
        let field = UIStackView(arrangedSubviews: [search])
        field.isLayoutMarginsRelativeArrangement = true
        field.layoutMargins = UIEdgeInsets(top: 8, left: Space.gutter, bottom: 0, right: Space.gutter)
        filters.axis = .vertical
        filters.spacing = 8
        filters.addArrangedSubview(field)
        chips.picked = { [weak self] i in
            guard let self else { return }
            self.pick(self.kinds[safe: i - 1] ?? "")
        }
        libraryOnly.onTintColor = Theme.switchOn
        libraryOnly.accessibilityLabel = Say.library
        libraryOnly.addTarget(self, action: #selector(libraryChanged), for: .valueChanged)
        let title = label(Fonts.font(14, .medium, .subheadline), Theme.label)
        title.text = Say.library
        title.isAccessibilityElement = false
        libraryRow.addArrangedSubview(title)
        libraryRow.addArrangedSubview(libraryOnly)
        libraryRow.spacing = Space.tight
        libraryRow.alignment = .center
        libraryRow.isLayoutMarginsRelativeArrangement = true
        libraryRow.layoutMargins = UIEdgeInsets(top: 0, left: 0, bottom: 0, right: Space.gutter - Space.tight)
        libraryRow.isHidden = true
        nameEnd = [libraryRow]
        underName = filters
    }

    private func pick(_ key: String) {
        key.withCString { nori_ios_search_pick($0) }
        reload()
    }

    override func whole(_ section: Int) -> (() -> Void)? {
        guard let rows = answer?.sections, rows.indices.contains(section), rows[section].raw["more"] as? Bool == true else { return nil }
        let key = rows[section].key
        return { [weak self] in self?.pick(key) }
    }

    @objc private func libraryChanged() {
        nori_ios_search_library_only(libraryOnly.isOn ? 1 : 0)
        reload()
    }

    private func showChips(_ a: PageAnswer?) {
        let found = a?.raw["kinds"] as? [String] ?? []
        let chosen = (a?.raw["kind"] as? String).flatMap { found.firstIndex(of: $0) }.map { $0 + 1 } ?? 0
        if found != kinds {
            kinds = found
            chips.set([Say.searchAll] + found.map { Say.shelf($0) }, chosen: chosen)
        } else {
            for chip in chips.chips { chip.chosen = chip.tag == chosen }
        }
        let show = !found.isEmpty && !arg.isEmpty
        libraryOnly.setOn(a?.raw["libraryOnly"] as? Bool == true, animated: false)
        libraryRow.isHidden = !show || a?.raw["libraryOffered"] as? Bool != true
        let bottom: CGFloat = chosen == 0 ? 0 : Space.row
        if show != (chips.superview != nil) || filters.layoutMargins.bottom != bottom {
            if show && chips.superview == nil { filters.addArrangedSubview(chips) }
            if !show { chips.removeFromSuperview() }
            filters.isLayoutMarginsRelativeArrangement = true
            filters.layoutMargins = UIEdgeInsets(top: 0, left: 0, bottom: bottom, right: 0)
            // Reparenting the search field while typing dismisses the keyboard.
            if let header = tableView.tableHeaderView { tableView.tableHeaderView = sized(header) }
        }
        if show, let chip = chips.chips[safe: chosen] {
            chips.layoutIfNeeded()
            chips.scrollRectToVisible(chip.convert(chip.bounds, to: chips).insetBy(dx: -Space.gutter, dy: 0), animated: !Motion.plain)
        }
    }

    /// Opened with nothing typed (the tab tapped): the field takes the keyboard at once.
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        guard (search.text ?? "").isEmpty else { return }
        search.becomeFirstResponder()
    }

    override func reload() {
        pending?.cancel()
        pending = nil
        super.reload()
    }

    override func took(_ a: PageAnswer, appending: Bool) {
        if let previous = answer?.raw, !Motion.plain, let sketch,
           previous["server"] as? Bool == false ||
            (a.raw["kind"] as? String) != (previous["kind"] as? String) ||
            (a.raw["libraryOnly"] as? Bool) != (previous["libraryOnly"] as? Bool) {
            let fade = CATransition()
            fade.type = .fade
            fade.duration = sketch.ease
            tableView.layer.add(fade, forKey: "search")
        }
        showChips(a)
        if let recent = a.raw["recent"] as? [String], arg.isEmpty {
            let items = recent.map { ["k": "recent", "id": $0, "t": $0] }
            super.took(PageAnswer(["sections": items.isEmpty ? [] : [["key": "", "items": items]]]), appending: false)
            return
        }
        super.took(a, appending: appending)
    }

    @objc private func edited() {
        let text = search.text ?? ""
        search.rightViewMode = text.isEmpty ? .never : .always
        let query = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard query != arg else { return }
        arg = query
        pending?.cancel()
        tableView.layer.removeAnimation(forKey: "search")
        showChips(nil)
        clearAnswer()
        guard !query.isEmpty else { return reload() }
        let work = DispatchWorkItem { [weak self] in self?.reload() }
        pending = work
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: work)
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        textField.resignFirstResponder()
        arg.withCString { nori_ios_remember($0) }
        reload()
        return true
    }

    override func open(_ item: Item) {
        if item.kind == "recent" {
            search.text = item.id
            edited()
            return
        }
        if !arg.isEmpty { arg.withCString { nori_ios_remember($0) } }
        super.open(item)
    }
}

final class EmptyState: UIView {
    private let heading = label(Fonts.title(22, .title2), Theme.label, lines: 0)
    private let line = label(Fonts.font(15), Theme.secondary, lines: 0)
    /// The one step that changes what it says (Try Again), when there is one.
    private let step = PillButton("", nil)
    private var stepRun: (() -> Void)?

    init(title: String, detail: String) {
        super.init(frame: .zero)
        heading.textAlignment = .center
        line.textAlignment = .center
        step.isHidden = true
        step.addAction { [weak self] in self?.stepRun?() }
        let stack = UIStackView(arrangedSubviews: [heading, line, step])
        stack.axis = .vertical
        stack.alignment = .fill
        stack.spacing = 6
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
            stack.topAnchor.constraint(equalTo: topAnchor),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
        set(title: title, detail: detail)
    }

    required init?(coder: NSCoder) { fatalError() }

    /// What it says, and the step under it (its words and what it does), if any.
    func set(title: String, detail: String, step: (String, () -> Void)? = nil) {
        heading.text = title
        line.text = detail
        line.isHidden = detail.isEmpty
        self.step.set(step?.0 ?? "", nil)
        self.step.isHidden = step == nil
        stepRun = step?.1
    }
}

/// A plain table on the page's paper, its separators hairlines.
func dress(_ table: UITableView) {
    table.backgroundColor = Theme.background
    table.separatorColor = Theme.hairline
    table.separatorInset = UIEdgeInsets(top: 0, left: Space.gutter, bottom: 0, right: Space.gutter)
    table.cellLayoutMarginsFollowReadableWidth = false
}

/// A list with no bar: its name over the rows, as Android's, the page's paper under the status bar.
class TablePage: UITableViewController {
    private let statusPlate = UIView()
    private let statusEdge = UnderEdge(Theme.background)
    /// At the end of the name: what acts on the page, or a spinner while it works.
    var nameEnd: [UIView] = [] { didSet { writeHead() } }
    /// Under the name: an intro, a search field, an offer.
    var underName: UIView? { didSet { writeHead() } }
    override var title: String? { didSet { writeHead() } }
    /// Whether the page is what the screen's top shows.
    var ownsStatusBar: Bool { navigationController?.topViewController === self }

    override func viewDidLoad() {
        super.viewDidLoad()
        statusPlate.backgroundColor = Theme.background
        statusPlate.layer.zPosition = 1
        statusEdge.layer.zPosition = 1
        view.addSubview(statusPlate)
        view.addSubview(statusEdge)
        statusEdge.follow(tableView)
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        placeStatusPlate()
    }

    override func scrollViewDidScroll(_ scrollView: UIScrollView) {
        placeStatusPlate()
    }

    private func placeStatusPlate() {
        statusPlate.isHidden = !ownsStatusBar
        statusPlate.frame = CGRect(x: 0, y: tableView.contentOffset.y, width: tableView.bounds.width, height: UIApplication.shared.statusBarFrame.height)
        statusEdge.isHidden = statusPlate.isHidden
        statusEdge.frame = CGRect(x: 0, y: statusPlate.frame.maxY, width: statusPlate.frame.width, height: UnderEdge.height)
    }

    func writeHead() {
        guard isViewLoaded else { return }
        let column = UIStackView(arrangedSubviews: [PageTitle(title ?? "", trailing: nameEnd)] + (underName.map { [$0] } ?? []))
        column.axis = .vertical
        tableView.tableHeaderView = sized(column)
    }

    /// `v` sized to the table's width, for a table header.
    func sized(_ v: UIView) -> UIView {
        let width = UIScreen.main.bounds.width
        let size = v.systemLayoutSizeFitting(CGSize(width: width, height: UIView.layoutFittingCompressedSize.height),
                                             withHorizontalFittingPriority: .required, verticalFittingPriority: .fittingSizeLevel)
        v.frame = CGRect(x: 0, y: 0, width: width, height: size.height)
        return v
    }
}

/// A titled list of grouped cards: the scroll of a settings page and of the library's top.
class CardsPage: UIViewController {
    let column = UIStackView()
    private let scroll = UIScrollView()
    private let edge = UnderEdge(Theme.background)
    /// Off while something on the page is being dragged.
    var scrolls: Bool {
        get { scroll.isScrollEnabled }
        set { scroll.isScrollEnabled = newValue }
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Theme.background
        column.axis = .vertical
        column.spacing = 0
        for v in [scroll, column] as [UIView] { v.translatesAutoresizingMaskIntoConstraints = false }
        view.addSubview(scroll)
        scroll.addSubview(column)
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            scroll.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            column.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor),
            column.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor),
            column.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor),
            column.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -Space.section),
            column.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor),
        ])
        edge.pin(in: view, under: view.safeAreaLayoutGuide.topAnchor)
        edge.follow(scroll)
    }

    /// The column's contents under the page's name (a page without a title draws its own head), again.
    func set(_ views: [UIView]) {
        column.arrangedSubviews.forEach { $0.removeFromSuperview() }
        if let title {
            let name = PageTitle(title)
            column.addArrangedSubview(name)
            column.setCustomSpacing(8, after: name)
        }
        views.forEach(column.addArrangedSubview)
    }
}

/// A cell of a plain settings table on the page's surface, in the app's type.
func row(_ table: UITableView, id: String, style: UITableViewCell.CellStyle = .default) -> UITableViewCell {
    let cell = table.dequeueReusableCell(withIdentifier: id) ?? UITableViewCell(style: style, reuseIdentifier: id)
    cell.backgroundColor = Theme.row
    cell.textLabel?.textColor = Theme.label
    cell.textLabel?.font = Fonts.font(16)
    cell.textLabel?.adjustsFontForContentSizeCategory = true
    cell.detailTextLabel?.textColor = Theme.secondary
    cell.detailTextLabel?.font = Fonts.font(style == .subtitle ? 13 : 15, .regular, .footnote)
    cell.detailTextLabel?.adjustsFontForContentSizeCategory = true
    let selected = UIView()
    selected.backgroundColor = Theme.page.veil(0.06)
    cell.selectedBackgroundView = selected
    return cell
}
