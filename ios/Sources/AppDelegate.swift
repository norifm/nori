import SystemConfiguration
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

/// Tells the core when a network comes up, for the app's life. SystemConfiguration's own watch: Network's
/// path monitor needs a Swift overlay that iOS 12 may lack.
enum NetworkWatch {
    private static var route: SCNetworkReachability?

    static func start() {
        // Address 0.0.0.0 stands for any network.
        var any = sockaddr_in()
        any.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        any.sin_family = sa_family_t(AF_INET)
        route = withUnsafePointer(to: &any) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { SCNetworkReachabilityCreateWithAddress(nil, $0) }
        }
        guard let route else { return }
        SCNetworkReachabilitySetCallback(route, { _, flags, _ in
            guard flags.contains(.reachable), !flags.contains(.connectionRequired) else { return }
            nori_ios_network_back()
            DispatchQueue.main.async { NotificationCenter.default.post(name: .noriNetworkBack, object: nil) }
        }, nil)
        SCNetworkReachabilitySetDispatchQueue(route, DispatchQueue.global(qos: .utility))
    }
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
        Bonjour.start()
        NetworkWatch.start()
        let dir = dataDirectory().path
        nori_ios_keep_log(dir, Int32(TimeZone.current.secondsFromGMT() / 60))
        DispatchQueue.global(qos: .userInitiated).async {
            if let failed = (dir.withCString { d in taken(nori_ios_sync_open(d)) }) { NSLog("nori: sync: %@", failed) }
            let failed = Core.open()
            // Said once the first screen is up: while the alert shows, the welcome can't be presented, and
            // `restyle` dismisses what is over the shell it replaces.
            defer {
                self.sayRepair(dir)
                self.sayUnpaired()
            }
            if let failed {
                let active = dir.withCString { takenJSON(nori_ios_active($0)) } as? [String: Any]
                DispatchQueue.main.async {
                    // No profile yet: the first run's welcome. One that did not open: the pages say so, with Try Again.
                    if active?.isEmpty == true { self.window?.rootViewController?.present(FirstRun(), animated: false) }
                    else { Core.shared.notOpened(active?["label"] as? String ?? "", failed) }
                }
                return
            }
            Core.tookOpen()
            self.askToPair()
        }
        return true
    }

    /// Once after the update that made devices pair: its page, over the app. Alerts come first; the page then
    /// waits for the next launch.
    private func askToPair() {
        guard nori_ios_moved_notice() != 0 else { return }
        DispatchQueue.main.async {
            guard let shell = self.window?.rootViewController as? ShellController, shell.presentedViewController == nil else { return }
            let page = UpgradePage()
            page.pairs = { [weak shell] in shell?.current.pushViewController(PairPage(), animated: true) }
            let nav = NavController(rootViewController: page)
            nav.modalPresentationStyle = .fullScreen
            shell.present(nav, animated: !Motion.plain)
        }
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
                self.sayUnpaired()
            })
            top?.present(said, animated: true)
            self.repairAlert = said
        }
    }

    /// The unpaired alert while it shows, to say again over a shell `restyle` puts in its place.
    private weak var unpairedAlert: UIAlertController?

    /// Another device unpaired this iPod (`nori_ios_sync_unpaired_by`): said over whatever shows until OK
    /// closes it, after the repair's, and again at the next launch until then.
    func sayUnpaired() {
        DispatchQueue.global(qos: .utility).async {
            guard let name = taken(nori_ios_sync_unpaired_by()) else { return }
            DispatchQueue.main.async {
                guard self.repairAlert == nil, self.unpairedAlert == nil else { return }
                var top = self.window?.rootViewController
                while let next = top?.presentedViewController { top = next }
                let said = UIAlertController(title: nil, message: Say.syncEvent("Unpaired", name: name, refused: ""), preferredStyle: .alert)
                said.addAction(UIAlertAction(title: Say.ok, style: .default) { _ in
                    DispatchQueue.global(qos: .utility).async { nori_ios_sync_unpaired_seen() }
                })
                top?.present(said, animated: true)
                self.unpairedAlert = said
            }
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
        let unpairedShown = unpairedAlert != nil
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
        if unpairedShown {
            unpairedAlert = nil
            sayUnpaired()
        }
    }

    /// A nori:// link opened from elsewhere (the relay's pages). A link to a song, album or playlist shows
    /// its page where the open profile's library has it, else opens the public link it carries in Safari;
    /// any other is a jam invite, and joins its jam.
    func application(_ app: UIApplication, open url: URL, options: [UIApplication.OpenURLOptionsKey: Any] = [:]) -> Bool {
        linkOpened(url.absoluteString)
        return true
    }

    /// Takes `link` as `application(_:open:)` does. Main thread.
    func linkOpened(_ link: String) {
        // The core reads the library, which may ask the server: off the main thread.
        DispatchQueue.global(qos: .userInitiated).async {
            let open = nori_ios_is_open() != 0
            let found = takenJSON(link.withCString { nori_ios_shared_at($0) }) as? [String: Any]
            // A link that starts the app comes before its profile is open, and the library answers it: it
            // waits for the profile (`Core.opened`). With no profile, or one that did not open, it is
            // answered now.
            let active = found == nil || open ? nil : dataDirectory().path.withCString { takenJSON(nori_ios_active($0)) } as? [String: Any]
            DispatchQueue.main.async {
                guard found != nil, active?.isEmpty == false, Core.shared.unopened == nil else { return self.opened(link, shared: found) }
                // Opened meanwhile: asked again, of its library this time.
                if Core.shared.isOpen { self.linkOpened(link) } else { Core.shared.linkWaiting = link }
            }
        }
    }

    private func opened(_ link: String, shared: [String: Any]?) {
        guard let shared else { return JamJoin.join(link) }
        if shared["at"] as? String == "here", let page = shared["page"] as? Int, let arg = shared["arg"] as? String {
            guard let shell = window?.rootViewController as? ShellController else { return }
            let show = { shell.current.pushViewController(PageController(kind: Int32(page), arg: arg, title: shared["title"] as? String ?? ""), animated: true) }
            // Over the player or a sheet, the page would open unseen.
            if shell.presentedViewController != nil { shell.dismiss(animated: true, completion: show) } else { show() }
            return
        }
        let name = shared["name"] as? String ?? ""
        if let url = (shared["public"] as? String).flatMap(URL.init(string:)) {
            UIApplication.shared.open(url)
            Toast.show(Say.sharedInBrowser(name))
        } else {
            Toast.show(Say.sharedElsewhere(name))
        }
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
