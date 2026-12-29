import AppKit
import CoreServices
import CryptoKit
import Foundation
import WidgetKit

enum WidgetHost {
    static let app = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/nori.app")
    static let executable: URL? = {
        let url = app.appendingPathComponent("Contents/MacOS/NoriWidgetHost")
        return FileManager.default.isExecutableFile(atPath: url.path) ? url : nil
    }()

    static func registrationConfiguration() -> NSWorkspace.OpenConfiguration {
        let config = NSWorkspace.OpenConfiguration()
        config.activates = false
        config.addsToRecentItems = false
        // Only a new instance receives arguments. Reopening a warm link handler opens nori.
        config.createsNewApplicationInstance = true
        config.arguments = ["--register"]
        return config
    }
}

// Called at desktop startup, even when there is no profile to publish a snapshot.
@_cdecl("nori_widgets_register_host")
public func noriWidgetsRegisterHost() {
    guard WidgetHost.executable != nil else { return }
    let status = LSRegisterURL(WidgetHost.app as CFURL, true)
    if status != noErr {
        NSLog("nori: cannot register widget host: %d", status)
    }
    // Launch through AppKit so PlugInKit can discover the host's nested extension.
    NSWorkspace.shared.openApplication(at: WidgetHost.app, configuration: WidgetHost.registrationConfiguration()) { _, error in
        if let error {
            NSLog("nori: cannot launch widget host: %@", error.localizedDescription)
        }
    }
}

// Publish a command key only once the first snapshot is available.
private final class WidgetBridge: NSObject {
    static let shared = WidgetBridge()
    private let key = SymmetricKey(size: .bits256)
    private let commands = DispatchQueue(label: "dev.nori.widget-commands", qos: .userInitiated)
    private let reloads = DispatchQueue(label: "dev.nori.widget-reloads", qos: .utility)

    private override init() {
        super.init()

        if !WidgetCommand.publish(key) {
            NSLog("nori: cannot prepare widget links")
        }

        if WidgetHost.executable == nil {
            // Fallback for unpacked/legacy layouts where NoriWidgets.appex lives directly in nori.app.
            DispatchQueue.main.async {
                NSAppleEventManager.shared().setEventHandler(
                    self, andSelector: #selector(self.open(_:reply:)),
                    forEventClass: AEEventClass(kInternetEventClass), andEventID: AEEventID(kAEGetURL)
                )
            }
        }
    }

    func reload(kind: String?) {
        guard let hostExecutableURL = WidgetHost.executable else {
            if let kind {
                WidgetCenter.shared.reloadTimelines(ofKind: kind)
            } else {
                WidgetCenter.shared.reloadAllTimelines()
            }
            return
        }
        reloads.sync {
            let proc = Process()
            proc.executableURL = hostExecutableURL
            proc.arguments = kind.map { ["--reload", $0] } ?? ["--reload"]
            proc.standardOutput = FileHandle.nullDevice
            proc.standardError = FileHandle.nullDevice
            let done = DispatchSemaphore(value: 0)
            proc.terminationHandler = { _ in done.signal() }
            do {
                try proc.run()
                if done.wait(timeout: .now() + 2.5) == .timedOut {
                    proc.terminate()
                }
            } catch {
                NSLog("nori: cannot run widget host reload: %@", error.localizedDescription)
            }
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
    WidgetBridge.shared.reload(kind: nil)
}

@_cdecl("nori_widgets_reload_kind")
public func noriWidgetsReloadKind(_ kind: UnsafePointer<CChar>) {
    WidgetBridge.shared.reload(kind: String(cString: kind))
}
