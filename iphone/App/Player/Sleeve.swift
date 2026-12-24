import CoreImage
import Observation
import SwiftUI

/// Where the sleeve is on the player's page: the cover's square scaled up to a taller box and cropped at the
/// sides, reaching up under the clock and down behind the title.
struct SleevePlace: Equatable {
    /// Width over height of the sleeve on a tall screen, and the most of the screen's height it takes on a wide one.
    private static let shape: CGFloat = 0.56, share: CGFloat = 9 / 19.5 / shape
    /// How far the title's block rises into the sleeve.
    static let rise = Space.titleRise + 98

    var rect: CGRect
    /// Sideways the sleeve is the page's left part, and its right edge is the soft one.
    var across = false

    static func height(_ width: CGFloat, screen: CGFloat) -> CGFloat { max(width, min(width / shape, screen * share)) }

    /// The square each record is, as tall as the sleeve or, on a wide one, as wide.
    var side: CGFloat { max(rect.width, rect.height) }
}

/// A cover as the sleeve draws it: the picture and the blurred copy its foot goes soft in.
final class SleevePicture {
    let cover: String
    let sharp: Image
    private let small: CIImage
    private var blurred: (band: [Float]?, image: Image)?

    /// Drawn at this many pixels a side; a sleeve crops the picture's sides away.
    static let px = 1200
    /// The blur's reach as a share of the picture's side, and the side it is worked out at.
    private static let sigma = 13.2 / 718, worked = 320.0
    private static let context = CIContext(options: [.cacheIntermediates: false, .workingColorSpace: CGColorSpace(name: CGColorSpace.sRGB) as Any])

    init(_ cover: String, _ image: UIImage) {
        self.cover = cover
        sharp = Image(uiImage: image)
        let whole = image.cgImage.map { CIImage(cgImage: $0) } ?? CIImage()
        let k = SleevePicture.worked / max(1, whole.extent.width)
        small = whole.transformed(by: CGAffineTransform(scaleX: k, y: k))
    }

    /// The blurred copy, in a white, cream or black page's own tint.
    func soft(_ band: [Float]?) -> Image {
        if let blurred, blurred.band == band { return blurred.image }
        var out = small.clampedToExtent().applyingGaussianBlur(sigma: SleevePicture.sigma * SleevePicture.worked)
        if let m = band {
            let row = { (r: Int) in CIVector(x: CGFloat(m[r]), y: CGFloat(m[r + 1]), z: CGFloat(m[r + 2]), w: 0) }
            out = out.applyingFilter("CIColorMatrix", parameters: ["inputRVector": row(0), "inputGVector": row(5), "inputBVector": row(10)])
        }
        let image = SleevePicture.context.createCGImage(out, from: small.extent, format: .RGBA8, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)).map { Image(decorative: $0, scale: 1) } ?? sharp
        blurred = (band, image)
        return image
    }
}

/// The records of the player: the song playing and those either side of it. A drag or a skip lifts the record
/// off the page, slides it out and brings the next one in, and only then does the song change; a song that
/// changes by itself does the same. The page's colors cross over with the record.
@MainActor @Observable
final class SleeveDeck {
    static let shared = SleeveDeck()

    /// A record: its song, cover, picture once it is here, and its page's colors.
    struct Record: Equatable {
        var song = Item([:])
        var picture: SleevePicture?
        var look: Look?
        var key: String { song.key }
        static func == (a: Record, b: Record) -> Bool { a.song.key == b.song.key && a.song.cover == b.song.cover && a.picture === b.picture && a.look == b.look }
    }

    private(set) var here = Record()
    private(set) var before: Record?
    private(set) var after: Record?
    /// The picture this song's fades in over, and how far it has.
    private(set) var last: SleevePicture?
    let fresh = Mover(1)

    /// Where the record is, in points; and in records while a song changes by itself.
    let offset = Mover(0), natural = Mover(0)
    /// 0 lying in the sleeve, 1 picked up: smaller, rounded, whole.
    let lift = Mover(0)
    private(set) var holding = false

    /// The page's colors, those they fade from, and how far they have.
    private(set) var look: Look?
    private(set) var fading: Look?
    let recolor = Mover(1)

