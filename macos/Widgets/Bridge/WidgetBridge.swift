import AppKit
import CoreServices
import CryptoKit
import Foundation
import WidgetKit

struct WidgetHostRegistration {
    private var pending = true

    mutating func takeConfiguration() -> NSWorkspace.OpenConfiguration? {
        guard pending else { return nil }
        pending = false
        let config = NSWorkspace.OpenConfiguration()
        config.activates = false
        config.addsToRecentItems = false
        // Only a new instance receives arguments. Reopening a warm link handler opens nori.
        config.createsNewApplicationInstance = true
        config.arguments = ["--register"]
        return config
    }
}

// The Rust host loads this bridge when it first publishes the widget snapshot.
private final class WidgetBridge: NSObject {
    static let shared = WidgetBridge()
    private let key = SymmetricKey(size: .bits256)
    private let hostAppURL: URL?
    private let hostExecutableURL: URL?
    private let commands = DispatchQueue(label: "dev.nori.widget-commands", qos: .userInitiated)
    private var registration = WidgetHostRegistration() // Access only on reloads.
    private let reloads = DispatchQueue(label: "dev.nori.widget-reloads", qos: .utility)

    private override init() {
        let candidate = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/nori.app")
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

        if hostAppURL == nil {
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
        guard let hostAppURL, let hostExecutableURL else {
            if let kind {
                WidgetCenter.shared.reloadTimelines(ofKind: kind)
            } else {
                WidgetCenter.shared.reloadAllTimelines()
            }
            return
        }
        reloads.sync {
            if let config = registration.takeConfiguration() {
                let status = LSRegisterURL(hostAppURL as CFURL, true)
                if status != noErr {
                    NSLog("nori: cannot register widget host: %d", status)
                }
                // The registration delegate reloads all timelines, including this first request.
                NSWorkspace.shared.openApplication(at: hostAppURL, configuration: config) { _, error in
                    if let error {
                        NSLog("nori: cannot launch widget host: %@", error.localizedDescription)
                        self.reload(kind: kind)
                    }
                }
                return
            }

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
