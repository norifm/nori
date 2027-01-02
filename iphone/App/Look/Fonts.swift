import CoreText
import UIKit

/// Inter for everything, Literata for what a page is called: both variable fonts in the bundle
/// (`UIAppFonts`), each weight a real instance of the font. Dynamic Type scales them.
enum Fonts {
    private static var made: [String: UIFont] = [:]

    /// Inter at `size` points and `weight`, scaled as `style` is.
    static func font(_ size: CGFloat, _ weight: UIFont.Weight = .regular, _ style: UIFont.TextStyle = .body) -> UIFont {
        UIFontMetrics(forTextStyle: style).scaledFont(for: variable("InterVariable", size, weight))
    }

    /// Inter with figures of one width, for times and counts that change in place.
    static func digits(_ size: CGFloat, _ weight: UIFont.Weight = .regular) -> UIFont {
        let base = variable("InterVariable", size, weight)
        let tabular = base.fontDescriptor.addingAttributes([.featureSettings: [[
            UIFontDescriptor.FeatureKey.featureIdentifier: kNumberSpacingType,
            UIFontDescriptor.FeatureKey.typeIdentifier: kMonospacedNumbersSelector,
        ]]])
        return UIFont(descriptor: tabular, size: size)
    }

    /// How tall a line of Literata stands by its own measures, in its point size.
    static let titleLine: CGFloat = 1.485

    /// Literata, for a page's name: semibold, or bold at display sizes.
    static func title(_ size: CGFloat, _ style: UIFont.TextStyle = .title1, weight: UIFont.Weight? = nil) -> UIFont {
        UIFontMetrics(forTextStyle: style).scaledFont(for: variable("Literata-Regular", size, weight ?? (size >= 28 ? .bold : .semibold)))
    }

    /// `name` at `weight` on its `wght` axis; the system's face if the bundle has no such font.
    private static func variable(_ name: String, _ size: CGFloat, _ weight: UIFont.Weight) -> UIFont {
        let key = "\(name) \(size) \(weight.rawValue)"
        if let f = made[key] { return f }
        let wght = [UIFont.Weight.regular: 400, .medium: 500, .semibold: 600, .bold: 700][weight] ?? 400
        let axis = UIFontDescriptor.AttributeName(rawValue: kCTFontVariationAttribute as String)
        let d = UIFontDescriptor(fontAttributes: [.name: name, axis: [0x7767_6874: wght]])
        let f = UIFont(name: name, size: size) == nil ? UIFont.systemFont(ofSize: size, weight: weight) : UIFont(descriptor: d, size: size)
        made[key] = f
        return f
    }
}