    /// The song a skip asked the player for, until it is on it.
    @ObservationIgnored private var asked: (key: String, from: String, at: Date)?
    @ObservationIgnored private var restarts = false
    @ObservationIgnored private var pictures: [SleevePicture] = []
    @ObservationIgnored private var asking: Set<String> = []
    /// The still pictures plugins gave in place of songs' covers, by the songs' keys.
    @ObservationIgnored private var dressed: [String: String] = [:]
    @ObservationIgnored private(set) var place = SleevePlace(rect: .zero)

    static let gap: CGFloat = 18
    /// How much of the screen's width a record in the hand takes.
    private static let lifted: CGFloat = 0.86
    private static let turn: CGFloat = 0.3, flick: CGFloat = 380
    private static let give: CGFloat = 0.2, giveLimit: CGFloat = 0.06
    private static let drag = 520.0, button = 950.0

    func scale(_ lift: CGFloat) -> CGFloat {
        let held = place.side > 0 ? min(1, Self.lifted * place.rect.width / place.side) : 1
        return 1 - (1 - held) * min(1, max(0, lift))
    }

    /// From one record to the next.
    func span(_ lift: CGFloat) -> CGFloat { place.side * scale(lift) + Self.gap }

    /// Where the record in the sleeve is drawn.
    var at: CGFloat { offset.value + natural.value * span(lift.value) }

    /// How far the page's colors have crossed to the record coming in, and what they are.
    var arriving: (look: Look, share: CGFloat)? {
        let o = offset.value
        guard o != 0, let look = (o < 0 ? after : before)?.look else { return nil }
        return (look, min(1, abs(o) / max(1, span(Theme.shared.moves ? 1 : 0))))
    }

    func placed(_ p: SleevePlace) { place = p }

    // MARK: the song

    /// What plays, and the songs either side.
    func follow(_ now: Now, _ beside: (before: Item?, after: Item?, restarts: Bool)) {
        restarts = beside.restarts
        let song = now.song ?? Item([:])
        if let asked, song.key != asked.key {
            // The player has yet to answer a skip: its record is in the sleeve already.
            if song.key == asked.from, asked.at.timeIntervalSinceNow > -6 { return }
        }
        asked = nil
        if song.key != here.key {
            let was = here, went = song.key == after?.key ? -1 : song.key == before?.key ? 1 : 0
            let next = went < 0 ? after : went > 0 ? before : nil
            let slides = PlayerSheet.shared.stands && Theme.shared.moves && !holding && !offset.moves && was.picture != nil && next?.picture != nil && went != 0
            here = record(song)
            if slides {
                (before, after) = went < 0 ? (was, nil) : (nil, was)
                natural.snap(CGFloat(-went))
                natural.spring(0, stiffness: Self.button) { [weak self] in self?.put(stiffness: 600) }
                lift.spring(1, stiffness: 1200)
                wear(here.look, slowly: true)
            } else { show(over: was.picture) }
        } else { here.song = song }
        (before, after) = (beside.before.map(record), beside.after.map(record))
        for r in [here, after, before].compactMap({ $0 }) { load(r.song) }
    }

    private func record(_ song: Item) -> Record {
        Record(song: song, picture: pictures.first { $0.cover == art(song) }, look: Theme.shared.kept(art(song)))
    }

    /// The picture a song's record wears.
    private func art(_ song: Item) -> String { dressed[song.key] ?? song.cover }

    /// A plugin gives song `key` a picture of its own.
    func dress(_ key: String, in url: String) {
        guard dressed[key] != url else { return }
        dressed = dressed.filter { k, _ in [here, before, after].contains { $0?.key == k } }
        dressed[key] = url
        for r in [here, before, after].compactMap({ $0 }) where r.key == key { load(r.song) }
    }

    /// The song's picture in place of the last one's: over it as it fades in, or at once out of sight.
    private func show(over was: SleevePicture?) {
        last = was
        if PlayerSheet.shared.shown, here.picture != nil, was !== here.picture {
            fresh.snap(0)
            fresh.fade(1, ms: was == nil ? 320 : 480) { [weak self] in self?.last = nil }
        } else { fresh.snap(1) }
        going.snap(1)
        if here.picture == nil { letGo() }
        wear(here.look, slowly: PlayerSheet.shared.shown)
    }

