import Foundation
import WidgetKit

@_cdecl("nori_widgets_reload_all")
public func noriWidgetsReloadAll() {
    WidgetCenter.shared.reloadAllTimelines()
}

@_cdecl("nori_widgets_reload_kind")
public func noriWidgetsReloadKind(_ kind: UnsafePointer<CChar>) {
    let name = String(cString: kind)
    WidgetCenter.shared.reloadTimelines(ofKind: name)
}
