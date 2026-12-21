import AppKit
import CoreServices
import CryptoKit
import Foundation
import WidgetKit

// The Rust host loads this bridge when it first publishes the widget snapshot.
private final class WidgetBridge: NSObject {
    static let shared = WidgetBridge()
    private let key = SymmetricKey(size: .bits256)
    private let hostAppURL: URL?
    private let hostExecutableURL: URL?
    private let commands = DispatchQueue(label: "dev.nori.widget-commands", qos: .userInitiated)
    private let reloads = DispatchQueue(label: "dev.nori.widget-reloads", qos: .utility)

    private override init() {
        let candidate = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/NoriWidgetHost.app")
        let exe = candidate.appendingPathComponent("Contents/MacOS/NoriWidgetHost")
        if FileManager.default.isExecutableFile(atPath: exe.path) {
            self.hostAppURL = candidate
            self.hostExecutableURL = exe
        } else {
            self.hostAppURL = nil
            self.hostExecutableURL = nil
        }
        super.init()

        if !WidgetCommand.publish(key) {
            NSLog("nori: cannot prepare widget links")
        }

        if let hostAppURL {
            registerHostApp(hostAppURL)
        } else {
            // Fallback for unpacked/legacy layouts where NoriWidgets.appex lives directly in nori.app.
            DispatchQueue.main.async {
                NSAppleEventManager.shared().setEventHandler(
                    self, andSelector: #selector(self.open(_:reply:)),
                    forEventClass: AEEventClass(kInternetEventClass), andEventID: AEEventID(kAEGetURL)
                )
            }
        }
    }

    private func registerHostApp(_ url: URL) {
        // Ensure LaunchServices knows the embedded background widget host and clears
        // launch-disabled so PlugInKit registers its nested NoriWidgets.appex.
        _ = LSRegisterURL(url as CFURL, true)
        let bundleID = Bundle(url: url)?.bundleIdentifier ?? "dev.nori.desktop.widget-host"
        if NSRunningApplication.runningApplications(withBundleIdentifier: bundleID).isEmpty {
            let config = NSWorkspace.OpenConfiguration()
            config.activates = false
            config.addsToRecentItems = false
            config.arguments = ["--register"]
            NSWorkspace.shared.openApplication(at: url, configuration: config, completionHandler: nil)
        }
    }

    func reload(kind: String?) {
        guard let hostExecutableURL else {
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