    /// Whether the song playing has a cover still to come.
    private(set) var waits = false
    /// How much of the last song's picture is left.
    let going = Mover(1)

    /// A song without a cover, or one slow to come, has the last song's for a moment only: then the plate.
    private func letGo() {
        let key = here.key
        waits = !art(here.song).isEmpty
        guard last != nil else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + (waits ? Stage.shared.holdMs / 1000 : 0)) { [weak self] in
            guard let self, here.key == key, here.picture == nil, last != nil else { return }
            going.fade(0, ms: Stage.shared.fadeOutMs) { [weak self] in
                guard let self, here.key == key, here.picture == nil else { return }
                last = nil
            }
        }
    }

    /// The page takes `next`'s colors, crossing over to them or at once.
    private func wear(_ next: Look?, slowly: Bool) {
        guard next != look else { return }
        fading = look
        recolor.snap(slowly ? 0 : 1)
        look = next
        if slowly { recolor.fade(1, ms: Stage.shared.colorFadeMs) { [weak self] in self?.fading = nil } } else { fading = nil }
    }

    /// The season or the appearance changed: every page is dyed again.
    func dyed() {
        for song in [here.song, before?.song, after?.song].compactMap({ $0 }) { color(song) }
    }

    private func load(_ song: Item) {
        let cover = art(song)
        guard !cover.isEmpty else { if song.key == here.key { wear(nil, slowly: PlayerSheet.shared.shown) }; return }
        color(song)
        guard !pictures.contains(where: { $0.cover == cover }), asking.insert(cover).inserted else { return }
        ask(cover, tries: 3)
    }

    private func ask(_ id: String, tries: Int) {
        Task {
            guard let image = await Covers.load(id, px: SleevePicture.px) else {
                // Not here yet: the server was just waking up, or the network came back.
                guard tries > 0, [here, before, after].contains(where: { $0.map { art($0.song) } == id }) else {
                    asking.remove(id)
                    if art(here.song) == id { waits = false }
                    return
                }
                try? await Task.sleep(for: .seconds(1.5))
                return ask(id, tries: tries - 1)
            }
            asking.remove(id)
            let band = (Theme.shared.kept(id) ?? Theme.shared.look).band
            let picture = await Task.detached(priority: .userInitiated) { () -> SleevePicture in
                let p = SleevePicture(id, image.preparingForDisplay() ?? image)
                _ = p.soft(band)
                return p
            }.value
            pictures.removeAll { p in ![here, before, after].contains { $0.map { art($0.song) } == p.cover } }
            pictures.append(picture)
            if before.map({ art($0.song) }) == id { before?.picture = picture }
            if after.map({ art($0.song) }) == id { after?.picture = picture }
            if art(here.song) == id {
                here.picture = picture
                show(over: last)
            }
        }
    }

    /// A provider's song wears its colors while it plays, but its neighbors are never measured ahead.
    private func color(_ song: Item) {
        let id = art(song)
        guard !id.isEmpty, song.key == here.key || !song.external else { return }
        Task {
            let found = await Theme.shared.dyed(id)
            if before.map({ art($0.song) }) == id { before?.look = found }
            if after.map({ art($0.song) }) == id { after?.look = found }
            if art(here.song) == id {
                here.look = found
                wear(found, slowly: PlayerSheet.shared.shown)
            }
        }
    }

    // MARK: moving the record

    /// The record settles into the sleeve.
    private func put(stiffness: Double) { lift.spring(0, stiffness: stiffness) }

    /// A press on Next (-1) or Previous (1): the record goes as a thumb would send it. False with no record that way.
    func press(_ go: Int) -> Bool {
        guard PlayerSheet.shared.stands, Theme.shared.moves, (go < 0 ? after : before) != nil else { return false }
        if go > 0, restarts || Nori.shared.now.position > 3000 { return false }
        let hurried = offset.moves && !holding
        if hurried { land(offset.target < 0 ? -1 : 1, rest: offset.value - offset.target) }
        guard (go < 0 ? after : before) != nil else { return false }
        lift.spring(1, stiffness: 1200)
        send(go, speed: offset.speed, stiffness: hurried ? Self.button * 1.5 : Self.button, down: 600)
        return true
    }

    private func send(_ go: Int, speed: CGFloat, stiffness: Double, down: Double) {
        offset.spring(CGFloat(go) * span(Theme.shared.moves ? 1 : 0), stiffness: stiffness, speed: speed, rest: 1) { [weak self] in
            self?.land(go, rest: 0)
            self?.put(stiffness: down)
        }
    }

    /// The record that was coming in is the one in the sleeve, `rest` from its middle, and the song changes.
    private func land(_ go: Int, rest: CGFloat) {
        guard let next = go < 0 ? after : before else { return offset.snap(0) }
        Haptics.tap()
        asked = (next.key, here.key, Date())
        let was = here
        here = next
        (before, after) = go < 0 ? (was, nil) : (nil, was)
        offset.snap(rest)
        last = nil
        fresh.snap(1)
        // Its colors came across with it, so the page has them on already.
        look = next.look ?? look
        fading = nil
        recolor.snap(1)
        if go < 0 { nori_ios_next() } else if Nori.shared.now.position <= 3000 { nori_ios_previous() } else { nori_ios_play_at(Int32(next.song.index), 0) }
        // A player that went elsewhere, or nowhere, is followed after all.
        Task {
            try? await Task.sleep(for: .seconds(6.1))
            if asked?.key == next.key { asked = nil; Nori.shared.readBeside() }
        }
    }

    /// A finger on the record, `x` points from where it began.
    func drag(_ x: CGFloat) {
        if !holding {
            holding = true
            if offset.moves, abs(offset.value) > span(1) / 2 {
                let go = offset.target < 0 ? -1 : 1
                land(go, rest: offset.value - offset.target)
            }
            let free = natural.value * span(lift.value)
            natural.snap(0)
            grabbed = offset.value + free
            lift.spring(1, stiffness: 420)
        }
        let w = place.rect.width, to = grabbed + x
        // Towards a record that is not there it gives a little and no more.
        let allowed = to > 0 ? before != nil : after != nil
        offset.snap(allowed ? min(w, max(-w, to)) : min(w * Self.giveLimit, max(-w * Self.giveLimit, to * Self.give)))
    }
    @ObservationIgnored private var grabbed: CGFloat = 0

    /// The finger let go at `velocity` points a second.
    func release(_ velocity: CGFloat) {
        guard holding else { return }
        holding = false
        let o = offset.value, w = place.rect.width
        let go = o < 0 && after != nil && (velocity < -Self.flick || o < -w * Self.turn) ? -1 : o > 0 && before != nil && (velocity > Self.flick || o > w * Self.turn) ? 1 : 0
        if go == 0 {
            offset.spring(0, stiffness: Self.drag, speed: velocity, rest: 1)
            lift.spring(0, stiffness: 300)
        } else { send(go, speed: velocity, stiffness: Self.drag, down: 240) }
    }

    /// The player comes up: a picture that never came is asked for again.
    func seen() { for r in [here, after, before].compactMap({ $0 }) where r.picture == nil { load(r.song) } }

    /// Put away: everything lies where it belongs.
    func rest() {
        guard !holding else { return }
        for m in [offset, natural, lift] { m.snap(0) }
        fresh.snap(1)
        last = nil
        recolor.snap(1)
        fading = nil
    }
}

