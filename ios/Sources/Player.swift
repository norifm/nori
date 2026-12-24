import AVKit
import CoreText
import MediaPlayer
import UIKit

/// The player, as Android's: the artwork running edge to edge from the top and melting into the page, the
/// title row with the seal and more, the seek bar, then lyrics, previous, play, next and queue, then where
/// the sound goes, the device's glyph and name as one button. The page is the season's paper dyed with the
/// cover (not in Midnight). While another device plays, the card is that device's music and controls it;
/// a jam guest's is the jam's, its host's to control, the jam's glyph where the output is. Drag down to
/// close.
final class PlayerCard: UIViewController {
    /// The cover's size on the card, which the lock screen's artwork shares.
    static var coverPoints: CGFloat { UIScreen.main.bounds.width }
    static var coverPx: Int { Int(coverPoints * UIScreen.main.scale) }

    /// How card comes and goes; kept here because `transitioningDelegate` is weak.
    let transition = CardTransition()
    private var closer: DragToClose?
    private let cover = CoverView()
    private let melt = GradientView(colours: [])
    private let songTitle = ReadingLine()
    private let artist = label(Fonts.font(16, .medium, .headline), Theme.Card.label)
    private let album = label(Fonts.font(14, .regular, .subheadline), Theme.Card.label)
    private let seal = GlyphButton(Glyph.seal, Say.favorite)
    private let more = GlyphButton(Glyph.more, Say.more)
    private let seek = SeekSlider()
    private let elapsed = label(Fonts.digits(12), Theme.Card.secondary)
    private let remaining = label(Fonts.digits(12), Theme.Card.secondary)
    private let mixing = label(Fonts.font(11, .regular, .caption2), Theme.Card.secondary)
    private let lyrics = GlyphButton(Glyph.lyrics, Say.lyrics, quiet: true)
    private let previous = GlyphButton(Glyph.bigPrevious, Say.previous, side: 56)
    private let play = GlyphButton(Glyph.bigPlay, Say.play, side: 68)
    private let nextButton = GlyphButton(Glyph.bigNext, Say.next, side: 56)
    private let queue = GlyphButton(Glyph.queue, Say.queue, quiet: true)
    private let transport = UIStackView()
    private let songRow = UIStackView()
    /// What takes the artwork's place: the lyrics or the queue, the transport staying under them.
    private enum Panel { case art, lyrics, queue }
    private var panel = Panel.art
    private var shown: (UIViewController & PlayerPanel)?
    private var lyricsSong = ""
    /// The picture of the player fading away over a change of panel.
    private var crossfade: UIView?
    private let panelArea = UIView()
    private let panelFoot = GradientView(colours: [])
    /// Opens on the queue rather than the artwork: a jam guest's output button.
    var opensQueue = false
    /// Where the sound goes: the device's glyph and name, one button.
    private let output = UIButton(type: .custom)
    private let outputs = OutputPicker()
    private var ticker: Timer?
    private var scrubbing = false
    private var paintedCover = ""

