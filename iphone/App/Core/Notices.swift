import MetricKit
import SwiftUI
import UserNotifications

/// The crash that ended the last run, as iOS tells it at the next start: offered once for a report.
final class CrashWatch: NSObject, MXMetricManagerSubscriber {
    static let shared = CrashWatch()
    static func start() { MXMetricManager.shared.add(shared) }

    func didReceive(_: [MXMetricPayload]) {}

    func didReceive(_ payloads: [MXDiagnosticPayload]) {
        guard let payload = payloads.last(where: { $0.crashDiagnostics?.isEmpty == false || $0.hangDiagnostics?.isEmpty == false }) else { return }
        let what: String, trace: MXCallStackTree
        if let crash = payload.crashDiagnostics?.last {
            let signal = crash.signal.map { "signal \($0)" }, exception = crash.exceptionType.map { "exception \($0) code \(crash.exceptionCode ?? 0)" }
            what = "Crash: " + ([crash.terminationReason, signal, exception].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: ", "))
            trace = crash.callStackTree
        } else if let hang = payload.hangDiagnostics?.last { (what, trace) = ("Not responding: \(hang.hangDuration)", hang.callStackTree) } else { return }
        let ended = payload.timeStampEnd, text = "\(what)\n\(CrashWatch.frames(trace))\n\n## Ended\n\(ended.formatted(.iso8601))"
        Task { @MainActor in
            guard (try? await Ask(name: .crashFirst, fields: ["at": .signed(Int64(ended.timeIntervalSince1970 * 1000))]).answer()) as? Bool == true else { return }
            Nori.shared.say(L("nori closed unexpectedly"), action: L("Report")) { CrashWatch.report(text) }
        }
    }

    /// The crashed thread's frames, a line each: the binary and how far into it.
    private static func frames(_ tree: MXCallStackTree) -> String {
        guard let d = (try? JSONSerialization.jsonObject(with: tree.jsonRepresentation())) as? [String: Any], let stacks = d["callStacks"] as? [[String: Any]] else { return "" }
        var out: [String] = [], next = (stacks.first { $0["threadAttributed"] as? Bool == true } ?? stacks.first)?["callStackRootFrames"] as? [[String: Any]] ?? []
        while let frame = next.first, out.count < 60 {
            out.append("  at \(frame["binaryName"] as? String ?? "?") + \((frame["offsetIntoBinaryTextSegment"] as? NSNumber)?.intValue ?? 0)")
            next = frame["subFrames"] as? [[String: Any]] ?? []
        }
        return out.joined(separator: "\n")
    }

    @MainActor private static func report(_ crash: String) {
        Task {
            let fields = ["version": AboutRows.version, "platform": AboutRows.platform, "crash": crash]
            guard let d = (try? await Ask(name: .crashLink, fields: fields.mapValues(Input.text)).answer()) as? [String: String], let link = d["link"].flatMap(URL.init(string:)) else { return Nori.shared.say(Say.failed) }
            // The link carries only what fits: the whole of it goes with it on the clipboard.
            UIPasteboard.general.string = d["whole"]
            await UIApplication.shared.open(link)
        }
    }
}

/// Someone waits for an answer in the jam while nori is out of sight.
@MainActor enum JamNotice {
    private static let id = "jam"
    private(set) static var called = false

    /// Asked as a jam starts, where the notices belong to.
    static func ask() { UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { _, _ in } }

    static func show(_ words: String) {
        guard UIApplication.shared.applicationState != .active else { return }
        called = true
        let said = UNMutableNotificationContent()
        (said.title, said.body, said.interruptionLevel) = (words, Say.yourJam, .active)
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: id, content: said, trigger: nil))
    }

    static func cancel() {
        guard called else { return }
        called = false
        UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [id])
        UNUserNotificationCenter.current().removePendingNotificationRequests(withIdentifiers: [id])
    }
}

/// What the app icon's long press offers.
@MainActor enum QuickActions {
    static func offer() {
        let item = { (type: String, title: String, glyph: String) in UIApplicationShortcutItem(type: type, localizedTitle: title, localizedSubtitle: nil, icon: UIApplicationShortcutIcon(systemImageName: glyph)) }
        UIApplication.shared.shortcutItems = [item("search", Say.search, "magnifyingglass"), item("songs", L("Shuffle songs"), "shuffle"), item("albums", L("Shuffle albums"), "square.stack")]
    }

    static func run(_ type: String) {
        Task {
            // Started for it, the app opens a profile first.
            for _ in 0..<100 where Nori.shared.stage == .starting { try? await Task.sleep(for: .milliseconds(100)) }
            guard Nori.shared.stage == .open else { return }
            if type == "search" { return Nori.shared.wantsSearch = true }
            let r: Result<Bool, BridgeFailure> = await offMain { takeAction(nori_ios_shuffle_library(type == "albums" ? 1 : 0)) }
            switch r {
            case .success(let any): if !any, let words = Say.note(NORI_NOTE_NOTHING_TO_PLAY, 0) { Nori.shared.say(words) }
            case .failure(let e): Nori.shared.say(Say.failure(e, during: Say.couldNotLoadSongs))
            }
        }
    }
}

