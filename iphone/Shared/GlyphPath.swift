import UIKit

/// The path data tools/glyphs.py writes: absolute M, L, C and Z, numbers apart by spaces.
enum GlyphPath {
    static func parse(_ d: String) -> UIBezierPath {
        let p = UIBezierPath()
        var command: Character = "M"
        var n: [CGFloat] = []
        func flush() {
            switch command {
            case "M" where n.count == 2: p.move(to: CGPoint(x: n[0], y: n[1]))
            case "L" where n.count == 2: p.addLine(to: CGPoint(x: n[0], y: n[1]))
            case "C" where n.count == 6:
                p.addCurve(to: CGPoint(x: n[4], y: n[5]), controlPoint1: CGPoint(x: n[0], y: n[1]), controlPoint2: CGPoint(x: n[2], y: n[3]))
            default: return
            }
            n = []
        }
        for token in d.split(separator: " ") {
            var number = Substring(token)
            if let first = token.first, first.isLetter {
                if first == "Z" { p.close(); continue }
                command = first
                number = token.dropFirst()
            }
            if let v = Double(number) {
                n.append(CGFloat(v))
                flush()
            }
        }
        return p
    }
}
