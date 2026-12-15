import AppKit
import CryptoKit
import WidgetKit

// The Rust host loads this bridge when it first publishes the widget snapshot.
private final class WidgetLinks: NSObject {
    static let shared = WidgetLinks()
    private let key = SymmetricKey(size: .bits256)
    private let commands = DispatchQueue(label: "dev.nori.widget-commands", qos: .userInitiated)

    private override init() {
        super.init()
        guard WidgetCommand.publish(key) else {
            NSLog("nori: cannot prepare widget links")
            return
        }
        DispatchQueue.main.async {
            NSAppleEventManager.shared().setEventHandler(
                self, andSelector: #selector(self.open(_:reply:)),
                forEventClass: AEEventClass(kInternetEventClass), andEventID: AEEventID(kAEGetURL)
            )
        }
    }

    @objc private func open(_ event: NSAppleEventDescriptor, reply: NSAppleEventDescriptor) {
        guard let url = event.paramDescriptor(forKeyword: keyDirectObject)?.stringValue,
              let command = WidgetCommand.decode(url, key: key) else { return }
        // The socket reply can take up to two seconds. Keep the app's event loop free.
        commands.async {
            WidgetCommand.sendCommand(command)
        }
    }
}

@_cdecl("nori_widgets_reload_all")
public func noriWidgetsReloadAll() {
    _ = WidgetLinks.shared
    WidgetCenter.shared.reloadAllTimelines()
}

@_cdecl("nori_widgets_reload_kind")
public func noriWidgetsReloadKind(_ kind: UnsafePointer<CChar>) {
    _ = WidgetLinks.shared
    WidgetCenter.shared.reloadTimelines(ofKind: String(cString: kind))
}