/// The window's delegate, for the quick actions: SwiftUI tells of none.
final class SceneDelegate: NSObject, UIWindowSceneDelegate {
    func windowScene(_: UIWindowScene, performActionFor item: UIApplicationShortcutItem, completionHandler: @escaping (Bool) -> Void) {
        MainActor.assumeIsolated { QuickActions.run(item.type) }
        completionHandler(true)
    }
}

/// A newer nori, found once a day or when asked. AltStore installs it; nori only says so.
@MainActor @Observable final class Updates {
    static let shared = Updates()

    enum State: Equatable {
        case idle, checking
        case latest(String), noFile(String, page: String), available(Found), failed(String)
    }
    struct Found: Equatable { let version: String, notes: String, page: String, file: String }

    private(set) var state = State.idle
    /// It is said over the page: not after Later.
    private(set) var offers = false

    func check(asked: Bool = false) {
        guard state != .checking else { return }
        let was = state
        if asked { state = .checking }
        Task {
            do throws(BridgeFailure) {
                guard let d = try await Ask(name: .updateCheck, fields: ["asked": .bool(asked)]).answer() as? [String: Any] else { return state = was }
                let version = d["version"] as? String ?? "", page = d["page"] as? String ?? ""
                switch d["state"] as? String {
                case "UpToDate": state = .latest(version)
                case "NoFile": state = .noFile(version, page: page)
                case "Available":
                    state = .available(Found(version: version, notes: d["notes"] as? String ?? "", page: page, file: d["file"] as? String ?? ""))
                    offers = d["skipped"] as? Bool != true
                default: state = was
                }
            } catch { state = asked ? .failed(Say.failure(error, during: "")) : was }
        }
    }

    func later() {
        guard case .available(let u) = state else { return }
        withAnimation(Theme.shared.motion) { offers = false }
        Ask(name: .updateLater, fields: ["version": .text(u.version)]).go()
    }

    /// AltStore, or a store like it, asked for the new version; its page where there is none.
    func update() {
        guard case .available(let u) = state else { return }
        withAnimation(Theme.shared.motion) { offers = false }
        Task {
            _ = try? await Ask(name: .updateInstalling).answer()
            for store in ["altstore", "sidestore"] {
                var link = URLComponents()
                (link.scheme, link.host, link.queryItems) = (store, "install", [URLQueryItem(name: "url", value: u.file)])
                if let url = link.url, UIApplication.shared.canOpenURL(url) {
                    await UIApplication.shared.open(url)
                    return
                }
            }
            if let page = URL(string: u.page) { await UIApplication.shared.open(page) }
        }
    }

    /// What the update that brought this version changed, once.
    func changelog() async {
        guard let d = (try? await Ask(name: .changelog).answer()) as? [String: Any], let notes = d["notes"] as? String, !notes.isEmpty else { return }
        Nori.shared.question = Question(title: LF("New in nori %@", d["version"] as? String ?? ""), text: notes, yes: Say.ok, no: "") {}
    }

    /// About's row in words.
    var line: String {
        switch state {
        case .idle: return LF("Version %@", AboutRows.version)
        case .checking: return L("Checking…")
        case .latest: return LF("You have the latest version (%@)", AboutRows.version)
        case .noFile(let v, _): return LF("nori %@ is out, but has no download for this phone", v)
        case .available(let u): return LF("nori %@ is available", u.version)
        case .failed(let why): return LF("Could not check: %@", why)
        }
    }
}

/// A newer release, said quietly at the top of the page: its version, the start of its notes, a tap showing all of
/// them, and Later or Update.
struct UpdateBanner: View {
    @State private var open = false
    @Environment(\.look) private var look

    var body: some View {
        if Updates.shared.offers, case .available(let u) = Updates.shared.state {
            VStack(alignment: .leading, spacing: 0) {
                Text(LF("nori %@ is available", u.version)).type(15, .semibold)
                if !u.notes.isEmpty {
                    SwiftUI.Group {
                        if open { ScrollView { Text(u.notes).type(13).frame(maxWidth: .infinity, alignment: .leading) }.frame(maxHeight: 280).fixedSize(horizontal: false, vertical: true) } else { Text(u.notes).type(13).lineLimit(3) }
                    }
                    .foregroundStyle(look.soft).padding(.top, 4).contentShape(Rectangle()).onTapGesture { open.toggle() }
                }
                HStack(spacing: 0) {
                    if !open, !u.notes.isEmpty { word(L("What's new")) { open = true } }
                    Spacer(minLength: 0)
                    word(L("Later")) { Updates.shared.later() }
                    word(L("Update")) { Updates.shared.update() }
                }
                .padding(.leading, -12).padding(.top, 4)
            }
            .padding(.leading, 16).padding(.trailing, 8).padding(.top, 14).padding(.bottom, 4)
            .foregroundStyle(look.text)
            .background(look.raised, in: RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous).strokeBorder(look.line, lineWidth: 0.5))
            .padding(.horizontal, 12).padding(.top, 8)
        }
    }

    private func word(_ title: String, _ run: @escaping () -> Void) -> some View {
        Button(title, action: run).type(14, .semibold, most: 20).buttonStyle(Pressed()).padding(.horizontal, 12).frame(minHeight: 44)
    }
}
