import UIKit

/// The app's data directory: `Library/Application Support/nori`, excluded from backups (the stream cache
/// and downloads live under it).
func dataDirectory() -> URL {
    let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
    var dir = support.appendingPathComponent("nori", isDirectory: true)
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    var values = URLResourceValues()
    values.isExcludedFromBackup = true
    try? dir.setResourceValues(values)
    return dir
}

final class AppDelegate: UIResponder, UIApplicationDelegate {
    var window: UIWindow?

    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        let window = UIWindow(frame: UIScreen.main.bounds)
        // UIKit asks the shell for its status bar before it would load the view that fills the tabs.
        let shell = ShellController()
        shell.loadViewIfNeeded()
        window.rootViewController = shell
        window.backgroundColor = Theme.background
        window.tintColor = Theme.accent
        window.makeKeyAndVisible()
        self.window = window
        Core.shared.start(in: window)
        NowPlaying.shared.start()
        Bonjour.shared.start()
        let dir = dataDirectory().path
        nori_ios_keep_log(dir, Int32(TimeZone.current.secondsFromGMT() / 60))
        DispatchQueue.global(qos: .userInitiated).async {
            let failed = Core.open()
            // Said once the first screen is up: while the alert shows, the welcome can't be presented, and
            // `restyle` dismisses what is over the shell it replaces.
            defer { self.sayRepair(dir) }
            if let failed {
                let active = dir.withCString { takenJSON(nori_ios_active($0)) } as? [String: Any]
                DispatchQueue.main.async {
                    // No profile yet: the first run's welcome. One that did not open: the pages say so, with Try Again.
                    if active?.isEmpty == true { self.window?.rootViewController?.present(FirstRun(), animated: false) }
                    else { Core.shared.notOpened(active?["label"] as? String ?? "", failed) }
                }
                return
            }
            let mode = SettingsPage.value("theme") ?? Theme.mode
            let season = SettingsPage.value("season") ?? Theme.season
            DispatchQueue.main.async {
                let langChanged = Say.refreshLanguage()
                if Theme.keep(mode: mode, season: season) || langChanged { self.restyle() }
                Core.shared.opened()
            }
        }
        return true
    }

    /// The repair's alert while it shows, to say again over a shell `restyle` puts in its place.
    private weak var repairAlert: UIAlertController?

    /// The app's data was found damaged as it opened and repaired, or kept in memory: said over whatever
    /// shows until OK closes it.
    private func sayRepair(_ dir: String) {
        guard let repair = dir.withCString({ takenJSON(nori_ios_repair($0)) }) as? [String: Any] else { return }
        let text = Say.repaired(saved: repair["saved"] as? Bool ?? true, lost: repair["lost"] as? [String] ?? [])
        DispatchQueue.main.async {
            var top = self.window?.rootViewController
            while let next = top?.presentedViewController { top = next }
            let said = UIAlertController(title: nil, message: text, preferredStyle: .alert)
            said.addAction(UIAlertAction(title: Say.ok, style: .default) { _ in
                DispatchQueue.global(qos: .utility).async { dir.withCString { nori_ios_repair_said($0) } }
            })
            top?.present(said, animated: true)
            self.repairAlert = said
        }
    }

    /// The date may have moved the season (nothing else ticks): the colours are read again.
    func applicationDidBecomeActive(_ application: UIApplication) {
        if Theme.keep(mode: Theme.mode, season: Theme.season) { restyle() }
    }

    /// Builds the interface again in the colours `Theme` now has, on the tab it was on, with `page` over
    /// that tab's first page, and the first run or the player over it where it was.
    func restyle(showing page: UIViewController? = nil) {
        guard let window else { return }
        let old = window.rootViewController
        let shown = old?.presentedViewController
        let repairShown = repairAlert != nil
        let tab = (old as? ShellController)?.selectedIndex ?? 0
        let shell = ShellController()
        shell.loadViewIfNeeded()
        shell.select(tab)
        if let page { shell.current.pushViewController(page, animated: false) }
        window.backgroundColor = Theme.background
        window.tintColor = Theme.accent
        UIView.transition(with: window, duration: Motion.plain ? 0 : 0.25, options: .transitionCrossDissolve, animations: {
            // What is over the old shell goes with it, or UIKit leaves its view over the new one.
            shown?.dismiss(animated: false)
            window.rootViewController = shell
            if let firstRun = shown as? FirstRun {
                shell.present(firstRun.rebuilt(), animated: false)
            } else if shown is PlayerCard {
                shell.present(PlayerCard(), animated: false)
            }
        })
        // Not said yet: OK did not close it. Read off the main thread, as at launch.
        if repairShown { DispatchQueue.global(qos: .utility).async { self.sayRepair(dataDirectory().path) } }
    }

    /// A nori://jam invite opened from elsewhere (the relay's invite page): joins its jam.
    func application(_ app: UIApplication, open url: URL, options: [UIApplication.OpenURLOptionsKey: Any] = [:]) -> Bool {
        JamJoin.join(url.absoluteString)
        return true
    }

    func applicationDidEnterBackground(_ application: UIApplication) {
        nori_ios_background()
    }

    func applicationWillEnterForeground(_ application: UIApplication) {
        nori_ios_foreground()
        Core.shared.refresh()
    }

    func applicationDidReceiveMemoryWarning(_ application: UIApplication) {
        CoverCache.trim()
        nori_ios_memory_warning()
    }
}