    init() {
        super.init(nibName: nil, bundle: nil)
        // Over the app, so a drag (up from the mini player, or down to close) shows what is under it.
        modalPresentationStyle = .overFullScreen
        modalPresentationCapturesStatusBarAppearance = true
        transitioningDelegate = transition
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        cover.layer.cornerRadius = 0
        let shade = GradientView(colours: [UIColor.black.withAlphaComponent(0.30), UIColor.black.withAlphaComponent(0)], at: [0, 0.16])

        songTitle.font = Fonts.title(26, .title1)
        // The artist and the album each on a line of their own, held back from the title rather than
        // colored, and each a way there.
        for (l, action) in [(artist, #selector(artistTapped)), (album, #selector(albumTapped))] {
            l.isUserInteractionEnabled = true
            l.addGestureRecognizer(UITapGestureRecognizer(target: self, action: action))
        }
        seal.addTarget(self, action: #selector(sealTapped), for: .touchUpInside)
        more.addTarget(self, action: #selector(moreTapped), for: .touchUpInside)
        // The artist and album lines keep their height when empty, so the seek bar and the transport stay put.
        for l in [artist, album] {
            l.heightAnchor.constraint(greaterThanOrEqualToConstant: ceil(l.font.lineHeight)).isActive = true
        }
        let names = UIStackView(arrangedSubviews: [songTitle, artist, album])
        names.axis = .vertical
        names.spacing = 1
        [names, seal, more].forEach(songRow.addArrangedSubview)
        songRow.spacing = 0
        songRow.alignment = .center
        songRow.setCustomSpacing(4, after: names)

        seek.addTarget(self, action: #selector(scrubBegan), for: .touchDown)
        seek.addTarget(self, action: #selector(scrubMoved), for: .valueChanged)
        seek.addTarget(self, action: #selector(scrubEnded), for: [.touchUpInside, .touchUpOutside, .touchCancel])
        remaining.textAlignment = .right
        for l in [elapsed, remaining] {
            l.setContentHuggingPriority(.required, for: .horizontal)
            l.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
        mixing.text = Say.mixing
        mixing.textAlignment = .center
        mixing.isHidden = true
        let times = UIStackView(arrangedSubviews: [elapsed, mixing, remaining])
        times.distribution = .equalSpacing

        lyrics.addTarget(self, action: #selector(lyricsTapped), for: .touchUpInside)
        previous.addTarget(self, action: #selector(previousTapped), for: .touchUpInside)
        play.addTarget(self, action: #selector(playTapped), for: .touchUpInside)
        nextButton.addTarget(self, action: #selector(nextTapped), for: .touchUpInside)
        queue.addTarget(self, action: #selector(queueTapped), for: .touchUpInside)
        // One row of bare glyphs: Lyrics, rewind, play, fast-forward, the queue.
        [lyrics, previous, play, nextButton, queue].forEach(transport.addArrangedSubview)
        transport.distribution = .equalSpacing
        transport.alignment = .center

        output.titleLabel?.font = Fonts.font(15, .regular, .subheadline)
        output.titleLabel?.lineBreakMode = .byTruncatingTail
        output.imageEdgeInsets = UIEdgeInsets(top: 0, left: -5, bottom: 0, right: 5)
        output.titleEdgeInsets = UIEdgeInsets(top: 0, left: 5, bottom: 0, right: -5)
        output.contentEdgeInsets = UIEdgeInsets(top: 0, left: 19, bottom: 0, right: 19)
        output.heightAnchor.constraint(equalToConstant: 48).isActive = true
        output.addTarget(self, action: #selector(devicesTapped), for: .touchUpInside)
        outputs.attach(to: view)
        let outputRow = UIStackView(arrangedSubviews: [output])
        outputRow.alignment = .center
        outputRow.axis = .vertical

        let column = UIStackView(arrangedSubviews: [songRow, seek, times, transport, outputRow])
        column.axis = .vertical
        column.spacing = 4
        column.setCustomSpacing(10, after: songRow)
        column.setCustomSpacing(8, after: times)
        column.setCustomSpacing(6, after: transport)

        panelArea.isHidden = true
        panelFoot.translatesAutoresizingMaskIntoConstraints = false
        panelArea.addSubview(panelFoot)
        for v in [cover, panelArea, column] as [UIView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(v)
        }
        for v in [melt, shade] {
            v.translatesAutoresizingMaskIntoConstraints = false
            cover.addSubview(v)
            NSLayoutConstraint.activate([
                v.leadingAnchor.constraint(equalTo: cover.leadingAnchor),
                v.trailingAnchor.constraint(equalTo: cover.trailingAnchor),
                v.topAnchor.constraint(equalTo: cover.topAnchor),
                v.bottomAnchor.constraint(equalTo: cover.bottomAnchor),
            ])
        }
        for l in [songTitle, artist, album] as [UIView] {
            l.setContentCompressionResistancePriority(.required, for: .vertical)
            l.setContentHuggingPriority(.required, for: .vertical)
        }
        // As tall as a page's hero (`HeroHeader.deeper` past square), held to the end of the title row.
        let deep = cover.heightAnchor.constraint(equalTo: cover.widthAnchor, constant: HeroHeader.deeper)
        deep.priority = .defaultHigh
        NSLayoutConstraint.activate([
            // The artwork from the top, as wide as the screen, reaching down behind the title.
            cover.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            cover.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            cover.topAnchor.constraint(equalTo: view.topAnchor),
            cover.bottomAnchor.constraint(lessThanOrEqualTo: songRow.bottomAnchor),
            deep,
            panelArea.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 8),
            panelArea.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            panelArea.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            panelArea.bottomAnchor.constraint(equalTo: column.topAnchor, constant: -6),
            panelFoot.leadingAnchor.constraint(equalTo: panelArea.leadingAnchor),
            panelFoot.trailingAnchor.constraint(equalTo: panelArea.trailingAnchor),
            panelFoot.bottomAnchor.constraint(equalTo: panelArea.bottomAnchor),
            panelFoot.heightAnchor.constraint(equalToConstant: 32),
            column.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: Space.gutter),
            column.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -Space.gutter + 8),
            column.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor, constant: -6),
            seek.trailingAnchor.constraint(equalTo: column.trailingAnchor, constant: -8),
            times.trailingAnchor.constraint(equalTo: column.trailingAnchor, constant: -8),
        ])
        closer = DragToClose(self, transition) { [weak self] pan in
            guard let self else { return false }
            return self.panel == .art || !self.panelArea.frame.contains(pan.location(in: self.view))
        }
        NotificationCenter.default.addObserver(self, selector: #selector(changed), name: .noriNow, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(paintSeal), name: .noriFavorites, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(changed), name: .noriJam, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(paintOutput), name: AVAudioSession.routeChangeNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(changed), name: UIApplication.didBecomeActiveNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(stopTicking), name: UIApplication.didEnterBackgroundNotification, object: nil)
        wear(Theme.page)
        changed()
        if opensQueue { show(.queue) }
    }

    override var preferredStatusBarStyle: UIStatusBarStyle { panel == .art ? .lightContent : Theme.statusBar }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        changed()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        stopTicking()
    }

    /// Swiped away over the lyrics: nobody reads them any more.
    deinit { if panel == .lyrics { nori_ios_lyrics_closed() } }

    @objc private func stopTicking() {
        ticker?.invalidate()
        ticker = nil
    }

    /// The card in `look`'s colors: the page, its ink and its quieter ink, the melt into it.
    private func wear(_ look: PageLook) {
        Theme.player = look
        view.backgroundColor = look.page
        (melt.layer as? CAGradientLayer)?.colors = look.melt.map { $0.cgColor }
        (melt.layer as? CAGradientLayer)?.locations = look.stops.map { NSNumber(value: Double($0)) }
        songTitle.textColor = look.ink
        songTitle.fadeColor = look.page
        artist.textColor = look.ink.withAlphaComponent(0.8)
        album.textColor = look.quiet
        for l in [elapsed, remaining, mixing] { l.textColor = look.quiet }
        seek.minimumTrackTintColor = look.ink
        seek.paint(look)
        seek.setThumbImage(PlayerCard.dot(8, look.accent), for: .normal)
        seek.setThumbImage(PlayerCard.dot(16, look.accent), for: .highlighted)
        for b in [seal, more, lyrics, previous, play, nextButton, queue] { b.look = look }
        (panelFoot.layer as? CAGradientLayer)?.colors = [look.page.withAlphaComponent(0).cgColor, look.page.cgColor]
        shown?.repaint()
        paintSeal()
        paintOutput()
    }

    /// The card changing to `look`, through a cross-fade while it is on screen.
    private func turn(to look: PageLook) {
        if view.window != nil && !Motion.plain {
            UIView.transition(with: view, duration: 0.3, options: [.transitionCrossDissolve, .allowUserInteraction], animations: { self.wear(look) })
        } else {
            wear(look)
        }
    }

    /// A full-screen sheet is up: the card is out of sight, though UIKit keeps it "appeared".
    private var covered: Bool {
        guard let sheet = presentedViewController else { return false }
        return sheet.modalPresentationStyle == .overFullScreen && !sheet.isBeingDismissed
    }

    /// The sheets call this as they close, so the clock starts again.
    @objc func changed() {
        let now = Core.shared.now
        // A jam guest's controls are those its role offers (the core's jam controls).
        let jam = now.jam ? Core.shared.jam : nil
        previous.isHidden = now.jam && (jam?.skip ?? 0) == 0
        nextButton.isHidden = previous.isHidden
        play.isHidden = now.jam && (jam?.play ?? 0) == 0
        seek.isUserInteractionEnabled = !now.jam || (jam?.seek ?? 0) != 0
        mixing.isHidden = !now.playing || !now.mixing
        paintOutput()
        guard let song = now.song else {
            stopTicking()
            songTitle.text = Say.nothingPlaying
            artist.text = ""
            album.text = ""
            seal.isHidden = true
            return
        }
        songTitle.text = song.title
        artist.text = song.subtitle
        album.text = Say.album(song.album, id: song.albumId)
        paintSeal()
        if panel == .lyrics && lyricsSong != song.key { show(.lyrics) }
        if paintedCover != song.cover {
            paintedCover = song.cover
            cover.show(song.cover, points: PlayerCard.coverPoints)
            if Theme.coversTint && !song.cover.isEmpty {
                let id = song.cover
                Core.shared.coverLook(id) { [weak self] look in
                    guard let self, let look, self.paintedCover == id else { return }
                    self.turn(to: look)
                }
            } else {
                turn(to: Theme.page)
            }
        }
        // A jam guest's says what its controls say: paused here while the jam plays on.
        let playing = jam?.playing ?? now.playing
        play.setImage(playing ? Glyph.bigPause : Glyph.bigPlay, for: .normal)
        play.accessibilityLabel = playing ? Say.pause : Say.play
        paintTime()
        if now.playing && !song.station && view.window != nil && !covered && UIApplication.shared.applicationState == .active {
            tick()
        } else {
            stopTicking()
        }
    }

    /// Where the sound goes: what plays (another device's glyph, lit), or the jam in its place.
    @objc private func paintOutput() {
        let now = Core.shared.now
        let look = Theme.player
        let glyph: UIImage, words: String, lit: Bool
        if now.jam {
            glyph = Glyph.jam
            words = Core.shared.jam?.strip ?? Say.jamGuest
            lit = (Core.shared.jam?.listeners.count ?? 0) > 0
        } else if let device = now.device {
            glyph = Glyph.device(now.deviceKind, 22)
            words = device
            lit = true
        } else {
            let o = OutputLook.now()
            glyph = Glyph.output(o.glyph, 22)
            words = Say.outputName(port: o.port, name: o.name)
            lit = false
            output.accessibilityLabel = Say.outputDescription(port: o.port, name: o.name)
        }
        let colour = lit ? (now.jam ? look.accent : look.ink) : look.quiet
        output.setImage(glyph, for: .normal)
        output.setTitle(words, for: .normal)
        output.tintColor = colour
        output.setTitleColor(colour, for: .normal)
    }

    /// Paints the times again as the song's next second begins: once a second, where a timer of its own
    /// rhythm would need two to be on time.
    private func tick() {
        ticker?.invalidate()
        let now = Core.shared.now
        let left = now.buffering || now.pace <= 0 ? 1 : Double(1000 - now.position % 1000) / 1000 / now.pace + 0.02
        ticker = Timer.scheduledTimer(withTimeInterval: left, repeats: false) { [weak self] _ in
            self?.paintTime()
            self?.tick()
        }
        ticker?.tolerance = 0.05
    }

    private func paintTime() {
        guard !scrubbing else { return }
        let now = Core.shared.now
        // A station runs on without an end: that it is live stands where the times would.
        if now.song?.station == true {
            seek.isEnabled = false
            seek.mix = nil
            seek.value = 0
            elapsed.text = ""
            remaining.text = Say.live
            return
        }
        let total = (now.song?.seconds ?? 0) * 1000
        let at = total > 0 ? min(now.position, total) : now.position
        seek.isEnabled = total > 0
        seek.mix = now.mixOut
        seek.maximumValue = Float(max(total, 1))
        seek.value = total > 0 ? Float(at) : 0
        elapsed.text = Fmt.clock(ms: at)
        remaining.text = "-" + Fmt.clock(ms: max(0, total - at))
    }

    private static func dot(_ d: CGFloat, _ colour: UIColor) -> UIImage {
        UIGraphicsBeginImageContextWithOptions(CGSize(width: d, height: d), false, 0)
        colour.setFill()
        UIBezierPath(ovalIn: CGRect(x: 0, y: 0, width: d, height: d)).fill()
        let image = UIGraphicsGetImageFromCurrentImageContext() ?? UIImage()
        UIGraphicsEndImageContext()
        return image
    }

    /// VoiceOver's way out, the card having no button for it.
    override func accessibilityPerformEscape() -> Bool {
        dismiss(animated: true)
        return true
    }

    @objc private func scrubBegan() { scrubbing = true }

    @objc private func scrubMoved() {
        let total = Int(seek.maximumValue)
        let at = Int(seek.value)
        elapsed.text = Fmt.clock(ms: at)
        remaining.text = "-" + Fmt.clock(ms: max(0, total - at))
    }

    @objc private func scrubEnded() {
        scrubbing = false
        nori_ios_seek(Int64(seek.value))
    }

    @objc private func playTapped() { nori_ios_toggle() }
    @objc private func nextTapped() { nori_ios_next() }
    @objc private func previousTapped() { nori_ios_previous() }

    /// The seal where songs carry favorites: in the accent when the song is one.
    @objc private func paintSeal() {
        guard let song = Core.shared.now.song else { return }
        let on = Core.shared.isFavorite(song)
        seal.setImage(on ? Glyph.sealed : Glyph.seal, for: .normal)
        seal.lit = on
        seal.isHidden = song.external || song.station || !Core.shared.rules.stars
    }

    @objc private func sealTapped() {
        guard let song = Core.shared.now.song else { return }
        Core.shared.favorite(song, !Core.shared.isFavorite(song))
        paintSeal()
    }

    @objc private func artistTapped() {
        guard let song = Core.shared.now.song, !song.artistId.isEmpty else { return }
        go(PageController(kind: NORI_PAGE_ARTIST, arg: song.artistId, title: song.subtitle))
    }

    @objc private func albumTapped() {
        guard let song = Core.shared.now.song, !song.albumId.isEmpty else { return }
        go(PageController(kind: NORI_PAGE_ALBUM, arg: song.albumId, title: song.album))
    }

    /// The song's menu, the core's.
    @objc private func moreTapped() {
        guard let song = Core.shared.now.song else { return }
        let list = nori_ios_keep_now(Core.shared.token())
        guard list != 0 else { return }
        SongMenu.show(song, token: list, index: 0, from: self, player: true) { [weak self] page in
            self?.go(page)
        }
    }

    /// Closes the card and opens `page` in the visible tab.
    private func go(_ page: UIViewController) {
        let shell = presentingViewController as? ShellController
        dismiss(animated: true) {
            shell?.current.pushViewController(page, animated: true)
        }
    }

    @objc private func lyricsTapped() { show(panel == .lyrics ? .art : .lyrics) }

    @objc private func queueTapped() { show(panel == .queue ? .art : .queue) }

    /// `next` in the artwork's place; the artwork again is the panel put away. The new state is laid out at
    /// once under a picture of the old one, and that picture alone fades: one thing moving, at one speed.
    private func show(_ next: Panel) {
        let before = view.window == nil || Motion.plain ? nil : view.snapshotView(afterScreenUpdates: false)
        crossfade?.removeFromSuperview()
        let old = shown
        var child: (UIViewController & PlayerPanel)?
        let back = { [weak self] in self?.show(.art) ?? () }
        switch next {
        case .art: break
        case .lyrics:
            if let song = Core.shared.now.song {
                lyricsSong = song.key
                child = LyricsPanel(song: song, back: back) { [weak self] in self?.moreTapped() }
            }
        case .queue:
            child = QueuePanel(showPlayer: back)
        }
        // The next song's own lyrics open before the last ones are gone: only a panel that is not lyrics says
        // nobody reads them.
        if panel == .lyrics, child == nil || next != .lyrics { nori_ios_lyrics_closed() }
        panel = child == nil ? .art : next
        shown = child
        old?.willMove(toParent: nil)
        old?.view.removeFromSuperview()
        old?.removeFromParent()
        if let child {
            addChild(child)
            child.view.frame = panelArea.bounds
            child.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            panelArea.insertSubview(child.view, belowSubview: panelFoot)
            child.didMove(toParent: self)
        }
        let art = panel == .art
        panelArea.isHidden = art
        cover.isHidden = !art
        songRow.isHidden = panel == .lyrics
        lyrics.lit = panel == .lyrics
        queue.lit = panel == .queue
        setNeedsStatusBarAppearanceUpdate()
        view.layoutIfNeeded()
        guard let before else { return }
        before.isUserInteractionEnabled = false
        view.addSubview(before)
        crossfade = before
        UIView.animate(withDuration: 0.22, delay: 0, options: .allowUserInteraction, animations: { before.alpha = 0 }, completion: { _ in
            before.removeFromSuperview()
        })
    }

    /// The output button: nori's devices with this iPod's outputs among them, where remote control is on
    /// or offline mode is offered, else just the outputs; the jam's queue where a jam is.
    @objc private func devicesTapped() {
        if Core.shared.now.jam {
            queueTapped()
        } else if Core.shared.now.remote || Core.shared.now.offline {
            stopTicking()
            present(DevicesSheet { [weak self] page in self?.go(page) }, animated: false)
        } else {
            outputs.show()
        }
    }
}

/// The card sliding up from below and back down, by itself or under a finger (`interaction`). UIKit
/// sets the frames as it presents, so the move animates frames too.
final class CardTransition: NSObject, UIViewControllerTransitioningDelegate, UIViewControllerAnimatedTransitioning {
    /// Set while a finger drives the move; cleared when it ends.
    var interaction: UIPercentDrivenInteractiveTransition?

    func animationController(forPresented presented: UIViewController, presenting: UIViewController, source: UIViewController) -> UIViewControllerAnimatedTransitioning? { self }

    func animationController(forDismissed dismissed: UIViewController) -> UIViewControllerAnimatedTransitioning? { self }

    func interactionControllerForPresentation(using animator: UIViewControllerAnimatedTransitioning) -> UIViewControllerInteractiveTransitioning? { interaction }

    func interactionControllerForDismissal(using animator: UIViewControllerAnimatedTransitioning) -> UIViewControllerInteractiveTransitioning? { interaction }

    func transitionDuration(using context: UIViewControllerContextTransitioning?) -> TimeInterval { 0.35 }

    func animateTransition(using context: UIViewControllerContextTransitioning) {
        let opening = context.viewController(forKey: .to)?.isBeingPresented == true
        guard let card = context.view(forKey: opening ? .to : .from) else {
            return context.completeTransition(false)
        }
        let shown = context.containerView.bounds
        let below = shown.offsetBy(dx: 0, dy: shown.height)
        if opening {
            context.containerView.addSubview(card)
            card.frame = below
        }
        // Linear under a finger, so the card stays under it; eased when it runs by itself.
        let curve: UIView.AnimationOptions = context.isInteractive ? .curveLinear : .curveEaseOut
        UIView.animate(withDuration: transitionDuration(using: context), delay: 0, options: curve, animations: {
            card.frame = opening ? shown : below
        }, completion: { _ in
            let done = !context.transitionWasCancelled
            if opening && !done { card.removeFromSuperview() }
            self.interaction = nil
            context.completeTransition(done)
        })
    }
}

/// What stands in the artwork's place on the player.
protocol PlayerPanel: AnyObject {
    /// The player's colors moved.
    func repaint()
}

/// The lyrics in the artwork's place, as Android's: the song at the head, its cover and names going back
/// to the artwork, its seal and menu beside them, then the lines.
final class LyricsPanel: UIViewController, PlayerPanel {
    private let song: Item
    private let lines: LyricsCard
    private let back: () -> Void
    private let menu: () -> Void
    private let name = label(Fonts.font(16, .semibold, .headline), Theme.Card.label)
    private let artist = label(Fonts.font(13, .regular, .footnote), Theme.Card.secondary)
    private let seal = GlyphButton(Glyph.sealSmall, Say.favorite, side: 44)
    private let more = GlyphButton(Glyph.moreSmall, Say.more, side: 44)
    private let edge = UnderEdge(Theme.player.page)

    init(song: Item, back: @escaping () -> Void, more: @escaping () -> Void) {
        self.song = song
        self.back = back
        menu = more
        lines = LyricsCard(song: song.key)
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        let art = CoverView()
        art.layer.cornerRadius = 9
        art.show(song.cover, points: 64)
        art.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([art.widthAnchor.constraint(equalToConstant: 64), art.heightAnchor.constraint(equalToConstant: 64)])
        name.text = song.title
        artist.text = song.subtitle
        let words = UIStackView(arrangedSubviews: [name, artist])
        words.axis = .vertical
        words.spacing = 2
        let thing = UIStackView(arrangedSubviews: [art, words])
        thing.spacing = 12
        thing.alignment = .center
        thing.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(backTapped)))
        seal.addTarget(self, action: #selector(sealTapped), for: .touchUpInside)
        more.addTarget(self, action: #selector(moreTapped), for: .touchUpInside)
        let head = UIStackView(arrangedSubviews: [thing, seal, more])
        head.alignment = .center
        addChild(lines)
        for v in [head, lines.view!] {
            v.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(v)
        }
        NSLayoutConstraint.activate([
            head.topAnchor.constraint(equalTo: view.topAnchor, constant: 4),
            head.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: Space.gutter),
            head.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -Space.tight),
            lines.view.topAnchor.constraint(equalTo: head.bottomAnchor, constant: 8),
            lines.view.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            lines.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            lines.view.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        lines.didMove(toParent: self)
        edge.pin(in: view, under: lines.view.topAnchor)
        edge.follow(lines.tableView)
        NotificationCenter.default.addObserver(self, selector: #selector(paintSeal), name: .noriFavorites, object: nil)
        repaint()
    }

    func repaint() {
        name.textColor = Theme.Card.label
        artist.textColor = Theme.Card.secondary
        seal.look = Theme.player
        more.look = Theme.player
        edge.paint(Theme.player.page)
        paintSeal()
        lines.repaint()
    }

    @objc private func paintSeal() {
        let on = Core.shared.isFavorite(song)
        seal.setImage(on ? Glyph.sealedSmall : Glyph.sealSmall, for: .normal)
        seal.lit = on
        seal.isHidden = song.external || song.station || !Core.shared.rules.stars
    }

    @objc private func sealTapped() {
        Core.shared.favorite(song, !Core.shared.isFavorite(song))
        paintSeal()
    }

    @objc private func backTapped() { back() }
    @objc private func moreTapped() { menu() }
}

/// A drag down that closes a sheet under the finger through its `CardTransition`; let go early or
/// slowly and it comes back. `starts` says where on the sheet such a drag may begin.
final class DragToClose: NSObject, UIGestureRecognizerDelegate {
    /// How far a drag must go to close.
    private static let far: CGFloat = 120
    private weak var sheet: UIViewController?
    private let transition: CardTransition
    private let starts: (UIPanGestureRecognizer) -> Bool

    init(_ sheet: UIViewController, _ transition: CardTransition,
         starts: @escaping (UIPanGestureRecognizer) -> Bool = { _ in true }) {
        self.sheet = sheet
        self.transition = transition
        self.starts = starts
        super.init()
        let pan = UIPanGestureRecognizer(target: self, action: #selector(dragged(_:)))
        pan.delegate = self
        sheet.view.addGestureRecognizer(pan)
    }

    func gestureRecognizerShouldBegin(_ g: UIGestureRecognizer) -> Bool {
        guard let pan = g as? UIPanGestureRecognizer, let view = sheet?.view else { return true }
        let v = pan.velocity(in: view)
        return v.y > abs(v.x) && starts(pan)
    }

    @objc private func dragged(_ g: UIPanGestureRecognizer) {
        guard let sheet else { return }
        // In the window's space: the sheet itself moves with the finger.
        let y = max(0, g.translation(in: sheet.view.window).y)
        switch g.state {
        case .began:
            guard sheet.presentedViewController == nil else { return }
            transition.interaction = UIPercentDrivenInteractiveTransition()
            sheet.dismiss(animated: true)
        case .changed:
            transition.interaction?.update(min(1, y / max(1, sheet.view.bounds.height)))
        case .ended, .cancelled:
            guard let drive = transition.interaction else { return }
            let closes = g.state == .ended && (y > DragToClose.far || g.velocity(in: sheet.view.window).y > 900)
            if closes { drive.finish() } else { drive.cancel() }
        default:
            break
        }
    }
}

/// One lyric line drawn with CoreText: the first `sung` UTF-16 units at `strength`, the rest at `rest`,
/// the edge moving smoothly inside a character.
final class LyricLineView: UIView {
    static let font = Fonts.font(24, .semibold, .title2)
    /// Backing vocals, under their line, as Android's.
    static let backingFont = Fonts.font(17, .regular, .body)
    let font: UIFont
    private var framesetter: CTFramesetter?
    private var drawn: CTFrame?
    var text = "" {
        didSet {
            guard text != oldValue else { return }
            framesetter = CTFramesetterCreateWithAttributedString(LyricLineView.attributed(text, font))
            drawn = nil
            accessibilityLabel = text
            setNeedsDisplay()
        }
    }
    var sung: CGFloat = .greatestFiniteMagnitude { didSet { if sung != oldValue { setNeedsDisplay() } } }
    var strength: CGFloat = 1 { didSet { if strength != oldValue { setNeedsDisplay() } } }
    var rest: CGFloat = 1 { didSet { if rest != oldValue { setNeedsDisplay() } } }

    init(font: UIFont) {
        self.font = font
        super.init(frame: .zero)
        isOpaque = false
        backgroundColor = .clear
        // Drawn, not a label: VoiceOver reads the line from here.
        isAccessibilityElement = true
        accessibilityTraits = .staticText
    }

    required init?(coder: NSCoder) { fatalError() }

    /// The colour comes from the context, so one frame draws at either strength.
    private static func attributed(_ text: String, _ font: UIFont) -> NSAttributedString {
        NSAttributedString(string: text, attributes: [
            .font: font,
            NSAttributedString.Key(kCTForegroundColorFromContextAttributeName as String): true,
        ])
    }

    static func height(_ text: String, font: UIFont = LyricLineView.font, width: CGFloat) -> CGFloat {
        let setter = CTFramesetterCreateWithAttributedString(attributed(text, font))
        let size = CTFramesetterSuggestFrameSizeWithConstraints(setter, CFRange(location: 0, length: 0), nil,
                                                                CGSize(width: width, height: .greatestFiniteMagnitude), nil)
        return ceil(size.height)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        drawn = nil
        setNeedsDisplay()
    }

    override func draw(_ rect: CGRect) {
        guard let setter = framesetter, let ctx = UIGraphicsGetCurrentContext() else { return }
        if drawn == nil {
            drawn = CTFramesetterCreateFrame(setter, CFRange(location: 0, length: 0), CGPath(rect: bounds, transform: nil), nil)
        }
        guard let frame = drawn, let lines = CTFrameGetLines(frame) as? [CTLine] else { return }
        var origins = [CGPoint](repeating: .zero, count: lines.count)
        CTFrameGetLineOrigins(frame, CFRange(location: 0, length: 0), &origins)
        ctx.textMatrix = .identity
        ctx.translateBy(x: 0, y: bounds.height)
        ctx.scaleBy(x: 1, y: -1)
        let label = Theme.Card.label
        for (line, origin) in zip(lines, origins) {
            let range = CTLineGetStringRange(line)
            let from = CGFloat(range.location), to = CGFloat(range.location + range.length)
            let edge: CGFloat
            if sung >= to {
                edge = bounds.width
            } else if sung <= from {
                edge = 0
            } else {
                let i = Int(sung)
                let x0 = CTLineGetOffsetForStringIndex(line, i, nil)
                let x1 = CTLineGetOffsetForStringIndex(line, min(i + 1, range.location + range.length), nil)
                edge = origin.x + x0 + (x1 - x0) * (sung - CGFloat(i))
            }
            var ascent: CGFloat = 0, descent: CGFloat = 0
            CTLineGetTypographicBounds(line, &ascent, &descent, nil)
            let band = CGRect(x: 0, y: origin.y - descent - 2, width: bounds.width, height: ascent + descent + 4)
            for (part, alpha) in [(CGRect(x: 0, y: band.minY, width: edge, height: band.height), strength),
                                  (CGRect(x: edge, y: band.minY, width: bounds.width - edge, height: band.height), rest)]
                where part.width > 0 {
                ctx.saveGState()
                ctx.clip(to: part)
                ctx.setFillColor(label.withAlphaComponent(alpha).cgColor)
                ctx.textPosition = origin
                CTLineDraw(line, ctx)
                ctx.restoreGState()
            }
        }
    }
}

/// A lyric line and the backing vocals sung over it, under it.
final class LyricCell: UITableViewCell {
    static let id = "lyric"
    static let inset = UIEdgeInsets(top: 6, left: 20, bottom: 6, right: 20)
    /// Between a line and its backing vocals.
    static let backingGap: CGFloat = 2
    let line = LyricLineView(font: LyricLineView.font)
    let backing = LyricLineView(font: LyricLineView.backingFont)

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = .clear
        selectionStyle = .none
        contentView.addSubview(line)
        contentView.addSubview(backing)
    }

    required init?(coder: NSCoder) { fatalError() }

    /// How tall the backing vocals `text` stand under their line at `width`, the gap included; 0 for none.
    static func backingHeight(_ text: String, width: CGFloat) -> CGFloat {
        text.isEmpty ? 0 : LyricLineView.height(text, font: LyricLineView.backingFont, width: width) + backingGap
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let r = contentView.bounds.inset(by: LyricCell.inset)
        let under = LyricCell.backingHeight(backing.text, width: r.width)
        line.frame = CGRect(x: r.minX, y: r.minY, width: r.width, height: r.height - under)
        backing.frame = CGRect(x: r.minX, y: line.frame.maxY + LyricCell.backingGap, width: r.width, height: max(0, under - LyricCell.backingGap))
        backing.isHidden = under == 0
    }
}

/// What paces the lyrics: a display link while a word fills, a one-shot timer between.
private enum Pacer {
    case still
    case timer(Timer)
    case link(CADisplayLink)
}

/// The song's lyrics; the sung line lit and, with word times, filled word by word. Paced by the core's
/// clock: a display link only while a word fills, a one-shot timer between, nothing while paused,
/// waiting for bytes, out of sight or locked. A line tapped seeks there.
final class LyricsCard: UITableViewController {
    private let song: String
    private var lines: [String] = []
    /// Each line's backing vocals; empty for none.
    private var backings: [String] = []
    private var synced = false
    private var clock: OpaquePointer?
    private var sweeps = false
    private var active = -1
    private var sung: CGFloat = 0
    private var backingSung: CGFloat = 0
    private var pacer = Pacer.still
    private var heights: [CGFloat] = []
    private let unsung = CGFloat(nori_ios_lyric_unsung())
    /// The panel's soft foot, where a line is not read.
    private static let footFade: CGFloat = 32
    private var measuredWidth: CGFloat = 0
    private var placed = false

    init(song: String) {
        self.song = song
        super.init(style: .plain)
    }

    required init?(coder: NSCoder) { fatalError() }

    deinit {
        nori_ios_lyric_free(clock)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        tableView.backgroundColor = .clear
        tableView.separatorStyle = .none
        // Exact heights: an estimate puts a long line in the wrong place when the list scrolls to it.
        tableView.estimatedRowHeight = 0
        tableView.contentInset = UIEdgeInsets(top: 8, left: 0, bottom: 200, right: 0)
        tableView.register(LyricCell.self, forCellReuseIdentifier: LyricCell.id)
        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(arrived(_:)), name: .noriLyrics, object: nil)
        center.addObserver(self, selector: #selector(moved), name: .noriNow, object: nil)
        center.addObserver(self, selector: #selector(moved), name: UIApplication.didBecomeActiveNotification, object: nil)
        center.addObserver(self, selector: #selector(stop), name: UIApplication.didEnterBackgroundNotification, object: nil)
        load()
        song.withCString { nori_ios_lyrics($0) }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        tick(force: true)
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        stop()
    }

    /// The player's colors moved: the lines are drawn again in them.
    func repaint() {
        for case let cell as LyricCell in tableView.visibleCells {
            cell.line.setNeedsDisplay()
            cell.backing.setNeedsDisplay()
        }
    }

    @objc private func arrived(_ n: Notification) {
        guard n.object as? String == song else { return }
        load()
    }

    /// A seek, a pause or a resume: the clock is asked at once.
    @objc private func moved() { tick(force: true) }

    private func load() {
        nori_ios_lyric_free(clock)
        clock = nil
        guard let d = song.withCString({ takenJSON(nori_ios_lyrics_page($0)) }) as? [String: Any] else {
            if lines.isEmpty { lines = [Say.lookingForLyrics] }
            reloadLines()
            return
        }
        synced = d["synced"] as? Bool ?? false
        let rows = d["lines"] as? [[String: Any]] ?? []
        lines = rows.map { $0["t"] as? String ?? "" }
        backings = rows.map { $0["b"] as? String ?? "" }
        if lines.isEmpty {
            synced = false
            lines = [d["failed"] as? Bool == true ? Say.lyricsFailed : Say.noLyrics]
        }
        clock = song.withCString { nori_ios_lyric_clock($0, Int64(Core.shared.now.position)) }
        sweeps = clock.map { nori_ios_lyric_sweeps($0) == 1 } ?? false
        active = -1
        placed = false
        reloadLines()
        tick(force: true)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        if tableView.bounds.width != measuredWidth { reloadLines() }
    }

    private func reloadLines() {
        measuredWidth = tableView.bounds.width
        let width = max(1, tableView.bounds.width) - LyricCell.inset.left - LyricCell.inset.right
        heights = lines.indices.map { i in
            LyricLineView.height(lines[i], width: width) + LyricCell.backingHeight(backing(i), width: width) + LyricCell.inset.top + LyricCell.inset.bottom
        }
        tableView.reloadData()
    }

    @objc private func stop() {
        switch pacer {
        case .timer(let t): t.invalidate()
        case .link(let l): l.invalidate()
        case .still: break
        }
        pacer = .still
    }

    @objc private func frame() { tick(force: false) }

    private func tick(force: Bool) {
        guard let clock, view.window != nil, UIApplication.shared.applicationState == .active else { return stop() }
        let now = Core.shared.now
        var step = NoriLyricStep()
        nori_ios_lyric_advance(clock, Int64(now.position), 1, force ? 1 : 0, &step)
        if step.redraw != 0 { show(step) }
        // While bytes are on their way, or paused once the fade is over, the place stands still: nothing runs.
        guard now.moving, step.wait > 0 else { return stop() }
        if sweeps && step.still == 0 {
            let l: CADisplayLink
            if case .link(let running) = pacer {
                l = running
            } else {
                stop()
                l = CADisplayLink(target: self, selector: #selector(frame))
                l.add(to: .main, forMode: .common)
                pacer = .link(l)
            }
            l.preferredFramesPerSecond = max(1, 60 / Int(step.wait))
        } else {
            stop()
            let t = Timer(timeInterval: Double(step.wait) / 1000, repeats: false) { [weak self] _ in self?.tick(force: false) }
            t.tolerance = 0.01
            RunLoop.main.add(t, forMode: .common)
            pacer = .timer(t)
        }
    }

    private func show(_ step: NoriLyricStep) {
        let was = active
        active = Int(step.active)
        sung = CGFloat(step.sung)
        backingSung = CGFloat(step.backing_sung)
        guard active != was else {
            if active >= 0, active < lines.count, let cell = tableView.cellForRow(at: IndexPath(row: active, section: 0)) as? LyricCell {
                paint(cell, row: active)
            }
            return
        }
        let glide = UIAccessibility.isReduceMotionEnabled ? 0 : Double(step.glide_ms) / 1000
        for case let cell as LyricCell in tableView.visibleCells {
            guard let row = tableView.indexPath(for: cell)?.row else { continue }
            UIView.transition(with: cell.contentView, duration: glide, options: .transitionCrossDissolve, animations: {
                self.paint(cell, row: row)
            })
        }
        // The first place is taken at once: the lines do not fly in as the panel opens.
        if active >= 0, active < lines.count {
            bring(active, animated: placed && glide > 0)
            placed = true
        }
    }

    /// The line in the middle of what shows, or from the top when it is taller than that: never cut.
    private func bring(_ row: Int, animated: Bool) {
        let rect = tableView.rectForRow(at: IndexPath(row: row, section: 0))
        let room = tableView.bounds.height - LyricsCard.footFade
        let y = rect.minY - max(UnderEdge.height, (room - rect.height) / 2)
        tableView.setContentOffset(CGPoint(x: 0, y: max(-tableView.adjustedContentInset.top, y)), animated: animated)
    }

    private func backing(_ row: Int) -> String { row < backings.count ? backings[row] : "" }

    private func paint(_ cell: LyricCell, row: Int) {
        let strength = CGFloat(nori_ios_lyric_strength(synced ? 1 : 0, Int32(row), Int32(active)))
        for (view, fill) in [(cell.line, sung), (cell.backing, backingSung)] {
            view.strength = strength
            if row == active && sweeps {
                view.sung = fill
                view.rest = min(unsung, strength)
            } else {
                view.sung = .greatestFiniteMagnitude
                view.rest = strength
            }
        }
    }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int { lines.count }

    override func tableView(_ tableView: UITableView, heightForRowAt indexPath: IndexPath) -> CGFloat {
        indexPath.row < heights.count ? heights[indexPath.row] : 44
    }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = tableView.dequeueReusableCell(withIdentifier: LyricCell.id, for: indexPath) as! LyricCell
        cell.line.text = lines[indexPath.row]
        cell.backing.text = backing(indexPath.row)
        cell.setNeedsLayout()
        paint(cell, row: indexPath.row)
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        guard synced, let clock else { return }
        // The line lights at once; the clock stands while the engine waits for bytes.
        let at = nori_ios_lyric_tap(clock, Int32(indexPath.row))
        if at >= 0 { nori_ios_seek(at) }
        tick(force: true)
    }
}

/// The lock screen's picture: the cover asked for, with what the core picked to stand in meanwhile, then its
/// artwork once it came.
private enum Art {
    case none
    case asked(String, MPMediaItemArtwork?)
    case shown(String, MPMediaItemArtwork)
}

/// The lock screen, Control Center, the EarPods clicker and Bluetooth controls; the system volume
/// fed to loudness compensation.
final class NowPlaying: NSObject {
    static let shared = NowPlaying()
    private var art = Art.none
    /// How often the cover that did not come was asked for again.
    private var artTries = (id: "", n: 0)
    private var volumeWatch: NSKeyValueObservation?

    func start() {
        let c = MPRemoteCommandCenter.shared()
        c.playCommand.addTarget { _ in nori_ios_media_key(0); return .success }
        c.pauseCommand.addTarget { _ in nori_ios_media_key(1); return .success }
        c.togglePlayPauseCommand.addTarget { _ in nori_ios_media_key(2); return .success }
        c.nextTrackCommand.addTarget { _ in nori_ios_media_key(3); return .success }
        c.previousTrackCommand.addTarget { _ in nori_ios_media_key(4); return .success }
        c.changePlaybackPositionCommand.addTarget { event in
            guard let e = event as? MPChangePlaybackPositionCommandEvent else { return .commandFailed }
            nori_ios_seek(Int64(e.positionTime * 1000))
            return .success
        }
        NotificationCenter.default.addObserver(self, selector: #selector(changed), name: .noriNow, object: nil)
        let session = AVAudioSession.sharedInstance()
        nori_ios_volume(session.outputVolume)
        volumeWatch = session.observe(\.outputVolume, options: [.new]) { s, _ in
            nori_ios_volume(s.outputVolume)
        }
    }

    @objc private func changed() {
        let now = Core.shared.now
        guard now.system, let song = now.song else {
            MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
            return
        }
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: song.title,
            MPMediaItemPropertyArtist: song.subtitle,
            MPMediaItemPropertyAlbumTitle: song.album,
            MPMediaItemPropertyPlaybackDuration: Double(song.seconds),
            MPNowPlayingInfoPropertyElapsedPlaybackTime: Double(now.ms) / 1000,
            MPNowPlayingInfoPropertyPlaybackRate: now.playing ? now.pace : 0.0,
            MPNowPlayingInfoPropertyPlaybackQueueIndex: max(0, now.index),
            MPNowPlayingInfoPropertyPlaybackQueueCount: now.length,
        ]
        switch art {
        case .shown(song.cover, let artwork):
            info[MPMediaItemPropertyArtwork] = artwork
        case .asked(song.cover, let standIn):
            if let standIn { info[MPMediaItemPropertyArtwork] = standIn }
        case _ where song.cover.isEmpty:
            break
        default:
            let id = song.cover
            art = .asked(id, nil)
            // At the player card's own size, kept in the cache: the card then opens on its picture. One in
            // memory comes during the request, and goes into `info` below.
            let px = PlayerCard.coverPx
            var asking = true
            let asked = CoverCache.opened
            _ = Core.shared.cover(id, px: px) { [weak self] image, standIn in
                guard let image else {
                    // Asked again twice, some while on: the network was away, or the server.
                    if !standIn, let self, case .asked(id, _) = self.art {
                        if self.artTries.id != id { self.artTries = (id, 0) }
                        guard self.artTries.n < 2 else { return }
                        self.artTries.n += 1
                        DispatchQueue.main.asyncAfter(deadline: .now() + (self.artTries.n == 1 ? 15 : 120)) { [weak self] in
                            guard let self, case .asked(id, _) = self.art else { return }
                            self.art = .none
                            self.changed()
                        }
                    }
                    return
                }
                if !standIn { CoverCache.put(image, id, px, asked: asked) }
                guard let self, case .asked(id, let shown) = self.art else { return }
                let artwork = MPMediaItemArtwork(boundsSize: image.size) { _ in image }
                if standIn {
                    guard shown == nil else { return }
                    self.art = .asked(id, artwork)
                } else {
                    self.art = .shown(id, artwork)
                }
                if !asking { self.changed() }
            }
            asking = false
            switch art {
            case .asked(_, let artwork?), .shown(_, let artwork): info[MPMediaItemPropertyArtwork] = artwork
            default: break
            }
        }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }
}

/// The player's title as Android's `readable` line: one too long for its width waits, walks sideways round
/// to its start again, twice, then settles with a soft right edge. It reads out when its text changes and
/// when it comes into view; a line that fits stays still. Core Animation moves it, off the main thread.
final class ReadingLine: UIView {
    private let strip = UIView()
    private let first = UILabel()
    private let second = UILabel()
    private let fade = CAGradientLayer()
    private var fresh = true

    private static let delay: CFTimeInterval = 2.6
    private static let gap: CGFloat = 46
    private static let speed: CGFloat = 26
    private static let soft: CGFloat = 20
    private static let walks: Float = 2

    var text: String? {
        get { first.text }
        set {
            guard newValue != first.text else { return }
            first.text = newValue
            second.text = newValue
            accessibilityLabel = newValue
            strip.layer.removeAnimation(forKey: "walk")
            fresh = true
            invalidateIntrinsicContentSize()
            setNeedsLayout()
        }
    }
    var font: UIFont {
        get { first.font }
        set { first.font = newValue; second.font = newValue; invalidateIntrinsicContentSize() }
    }
    var textColor: UIColor {
        get { first.textColor }
        set { first.textColor = newValue; second.textColor = newValue }
    }
    /// The page the soft edge fades into.
    var fadeColor = Theme.Card.background {
        didSet { fade.colors = [fadeColor.cgColor, fadeColor.cgColor, UIColor.clear.cgColor] }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        clipsToBounds = true
        isAccessibilityElement = true
        addSubview(strip)
        strip.addSubview(first)
        strip.addSubview(second)
        fade.startPoint = CGPoint(x: 0, y: 0.5)
        fade.endPoint = CGPoint(x: 1, y: 0.5)
        fade.colors = [Theme.Card.background.cgColor, Theme.Card.background.cgColor, UIColor.clear.cgColor]
    }
    required init?(coder: NSCoder) { fatalError() }

    override var intrinsicContentSize: CGSize {
        CGSize(width: UIView.noIntrinsicMetric, height: first.intrinsicContentSize.height)
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil {
            strip.layer.removeAnimation(forKey: "walk")
        } else {
            fresh = true
            setNeedsLayout()
        }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let needs = first.intrinsicContentSize.width
        let over = needs > bounds.width + 1
        let h = bounds.height
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        first.frame = CGRect(x: 0, y: 0, width: over ? needs : bounds.width, height: h)
        second.frame = CGRect(x: needs + ReadingLine.gap, y: 0, width: needs, height: h)
        second.isHidden = !over
        strip.frame = CGRect(x: 0, y: 0, width: over ? second.frame.maxX : bounds.width, height: h)
        if over {
            fade.frame = bounds
            fade.locations = [0, NSNumber(value: Double(1 - ReadingLine.soft / max(bounds.width, ReadingLine.soft))), 1]
            layer.mask = fade
        } else {
            layer.mask = nil
        }
        CATransaction.commit()
        guard fresh, window != nil else { return }
        fresh = false
        strip.layer.removeAnimation(forKey: "walk")
        guard over, !UIAccessibility.isReduceMotionEnabled else { return }
        // Round to where the second copy stands, which looks the same as the start.
        let distance = needs + ReadingLine.gap
        let walk = CFTimeInterval(distance / ReadingLine.speed)
        let a = CAKeyframeAnimation(keyPath: "transform.translation.x")
        a.values = [0, 0, -distance]
        a.keyTimes = [0, NSNumber(value: ReadingLine.delay / (ReadingLine.delay + walk)), 1]
        a.duration = ReadingLine.delay + walk
        a.repeatCount = ReadingLine.walks
        strip.layer.add(a, forKey: "walk")
    }
}

/// The seek bar: a slider over a track of its own, which shows the mix out of the song in a stronger ink.
final class SeekSlider: UISlider {
    private let track = UIView()
    private let mark = UIView()
    /// Keep the mark attached to the track end as a plan arrives, changes or goes away.
    var mix: (Double, Double)? {
        didSet {
            guard mix?.0 != oldValue?.0 || mix?.1 != oldValue?.1 else { return }
            UIView.animate(withDuration: Motion.plain ? 0 : 0.28, delay: 0, options: [.beginFromCurrentState, .curveEaseInOut], animations: {
                self.placeMark()
                self.mark.alpha = self.mix == nil ? 0 : 1
            })
        }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        maximumTrackTintColor = .clear
        track.isUserInteractionEnabled = false
        track.clipsToBounds = true
        mark.alpha = 0
        track.addSubview(mark)
        insertSubview(track, at: 0)
    }

    required init?(coder: NSCoder) { fatalError() }

    func paint(_ look: PageLook) {
        track.backgroundColor = look.veil(0.22)
        mark.backgroundColor = look.veil(0.45)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let r = trackRect(forBounds: bounds)
        track.frame = r
        track.layer.cornerRadius = r.height / 2
        placeMark()
    }

    private func placeMark() {
        let r = track.bounds
        let drawn = mix ?? (1, 1)
        mark.frame = CGRect(x: r.width * CGFloat(drawn.0), y: 0, width: r.width * CGFloat(drawn.1 - drawn.0), height: r.height)
    }
}
