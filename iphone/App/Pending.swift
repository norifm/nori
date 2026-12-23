import SwiftUI

// Temporary stand-in declarations for screens and subsystems added in later PRs of this stack.
// Each following PR removes its section; the final PR removes this file.

// MARK: - Widgets and Glance (PR 10)

final class Glance {
    static let shared = Glance()
    func show(_ now: Now) {}
    func lyricsCame(_ song: String) {}
    func countWidgets() {}
    func shelves(others: Bool = false) {}
    func settingChanged() {}
}
