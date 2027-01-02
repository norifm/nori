import Foundation

extension String {
    /// Find may receive a formatted album subtitle from the core.
    var withoutNameIsolates: String {
        guard contains("\u{2068}") || contains("\u{2069}") else { return self }
        return filter { $0 != "\u{2068}" && $0 != "\u{2069}" }
    }

    /// Isolate strong right-to-left text only when embedding a name in a display line.
    var isolatedName: String {
        guard range(of: #"[\p{bc=R}\p{bc=AL}]"#, options: .regularExpression) != nil else { return self }
        return "\u{2068}\(self)\u{2069}"
    }
}

extension Array where Element == String {
    var displayLine: String {
        let parts = filter { !$0.isEmpty }
        guard parts.count > 1 else { return parts.first ?? "" }
        return parts.map(\.isolatedName).joined(separator: " · ")
    }
}
