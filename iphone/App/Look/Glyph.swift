import SwiftUI

/// One of nori's icons (Iconoir's, the seal, the seasons' kanji), drawn `side` points square in the
/// foreground color.
struct Glyph: View {
    private let parts: [GlyphPart]
    private let side: CGFloat

    init(_ parts: [GlyphPart], _ side: CGFloat) {
        self.parts = parts
        self.side = side
    }

    var body: some View {
        Image(uiImage: Glyph.image(parts, side)).renderingMode(.template).frame(width: side, height: side).accessibilityHidden(true)
    }

    private static let drawn = NSCache<NSString, UIImage>()

    /// The parts as a template picture, drawn once per size.
    static func image(_ parts: [GlyphPart], _ side: CGFloat) -> UIImage {
        let key = "\(side) \(parts.map(\.d).joined())" as NSString
        if let kept = drawn.object(forKey: key) { return kept }
        let k = side / 24
        let format = UIGraphicsImageRendererFormat.preferred()
        format.opaque = false
        let image = UIGraphicsImageRenderer(size: CGSize(width: side, height: side), format: format).image { _ in
            for part in parts {
                let path = GlyphPath.parse(part.d)
                path.apply(CGAffineTransform(scaleX: k, y: k))
                path.usesEvenOddFillRule = part.evenOdd
                UIColor(white: 0, alpha: part.alpha).set()
                if part.fill { path.fill() }
                if part.stroke {
                    path.lineWidth = part.width * k
                    path.lineCapStyle = part.round ? .round : .butt
                    path.lineJoinStyle = part.round ? .round : .miter
                    path.stroke()
                }
            }
        }.withRenderingMode(.alwaysTemplate)
        drawn.setObject(image, forKey: key)
        return image
    }

    /// Where the sound goes, by `nori_ios_output_look`'s glyph.
    static func output(_ glyph: Int) -> [GlyphPart] {
        [Iconoir.smartphoneDevice, Iconoir.headset, Iconoir.bluetooth, Iconoir.airplay][safe: glyph] ?? Iconoir.airplay
    }

    /// Another nori device, by its kind: a phone, a computer, a terminal, a guest, a TV.
    static func device(_ kind: Int) -> [GlyphPart] {
        [Iconoir.smartphoneDevice, Iconoir.computer, Iconoir.terminal, Iconoir.user, Iconoir.tv, Iconoir.globe][safe: kind] ?? Iconoir.smartphoneDevice
    }

    static func profile(_ icon: ProfileIcon, group: Bool) -> [GlyphPart] {
        switch icon {
        case .sing: return Iconoir.emojiSingRight
        case .surprise: return Iconoir.emojiSurpriseAlt
        case .talking: return Iconoir.emojiTalkingHappy
        case .lookUp: return Iconoir.emojiLookUp
        case .satisfied: return Iconoir.emojiSatisfied
        case .think: return Iconoir.emojiThinkRight
        case .letter, .provider, .picture: return group ? Iconoir.community : Iconoir.server
        }
    }
}

extension Iconoir {
    /// nori's logo without its name (android/app/src/main/res/drawable/nori_mark.xml).
    static let mark = [
        GlyphPart("M1.939 15.005 C0.349 9.678 3.186 4.035 8.409 2.134 C13.633 0.233 19.433 2.732 21.638 7.835 L15.614 10.027 C14.639 8.241 12.505 7.435 10.592 8.131 C8.679 8.827 7.562 10.816 7.963 12.812 Z", fill: true, stroke: false),
        GlyphPart("M22.093 9.106 C22.913 11.966 22.481 15.041 20.904 17.564 L15.492 14.182 C16.11 13.192 16.28 11.987 15.958 10.865 Z", fill: true, stroke: false),
        GlyphPart("M19.924 18.889 C19.604 19.258 19.258 19.604 18.889 19.924 L14.701 15.108 C14.846 14.982 14.982 14.846 15.108 14.701 Z", fill: true, stroke: false),
        GlyphPart("M14.718 22.142 C9.729 23.479 4.509 20.989 2.408 16.271 L8.238 13.675 C9.062 15.525 11.109 16.502 13.066 15.977 Z", fill: true, stroke: false),
    ]
}
