import SwiftUI

/// Decoded covers, asked of the library at the size a view draws them. The library keeps the files and picks
/// a smaller one to stand in while a cover's own comes.
enum Covers {
    typealias Done = (UIImage?, _ standIn: Bool) -> Void

    private static let cache: NSCache<NSString, UIImage> = {
        let c = NSCache<NSString, UIImage>()
        c.totalCostLimit = 64 << 20
        return c
    }()
    private static let lock = NSLock()
    private static var waiting: [UInt64: Done] = [:]
    /// Far from the pages' tokens: the library keeps both in one list, and a cover's colors measured under the same
    /// number would let go of the cover.
    private static var next: UInt64 = 1 << 62
    /// Counts profiles opened: a cover asked for in one is not kept in the next.
    private static var profile = 0

    static func start() {
        nori_ios_on_cover { token, width, height, rgba, len, owner, standIn in
            let image = Covers.image(Int(width), Int(height), rgba, len, owner)
            Covers.lock.lock()
            let done = Covers.waiting[token]
            if !standIn { Covers.waiting[token] = nil }
            Covers.lock.unlock()
            guard let done else { return }
            // One in memory comes at once, on the main thread that asked: drawn in the same pass.
            if Thread.isMainThread { done(image, standIn) } else { DispatchQueue.main.async { done(image, standIn) } }
        }
    }

    static func profileOpened() {
        profile += 1
        cache.removeAllObjects()
        last = [:]
    }

    static func clear() { cache.removeAllObjects() }

    /// Cover `id` as last drawn, at whatever size: a card's, for the page it opens to begin with.
    static func near(_ id: String) -> UIImage? { last[id].flatMap { kept(id, px: $0) } }
    private static var last: [String: Int] = [:]

    private static func key(_ id: String, _ px: Int) -> NSString { "\(id) \(px)" as NSString }

    static func kept(_ id: String, px: Int) -> UIImage? { cache.object(forKey: key(id, px)) }

    /// Asks for cover `id` at `px`; the token cancels it.
    static func ask(_ id: String, px: Int, done: @escaping Done) -> UInt64 {
        lock.lock()
        next += 1
        let token = next, asked = profile
        waiting[token] = { image, standIn in
            if let image, !standIn, asked == profile {
                cache.setObject(image, forKey: key(id, px), cost: px * px * 4)
                DispatchQueue.main.async { last[id] = px }
            }
            done(image, standIn)
        }
        lock.unlock()
        nori_ios_cover(token, id, UInt32(px))
        return token
    }

    /// Cover `index` of the first run's AutoMix question.
    static func setup(_ index: Int, px: Int, done: @escaping (UIImage?) -> Void) {
        lock.lock()
        next += 1
        let token = next
        waiting[token] = { image, _ in done(image) }
        lock.unlock()
        nori_ios_setup_cover(token, UInt32(index), UInt32(px))
    }

    static func cancel(_ token: UInt64) {
        lock.lock()
        waiting[token] = nil
        lock.unlock()
        nori_ios_cover_cancel(token)
    }

    /// `meanwhile` takes a smaller one standing in.
    static func load(_ id: String, px: Int, meanwhile: ((UIImage) -> Void)? = nil) async -> UIImage? {
        if let kept = kept(id, px: px) { return kept }
        return await withCheckedContinuation { done in
            var answered = false
            _ = ask(id, px: px) { image, standIn in
                if standIn, !answered, let image { meanwhile?(image) }
                guard !standIn, !answered else { return }
                answered = true
                done.resume(returning: image)
            }
        }
    }

    /// A picture over the library's own pixels, let go of when the picture is.
    private static func image(_ width: Int, _ height: Int, _ rgba: UnsafePointer<UInt8>?, _ len: Int, _ owner: UnsafeMutableRawPointer?) -> UIImage? {
        guard let rgba, width > 0, height > 0, len >= width * height * 4,
              let provider = CGDataProvider(dataInfo: owner, data: rgba, size: width * height * 4, releaseData: { info, _, _ in nori_ios_cover_release(info) }) else {
            nori_ios_cover_release(owner)
            return nil
        }
        guard let cg = CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
                               space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
                               bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
                               provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent) else { return nil }
        return UIImage(cgImage: cg)
    }
}

/// A cover `side` points wide, or its plate with the note while there is none. The first picture to come (one
/// standing in, perhaps) fades in; the sharper one then takes its place.
struct Cover: View {
    let id: String
    let side: CGFloat
    var radius: CGFloat = Radius.cover
    var round = false
    var plate = true
    /// Without a plate of its own, one comes once there turns out to be no picture.
    var fallsBack = false
    /// What stands where there is no picture.
    var mark = Iconoir.musicNote

    @Environment(\.look) private var look
    @Environment(\.displayScale) private var scale
    @State private var image: UIImage?
    @State private var shown = ""
    @State private var token: UInt64?
    /// Retry the requested picture on reconnect even while a stand-in is showing.
    @State private var missing = false

    private var px: Int { max(1, Int((side * scale).rounded())) }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: round ? side / 2 : radius, style: .continuous)
        ZStack {
            if plate || fallsBack && image == nil && (missing || id.isEmpty) {
                look.veil(0.1)
                if image == nil, missing || id.isEmpty { Glyph(mark, side * 0.34).foregroundStyle(look.veil(0.36)).transition(.opacity) } else if image == nil { CoverSheen() }
            }
            if let image {
                Image(uiImage: image).resizable().interpolation(.high).scaledToFill().frame(width: side, height: side).transition(.opacity)
            }
        }
        .frame(width: side, height: side)
        .clipShape(shape)
        .accessibilityHidden(true)
        .onAppear(perform: load)
        .onChange(of: id) { load() }
        .onChange(of: px) { load() }
        .onChange(of: Nori.shared.returns) { if missing { load() } }
        .onDisappear {
            if let token { Covers.cancel(token) }
            token = nil
        }
    }

    private func load() {
        let want = "\(id) \(px)"
        guard shown != want || image == nil || missing else { return }
        if let token { Covers.cancel(token) }
        token = nil
        let sameCover = shown.hasPrefix(id + " ")
        shown = want
        guard !id.isEmpty else { image = nil; return }
        if let kept = Covers.kept(id, px: px) { (image, missing) = (kept, false); return }
        if !sameCover { (image, missing) = (nil, false) }
        token = Covers.ask(id, px: px) { got, standIn in
            guard shown == want else { return }
            if standIn && image != nil { return }
            if image == nil {
                withAnimation(Theme.shared.fade) { (image, missing) = (got, standIn || got == nil) }
            } else {
                if let got { image = got }
                missing = got == nil
            }
            if !standIn { token = nil }
        }
    }
}

/// A mix's covers as one square: four, or its first when it has fewer.
struct Collage: View {
    let covers: [String]
    let side: CGFloat

    var body: some View {
        if covers.count >= 4 {
            let half = side / 2
            VStack(spacing: 0) {
                ForEach(0..<2, id: \.self) { row in
                    HStack(spacing: 0) {
                        ForEach(0..<2, id: \.self) { column in Cover(id: covers[row * 2 + column], side: half, radius: 0, plate: false) }
                    }
                }
            }
            .frame(width: side, height: side)
        } else {
            Cover(id: covers.first ?? "", side: side, radius: 0, plate: false)
        }
    }
}