// MARK: drawing

/// The page behind the player: the cover's wash at the sleeve's own size and place, its last rows carried on
/// down and calming into the page's color.
struct WashPage: View {
    let look: Look
    let place: SleevePlace

    var body: some View {
        Canvas { c, size in
            let stage = Stage.shared, all = CGRect(origin: .zero, size: size).insetBy(dx: -Awake.reach, dy: -Awake.reach)
            c.fill(Path(all), with: .color(look.paper))
            guard let wash = look.wash, place.rect.width > 0 else { return }
            let r = place.rect.offsetBy(dx: Awake.reach, dy: Awake.reach)
            let floor = [look[.floor0], look[.floor22], look[.floor75], look.paper]
            let stops = zip(floor, stage.floor).map { Gradient.Stop(color: $0, location: $1) }
            if place.across {
                // On its side the last column runs on under the controls.
                c.draw(wash.whole, in: CGRect(x: 0, y: 0, width: r.maxX, height: size.height))
                c.fill(Path(CGRect(x: r.maxX, y: 0, width: size.width - r.maxX, height: size.height)), with: .color(look.paper))
                return
            }
            // Each plain band runs on a point under the sleeve's, which is drawn last.
            if r.minY > 0 { c.draw(wash.top, in: CGRect(x: 0, y: 0, width: size.width, height: r.minY + 1)) }
            c.draw(wash.foot, in: CGRect(x: 0, y: r.maxY - 1, width: size.width, height: size.height - r.maxY + 1))
            c.draw(wash.whole, in: CGRect(x: 0, y: r.minY, width: size.width, height: r.height))
            let below = CGRect(x: 0, y: r.maxY, width: size.width, height: size.height - r.maxY)
            c.fill(Path(below), with: .linearGradient(Gradient(stops: stops), startPoint: CGPoint(x: 0, y: below.minY), endPoint: CGPoint(x: 0, y: below.maxY)))
        }
        .padding(-Awake.reach)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

/// The page's colors as they are now: fading from the last song's, or crossing over with the record.
struct DeckPage: View {
    let place: SleevePlace

    var body: some View {
        let deck = SleeveDeck.shared, base = Theme.shared.look
        ZStack {
            if let from = deck.fading { WashPage(look: from, place: place) }
            WashPage(look: deck.look ?? base, place: place).modifier(Fades(by: deck.recolor))
            Arriving(place: place)
        }
    }

    private struct Arriving: View {
        let place: SleevePlace
        var body: some View { if let (look, share) = SleeveDeck.shared.arriving { WashPage(look: look, place: place).opacity(share) } }
    }
}

/// Shown as far as `by` has come.
struct Fades: ViewModifier {
    let by: Mover
    func body(content: Content) -> some View { content.opacity(by.value) }
}

/// The sleeve's soft foot round whatever `content` draws in it. The foot belongs to the sleeve, not to the
/// picture: the same rows of the screen whether a record lies flat, is lifted, slides past or flies in. A
/// blurred copy comes in over the picture just above it, `blur` of it, and both are faded into the page.
struct SoftSleeve<Content: View>: View {
    let place: SleevePlace
    let blur: CGFloat
    /// Upright, the share of the box the foot has ended at.
    var foot: CGFloat = 1
    @ViewBuilder let content: (_ soft: Bool) -> Content

    var body: some View {
        let stage = Stage.shared, r = place.rect
        let from = place.across ? UnitPoint.leading : .top, to = place.across ? UnitPoint.trailing : .bottom
        ZStack {
            content(false)
            if blur > 0 {
                content(true)
                    .mask { place.across ? Self.run(stage.acrossSoft, 1 - stage.acrossMelt, 1, from, to) : Self.run(stage.soft, stage.softFrom, stage.softTo, from, to) }
                    .opacity(blur)
            }
        }
        .frame(width: r.width, height: r.height)
        .mask { place.across ? Self.run(stage.acrossRubOut.inverted, 1 - stage.acrossMelt, 1, from, to) : Self.run(stage.keep, (1 - stage.fadeMelt) * foot, foot, from, to) }
        .offset(x: r.minX, y: r.minY)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    /// `stops` between the shares `a` and `b` of the box, held beyond them.
    fileprivate static func run(_ stops: [Gradient.Stop], _ a: CGFloat, _ b: CGFloat, _ from: UnitPoint, _ to: UnitPoint) -> LinearGradient {
        LinearGradient(stops: stops.map { Gradient.Stop(color: $0.color, location: a + $0.location * (b - a)) }, startPoint: from, endPoint: to)
    }
}

/// The song's picture in its square, over the last song's or its plate.
struct SleeveFace: View {
    let side: CGFloat
    let soft: Bool
    /// It lies in the sleeve, where a plugin's loop may play.
    var live = false
    /// How much of the loop's still a cover on its way has: it leaves the sleeve with it and comes back as it lands.
    var reach: CGFloat = 1

    var body: some View {
        let deck = SleeveDeck.shared
        ZStack {
            Theme.shared.look[.surfaceVariant]
            // It shimmers only while a cover is on its way.
            if deck.here.picture == nil, deck.waits { Sheen() }
            if let last = deck.last { face(last).modifier(Fades(by: deck.going)) }
            if let picture = deck.here.picture { face(picture).modifier(Fades(by: deck.fresh)) }
            // The sleeve's soft foot stays the still cover's, as the page's colors do.
            if !soft { LoopFace(key: deck.here.key, live: live, reach: reach).frame(width: side, height: side).clipped() }
        }
        .frame(width: side, height: side)
    }

    private func face(_ p: SleevePicture) -> some View { SleeveFace.image(p, soft: soft).frame(width: side, height: side) }

    @MainActor static func image(_ p: SleevePicture, soft: Bool) -> some View {
        (soft ? p.soft((SleeveDeck.shared.look ?? Theme.shared.look).band) : p.sharp).resizable().interpolation(soft ? .medium : .high)
    }
}

/// The shade under the clock on any cover, so its ink reads.
struct SleeveShade: View {
    var body: some View {
        LinearGradient(colors: [.black.opacity(Stage.shared.shade), .clear], startPoint: .top, endPoint: UnitPoint(x: 0.5, y: Stage.shared.shadeTo))
    }
}

/// The sleeve at rest and its records under a finger.
struct SleeveRecords: View {
    let place: SleevePlace

    var body: some View {
        let deck = SleeveDeck.shared, lift = deck.lift.value, at = deck.at, span = deck.span(lift), s = deck.scale(lift)
        let share = min(1, abs(at) / max(1, span)), side = place.side
        SoftSleeve(place: place, blur: smooth(1 - lift, 0, 1)) { soft in
            ZStack {
                Color.clear
                SleeveFace(side: side, soft: soft, live: true).modifier(Held(lift: lift, scale: s, x: at, light: 1 - 0.35 * share))
                if at < 0, let next = deck.after { neighbor(next, soft).modifier(Held(lift: lift, scale: s, x: at + span, light: 0.55 + 0.45 * share)) }
                if at > 0, let next = deck.before { neighbor(next, soft).modifier(Held(lift: lift, scale: s, x: at - span, light: 0.55 + 0.45 * share)) }
            }
        }
        .overlay(alignment: .topLeading) {
            // Sideways it goes with the sleeve's soft edge, or it would end in a line down the page.
            SleeveShade().frame(width: place.rect.width, height: place.rect.height)
                .mask { if place.across { SoftSleeve<EmptyView>.run(Stage.shared.acrossRubOut.inverted, 1 - Stage.shared.acrossMelt, 1, .leading, .trailing) } else { Color.black } }
                .offset(x: place.rect.minX, y: place.rect.minY).allowsHitTesting(false)
        }
    }

    private func neighbor(_ r: SleeveDeck.Record, _ soft: Bool) -> some View {
        ZStack {
            Theme.shared.look[.surfaceVariant]
            if let p = r.picture { SleeveFace.image(p, soft: soft) } else { Sheen() }
            if !soft { LoopFace(key: r.key).clipped() }
        }
        .frame(width: place.side, height: place.side)
    }

    private struct Held: ViewModifier {
        let lift: CGFloat, scale: CGFloat, x: CGFloat, light: CGFloat
        func body(content: Content) -> some View {
            content.clipShape(RoundedRectangle(cornerRadius: 22 * lift / scale, style: .continuous)).scaleEffect(scale).opacity(light).offset(x: x)
        }
    }
}

/// The band of light that passes over a picture still on its way.
struct Sheen: View {
    @Environment(\.accessibilityReduceMotion) private var reduce
    var body: some View {
        let look = Theme.shared.look, period = max(0.4, Stage.shared.sheenMs / 1000)
        if Theme.shared.moves, !reduce {
            TimelineView(.animation(minimumInterval: 1 / 30)) { t in
                let p = t.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: period) / period
                LinearGradient(stops: [.init(color: look.text.opacity(0), location: 0), .init(color: look.text.opacity(0.07), location: 0.5), .init(color: look.text.opacity(0), location: 1)],
                               startPoint: UnitPoint(x: -1 + 3 * p - 0.5, y: 0.2), endPoint: UnitPoint(x: -1 + 3 * p + 0.5, y: 0.8))
            }
        }
    }
}

/// The cover on its way between the mini player and the sleeve: one picture the whole way, the square whole,
/// growing until the sleeve's box crops it to just what the sleeve shows.
struct FlyingCover: View {
    let place: SleevePlace

    /// The square `t` of the way from the mini player's cover to the sleeve, in the sheet's own place.
    static func flown(_ t: CGFloat, from: CGRect, to sleeve: CGRect) -> CGRect {
        // Size and place are eased apart, so the cover tucks into its slot with the sheet instead of lingering large.
        let k = pow(t, 1.35), side = from.height + (sleeve.height - from.height) * k
        let x = from.midX + (sleeve.midX - from.midX) * smooth(t, 0, 0.75)
        // To a sleeve above the sheet's top it rises with the square of its growth, never faster than it grows.
        let over = -sleeve.minY
        let rise = over > 0 ? over * pow(k, min(2, (sleeve.height - from.height) / over)) : 0
        let y = from.minY * (1 - smooth(t, 0, 0.35)) - rise
        return CGRect(x: x - side / 2, y: y, width: side, height: side)
    }

    var body: some View {
        let sheet = PlayerSheet.shared, t = sheet.progress.value
        if sheet.coverInFlight, !place.across {
            let cover = Self.flown(t, from: sheet.miniCover.offsetBy(dx: 0, dy: -sheet.travel), to: place.rect)
            let k = max(0.01, cover.height / place.side)
            let round = mix(mix(Radius.cover, 14, smooth(t, 0.05, 0.45)), 0, smooth(t, 0.75, 1))
            let near = cover.maxY - place.rect.minY + 66 >= place.rect.height * Stage.shared.softFrom
            Square(place: place, k: k, round: round / k, center: CGPoint(x: cover.midX, y: cover.midY), blur: near ? 1 : 0, dressed: smooth(t, 0.5, 1))
        }
    }

    /// The song's square somewhere over the sleeve's box, `dressed` in the sleeve's shade as it lands. It is laid out
    /// `side` a side, the box's own unless the box moves too, and only scaled.
    struct Square: View {
        let place: SleevePlace, k: CGFloat, round: CGFloat, center: CGPoint, blur: CGFloat, dressed: CGFloat
        var side: CGFloat?, foot: CGFloat = 1
        var body: some View {
            SoftSleeve(place: place, blur: blur, foot: foot) { soft in
                ZStack {
                    Color.clear
                    SleeveFace(side: side ?? place.side, soft: soft, reach: dressed)
                        .overlay { if !soft { SleeveShade().opacity(dressed) } }
                        .clipShape(RoundedRectangle(cornerRadius: round, style: .continuous))
                        .scaleEffect(k)
                        .offset(x: center.x - place.rect.midX, y: center.y - place.rect.midY)
                }
            }
        }
    }
}

/// A headed page's cover as it stands on screen, and what the page is of.
@MainActor
final class PageCover {
    let scroll: HeroScroll
    /// The album's id, empty for any other page, and the picture's own.
    var album = "", cover = ""
    /// Its box at the page's top, and how far down the page's words begin over it.
    var place = SleevePlace(rect: .zero), words: CGFloat = 0
    /// Its tab is the one shown.
    var shows = false

    init(_ scroll: HeroScroll) { self.scroll = scroll }

    /// Scrolled further than this share of its height, too little of the cover is left to come out of.
    private static let most: CGFloat = 0.6

    /// `song` is one this page shows the cover of, and it is in view. A server may name an album's cover and its
    /// songs' differently, so the album counts as well.
    func holds(_ song: Item) -> Bool {
        guard !place.across, place.rect.height > 0, scroll.y < place.rect.height * Self.most else { return false }
        return !cover.isEmpty && cover == song.cover || !album.isEmpty && album == song.albumId
    }
}

/// The cover between the page under the player and the sleeve. The page already shows it, so it stays where it is and
/// grows, whole and never dimmed, while the player's page comes up behind it and the controls in front.
struct PageFlight: View {
    let place: SleevePlace
    let page: PageCover

    /// The cover's box `t` of the way from the page's.
    @MainActor static func box(_ t: CGFloat, _ page: PageCover, _ place: SleevePlace) -> CGRect {
        let from = page.place.rect, y = max(0, page.scroll.y), to = place.rect
        return CGRect(x: to.minX, y: mix(from.minY - y, to.minY, t), width: to.width, height: mix(from.height, to.height, t))
    }

    var body: some View {
        let sheet = PlayerSheet.shared, t = sheet.progress.value
        if sheet.coverInFlight {
            // The page's picture lags its scroll, as `HeroPicture` has it.
            let from = page.place, y = max(0, page.scroll.y), to = place.rect
            let side = mix(from.side, place.side, t), top = mix(from.rect.minY - y * 0.6, to.minY, t)
            // Short of the page's words once they show: they stand over its cover, and would show through this one.
            let words = max(0.1, min(1, page.words / from.rect.height))
            FlyingCover.Square(place: SleevePlace(rect: Self.box(t, page, place)), k: side / place.side, round: 0, center: CGPoint(x: to.midX, y: top + side / 2), blur: 1, dressed: 1, side: place.side, foot: mix(words, 1, smooth(t, 0.5, 1)))
                // Scrolled, the page's own is paler: this one comes in over it while they still lie alike. As one picture,
                // or the last song's cover would show from under this song's.
                .compositingGroup()
                .opacity(y > 1 ? smooth(t, 0, 0.1) : 1)
        }
    }
}

/// What scrolls over a headed page's picture stays under the cover's foot while the player takes the cover or
/// brings it back, so the words are never behind it.
struct FollowsCover: ViewModifier {
    let scroll: HeroScroll

    /// Only drawn lower: laid out lower, the list would give up its room for the clock and jump by it at the end.
    private struct Lower: GeometryEffect {
        let by: CGFloat
        func effectValue(size: CGSize) -> ProjectionTransform { ProjectionTransform(CGAffineTransform(translationX: 0, y: by)) }
    }

    func body(content: Content) -> some View { content.modifier(Lower(by: down).ignoredByLayout()) }

    private var down: CGFloat {
        // Only the page the cover is of reads the move.
        guard let page = PlayerSheet.shared.page, page.scroll === scroll else { return 0 }
        let t = PlayerSheet.shared.progress.value, place = SleeveDeck.shared.place
        return t > 0 && t < 1 ? PageFlight.box(t, page, place).maxY - PageFlight.box(0, page, place).maxY : 0
    }
}

/// The cover between the sleeve and the lyrics' small one, `away` 0 to 1; both ends leave it to this one.
struct PanelFlight: View {
    let place: SleevePlace
    let away: CGFloat

    var body: some View {
        let to = PlayerSheet.shared.panelCover, t = away * away * (3 - 2 * away)
        let side = mix(place.side, to.height, t), k = max(0.01, side / place.side)
        let center = CGPoint(x: mix(place.rect.midX, to.midX, t), y: mix(place.rect.minY, to.minY, t) + side / 2)
        FlyingCover.Square(place: place, k: k, round: mix(2, LyricsPanel.corner, t) / k, center: center, blur: smooth(1 - away, 0.55, 1), dressed: smooth(1 - away, 0.55, 1))
    }
}

/// The same between the mini player's cover and the lyrics' small one, when the player is put away from there.
struct FlyingThumb: View {
    let song: Item
    var body: some View {
        let sheet = PlayerSheet.shared, t = sheet.progress.value, from = sheet.miniCover, to = sheet.panelCover
        if sheet.coverInFlight, to != .zero {
            let side = mix(from.height, to.height, t)
            Cover(id: song.cover, side: to.height, radius: 0)
                .clipShape(RoundedRectangle(cornerRadius: mix(Radius.cover, LyricsPanel.corner, t) * to.height / side, style: .continuous))
                .scaleEffect(side / to.height)
                .position(x: mix(from.midX, to.midX, t), y: mix(from.midY, to.midY, t))
                .allowsHitTesting(false)
        }
    }
}
