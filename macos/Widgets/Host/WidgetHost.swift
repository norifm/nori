import AppKit
import CryptoKit
import Foundation
import WidgetKit

/// Background-only container app (`LSBackgroundOnly = true`) for `NoriWidgets.appex`.
///
/// macOS Notification Center delivers third-party widget `Link` URLs directly to the widget
/// extension's containing app with `activates = true`. Hosting the extension here lets playback
/// and favorite controls execute over the local socket without activating or focusing `nori.app`,
/// while navigation links and bare widget clicks still open the enclosing `nori.app`.
@main
struct NoriWidgetHostMain {
    static func main() {
        let args = Array(CommandLine.arguments.dropFirst())
        if args.first == "--reload" {
            let kind = args.count > 1 ? args[1] : nil
            reloadAndExit(kind: kind)
        }

        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)
        let delegate = WidgetHostDelegate(registerOnly: args.contains("--register"))
        app.delegate = delegate
        withExtendedLifetime(delegate) {
            app.run()
        }
    }
}

private func reloadAndExit(kind: String?) -> Never {
    if let kind, !kind.isEmpty {
        WidgetCenter.shared.reloadTimelines(ofKind: kind)
    } else {
        WidgetCenter.shared.reloadAllTimelines()
    }
    // Round-trip on the same WidgetCenter XPC connection so chronod processes the reload
    // before this helper exits. Bound wait so shutdown cannot stall.
    WidgetCenter.shared.getCurrentConfigurations { _ in
        exit(0)
    }
    DispatchQueue.global().asyncAfter(deadline: .now() + 2.0) {
        exit(0)
    }
    dispatchMain()
}

private final class WidgetHostDelegate: NSObject, NSApplicationDelegate {
    private let registerOnly: Bool
    private let commands = DispatchQueue(label: "dev.nori.widget-host.commands", qos: .userInitiated)
    private var receivedURL = false
    private var pendingBareOpen: DispatchWorkItem?
    private var idleExit: DispatchWorkItem?
    private var activeCommands = 0

    init(registerOnly: Bool) {
        self.registerOnly = registerOnly
        super.init()
    }

    func applicationWillFinishLaunching(_ notification: Notification) {
        NSAppleEventManager.shared().setEventHandler(
            self,
            andSelector: #selector(handleGetURL(_:reply:)),
            forEventClass: AEEventClass(kInternetEventClass),
            andEventID: AEEventID(kAEGetURL)
        )
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        if registerOnly {
            // Launched once by nori.app via NSWorkspace to clear LaunchServices' launch-disabled
            // flag and register PlugIns/NoriWidgets.appex with PlugInKit.
            // Startup can precede profile selection. The snapshot writer requests a reload
            // when fresh data is ready, so registration must not redraw the previous profile.
            WidgetCenter.shared.getCurrentConfigurations { [weak self] _ in
                DispatchQueue.main.async {
                    guard let self, !self.receivedURL, self.activeCommands == 0 else { return }
                    NSApp.terminate(nil)
                }
            }
            scheduleIdleExit(after: 2.0)
            return
        }

        // If launched by clicking a widget area with no URL, wait briefly for a cold-launch
        // kAEGetURL before opening the parent nori.app.
        if !receivedURL {
            scheduleBareOpen(after: 0.15)
        }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        scheduleBareOpen(after: 0.05)
        return false
    }

    @objc private func handleGetURL(_ event: NSAppleEventDescriptor, reply: NSAppleEventDescriptor) {
        guard let url = event.paramDescriptor(forKeyword: keyDirectObject)?.stringValue else { return }
        receivedURL = true
        pendingBareOpen?.cancel()
        pendingBareOpen = nil
        idleExit?.cancel()
        idleExit = nil
        activeCommands += 1

        commands.async { [weak self] in
            Self.dispatch(url: url)
            DispatchQueue.main.async {
                guard let self else { return }
                self.activeCommands = max(0, self.activeCommands - 1)
                if self.activeCommands == 0 {
                    // Stay warm briefly so rapid clicks avoid repeated cold launches, then exit.
                    self.scheduleIdleExit(after: 5.0)
                }
            }
        }
    }

    private func scheduleBareOpen(after delay: TimeInterval) {
        pendingBareOpen?.cancel()
        let item = DispatchWorkItem { [weak self] in
            guard let self else { return }
            self.pendingBareOpen = nil
            self.idleExit?.cancel()
            self.idleExit = nil
            self.activeCommands += 1
            self.commands.async { [weak self] in
                Self.openParentApp()
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.activeCommands = max(0, self.activeCommands - 1)
                    if self.activeCommands == 0 {
                        self.scheduleIdleExit(after: 1.0)
                    }
                }
            }
        }
        pendingBareOpen = item
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: item)
    }

    private func scheduleIdleExit(after delay: TimeInterval) {
        idleExit?.cancel()
        let item = DispatchWorkItem { [weak self] in
            guard let self, self.activeCommands == 0 else { return }
            NSApp.terminate(nil)
        }
        idleExit = item
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: item)
    }

    private static func dispatch(url: String) {
        guard let (delivery, command) = WidgetCommand.classify(url, key: WidgetCommand.loadKey()) else {
            return
        }
        switch delivery {
        case .openApp:
            openParentApp()
        case .openRoute:
            if let command {
                _ = WidgetCommand.sendCommand(command)
            }
            openParentApp()
        case .backgroundOrLaunch:
            guard let command else { return }
            if !WidgetCommand.sendCommand(command) {
                openParentApp()
            }
        case .backgroundOnly:
            guard let command else { return }
            _ = WidgetCommand.sendCommand(command)
        }
    }

    private static func parentAppURL() -> URL? {
        // Expected bundle layout: nori.app/Contents/Helpers/nori.app
        let candidate = Bundle.main.bundleURL
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
        if candidate.pathExtension == "app", FileManager.default.fileExists(atPath: candidate.path) {
            return candidate
        }
        return NSWorkspace.shared.urlForApplication(withBundleIdentifier: "dev.nori.desktop")
    }

    private static func openParentApp() {
        guard let appURL = parentAppURL() else { return }
        let config = NSWorkspace.OpenConfiguration()
        config.activates = true
        let done = DispatchSemaphore(value: 0)
        NSWorkspace.shared.openApplication(at: appURL, configuration: config) { _, _ in
            done.signal()
        }
        _ = done.wait(timeout: .now() + 2.0)
    }
}
