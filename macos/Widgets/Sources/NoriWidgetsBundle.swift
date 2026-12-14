import SwiftUI
import WidgetKit

@main
struct NoriWidgetsBundle: WidgetBundle {
    var body: some Widget {
        NoriNowPlayingWidget()
        NoriUpNextWidget()
        NoriListeningJournalWidget()
    }
}
