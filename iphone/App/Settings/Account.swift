import Network
import SwiftUI
import WebKit

/// A provider's sign-in page to show, for saved profile `profile`.
struct SignInAsk: Identifiable, Equatable {
    let profile: String
    let url: String
    var id: String { profile + url }
}

/// Signing in offered for the open profile or a member of its group, and why (the core's `SignInWhy`): `Asked` (just
/// added), `Ended` (its provider ended the session) or `Blocked` (it refuses to play without an account).
struct SignInOffer: Equatable {
    let profile: String
    let kind: String
    let why: String
}

/// The words of signing a provider's account in, by the provider's name.
@MainActor struct AccountWords {
    let name: String
    let jellyfin: Bool
    init(kind: String) {
        name = Sources.words(kind).name
        jellyfin = kind == "jellyfin"
    }
    var signIn: String { LF("Sign in to %1$@", name) }
    var risk: String { LF("Signing in through a plugin may be against %1$@’s terms. Music still plays without signing in.", name) }
    var blocked: String { LF("%1$@ is blocking playback without an account.", name) }
    var blockedRisk: String { LF("Signing in through a plugin may be against %1$@’s terms.", name) }
    var signedOutAgain: String { LF("%1$@ signed you out. Sign in again to see your library and likes.", name) }
    var steps: [String] {
        [LF("In a private browser window, sign in to %1$@.", name),
         L("Open the developer tools: press F12, or right-click the page and choose Inspect. Then open the Network tab."),
         L("Choose Doc (HTML in Firefox), then reload with Ctrl+Shift+R (Cmd+Shift+R on a Mac)."),
         L("Right-click the request that appears and choose Copy › Copy as cURL. In Firefox: Copy Value › Copy as cURL."),
         L("Close the window without signing out, then paste the request here.")]
    }

    enum Way { case page, paste, code }

    /// Why a sign-in didn't take; nil when it did, or is to an account the profile doesn't sync with, which its page says.
    func failed(_ answer: Any?, _ way: Way) -> String? {
        switch (answer as? [String: Any])?["kind"] as? String {
        case "SignedIn", "OtherAccount": return nil
        case "Unreachable": return LF("Couldn’t reach %1$@. Nothing changed.", name)
        default: break
        }
        switch way {
        case .page: return LF("%1$@ didn’t accept this sign-in.", name)
        case .code: return L("It wasn’t allowed. Get a new code and try again.")
        case .paste:
            return (answer as? [String: Any])?["kind"] as? String == "NoSession" ? L("These aren’t a signed-in session’s cookies. Copy them while signed in.")
                : LF("%1$@ didn’t accept these cookies. Sign in again in a private window and copy them anew.", name)
        }
    }
}

extension Nori {
    /// What the core has to show about the open profile's account: its sign-in offered or opened, or nothing any more.
    /// `added` says how the profile was just added.
    func signInDue(_ added: String? = nil) {
        Task {
            var ask = Ask(name: "signInDue")
            if let added { ask.fields["added"] = added }
            follow((try? await ask.answer()) as? [String: Any])
        }
    }

    /// Opens the offer's sign-in: the provider's page, or a code.
    func openSignIn() { Task { follow((try? await Ask(name: "signInWay").answer()) as? [String: Any]) } }

    private func follow(_ event: [String: Any]?) {
        guard let event, let open = Profile.all().first(where: \.active) else { return }
        switch event["kind"] as? String {
        case "offer": signInOffer = SignInOffer(profile: open.id, kind: open.kind, why: event["why"] as? String ?? "")
        case "page": if let url = event["url"] as? String { signIn = SignInAsk(profile: open.id, url: url) }
        case "code": codeSignIn = SignInAsk(profile: open.id, url: "")
        case "close": signInOffer = nil
        default: break
        }
    }

    /// How a sign-in to `profile` went: the profile opens again as whoever signed in where it is open.
    func signedIn(_ profile: String, _ answer: Any?) {
        let d = answer as? [String: Any]
        otherAccount[profile] = d?["kind"] as? String == "OtherAccount" ? (d?["name"] as? String ?? "") : nil
        accountChanged(profile)
    }

    func accountChanged(_ profile: String) {
        let all = Profile.all(), p = all.first { $0.id == profile }
        if p?.active == true || all.first(where: { $0.id == p?.group })?.active == true { reopen() } else { settingsChanged() }
    }
}

/// The sign-in a just-added profile is offered, and a session its provider ended, over whatever shows.
struct SignInOffered: ViewModifier {
    func body(content: Content) -> some View {
        let nori = Nori.shared, words = AccountWords(kind: nori.signInOffer?.kind ?? "")
        content.alert(LF("Sign in to %1$@?", words.name), isPresented: Binding(get: { nori.signInOffer != nil }, set: { if !$0 { nori.signInOffer = nil } }), presenting: nori.signInOffer) { offer in
            Button(words.signIn) {
                // A member of the open group signs in on its own page.
                if Profile.all().first(where: \.active)?.id == offer.profile { nori.openSignIn() } else { nori.wanted = .editProfile(offer.profile, offer.kind) }
            }
            if offer.why == "Ended" { Button(L("Don’t Show Again")) { Ask(name: "signInQuiet").go() } }
            Button(L("Not Now"), role: .cancel) {}
        } message: { offer in
            if words.jellyfin {
                Text(L("Sign in to see your own Home, your library and your likes."))
            } else {
                switch offer.why {
                case "Blocked": Text(words.blocked + "\n\n" + words.blockedRisk)
                case "Ended": Text(words.signedOutAgain + "\n\n" + words.risk)
                default: Text(L("See your own Home, your library and your likes. Music plays without it too.") + "\n\n" + words.risk)
                }
            }
        }
    }
}

/// A provider profile's account on its page: who is signed in, opening those it may act as and Sign out, or the ways
/// to sign in.
struct AccountPart: View {
    let profile: Profile
    @State private var d: [String: Any] = [:]
    @State private var people: [[String: Any]] = []
    @State private var open = false
    @State private var next: Next?
    @State private var page: SignInAsk?
    @State private var code: SignInAsk?
    @State private var pasting = false
    @State private var failure = ""
    @Environment(\.look) private var look

    private enum Next { case page(String), code, paste }

    var body: some View {
        let nori = Nori.shared, words = AccountWords(kind: profile.kind), state = d["state"] as? String ?? "", signed = state == "SignedIn"
        VStack(alignment: .leading, spacing: 0) {
            // A provider without accounts has nothing here.
            if !(d["ways"] as? [Any] ?? []).isEmpty { Group(title: L("Account")) {
                if signed {
                    let acting = people.first { $0["chosen"] as? Bool == true } ?? people.first, name = d["name"] as? String ?? "", as_ = acting?["name"] as? String
                    Identity(name: name.isEmpty ? as_ ?? L("Signed in") : name, detail: as_ == name || as_ == nil || name.isEmpty ? L("Signed in") : as_, picture: acting?["picture"] as? String ?? (profile.own ? "" : profile.picture), arrow: true) { open = true }
                } else {
                    GroupRow(L("Sign in"), detail: state == "Ended" ? words.signedOutAgain : nil, glyph: Iconoir.user, arrow: true) { open = true }
                }
            } }
            if let other = nori.otherAccount[profile.id] {
                Text(other.isEmpty ? L("This profile syncs with another account. Sign in to that one.") : LF("This profile syncs with %1$@. Sign in to that account.", other)).type(15).foregroundStyle(Color.wrong).padding(.horizontal, Space.gutter).padding(.top, 8)
            }
            if !failure.isEmpty { Text(failure).type(14).foregroundStyle(Color.wrong).padding(.horizontal, Space.gutter).padding(.top, 8) }
        }
        .task(id: nori.changes) { await read() }
        .onDisappear { Ask(name: "accountLeft").go(); Nori.shared.accountSheet = false }
        .onChange(of: open || page != nil || code != nil || pasting) { _, now in Nori.shared.accountSheet = now }
        .sheet(isPresented: $open, onDismiss: go) { if signed { account } else { ways(words) } }
        .sheet(item: $page) { SignInPage(ask: $0) }
        .sheet(item: $code) { CodeSheet(ask: $0) }
        .sheet(isPresented: $pasting) { PasteSheet(profile: profile, ways: d["ways"] as? [[String: Any]] ?? [], guide: d["guide"] as? String ?? "") }
    }

    /// The way picked, once the sheet it was picked in is gone.
    private func go() {
        switch next {
        case .page(let url): page = SignInAsk(profile: profile.id, url: url)
        case .code: code = SignInAsk(profile: profile.id, url: "")
        case .paste: pasting = true
        case nil: break
        }
        next = nil
    }

    private func ways(_ words: AccountWords) -> some View {
        let ways = d["ways"] as? [[String: Any]] ?? []
        return SheetPage(title: L("Sign in")) {
            Group {
                ForEach(ways.indices, id: \.self) { i in
                    switch ways[i]["way"] as? String {
                    case "page": GroupRow(words.signIn, glyph: Iconoir.globe, arrow: true) { next = .page(ways[i]["url"] as? String ?? ""); open = false }
                    case "code": GroupRow(L("Sign in with a code"), glyph: Iconoir.key, arrow: true) { next = .code; open = false }
                    default: GroupRow(L("Paste cookies"), glyph: Iconoir.copy, arrow: true) { next = .paste; open = false }
                    }
                }
            }
            if !words.jellyfin {
                Text(Nori.shared.rules.needsAccount.contains(profile.id) ? words.blockedRisk : words.risk).type(13).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.top, 10)
            }
        }
    }

    private var account: some View {
        SheetPage(title: L("Account")) {
            if people.count > 1 {
                Group(title: L("Channel")) {
                    ForEach(people.indices, id: \.self) { i in
                        let chosen = people[i]["chosen"] as? Bool == true
                        Identity(name: people[i]["name"] as? String ?? "", detail: people[i]["detail"] as? String, picture: people[i]["picture"] as? String ?? "", chosen: chosen) { if !chosen { choose(i) } }
                    }
                }
            }
            Group { GroupRow(L("Sign out")) { run { try await Ask.signOut(profile.id).answer() } } }.padding(.top, 8)
        }
    }

    private func read() async {
        guard let now = try? await Ask.account(profile.id).answer() as? [String: Any] else { return }
        d = now
        people = now["identities"] as? Bool == true && now["state"] as? String == "SignedIn" ? (try? await Ask.identities(profile.id).answer()) as? [[String: Any]] ?? [] : []
    }

    private func choose(_ i: Int) { run { try await Ask.chooseIdentity(profile.id, i).answer() } }

    private func run(_ work: @escaping () async throws -> Void) {
        (open, failure) = (false, "")
        Task {
            do { try await work(); Nori.shared.accountChanged(profile.id) } catch { failure = (error as? Ask.Failure)?.said(during: Say.failed) ?? Say.failed }
            await read()
        }
    }
}

/// One the account is or may act as: its picture, its name and what tells it apart, a check on the one it acts as.
private struct Identity: View {
    let name: String
    var detail: String?
    let picture: String
    var chosen = false, arrow = false
    let tap: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        Button(action: tap) {
            HStack(spacing: 12) {
                Cover(id: picture, side: 40, round: true)
                VStack(alignment: .leading, spacing: 0) {
                    Text(name).type(16).foregroundStyle(look.text)
                    if let detail, !detail.isEmpty { Text(detail).type(13).foregroundStyle(look.soft) }
                }
                .lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                if chosen { Glyph(Iconoir.check, 20).foregroundStyle(look.lit) }
                if arrow { Glyph(Iconoir.navArrowRight, 20).foregroundStyle(look.soft) }
            }
            .padding(.horizontal, Space.groupInset).padding(.vertical, 10).contentShape(Rectangle())
        }
        .buttonStyle(Pressed())
        .accessibilityAddTraits(chosen ? .isSelected : [])
        ._trait(RowInset.self, Space.groupInset + 52)
    }
}

/// Opens a page in the browser, or copies its address for another one.
private struct BrowserLinks: View {
    let url: String
    var filled = false
    @State private var copied = false
    @State private var failed = false

    var body: some View {
        VStack(spacing: 8) {
            Pill(title: Say.openInBrowser, glyph: Iconoir.shareIos, filled: filled, wide: true) {
                guard let to = URL(string: url) else { return failed = true }
                UIApplication.shared.open(to) { failed = !$0 }
            }
            Pill(title: copied ? L("Link copied") : L("Copy link"), glyph: Iconoir.copy, filled: false, wide: true) { UIPasteboard.general.string = url; copied = true }
            if failed { Text(L("Couldn’t open the browser. Copy the link to open it yourself.")).type(14).foregroundStyle(Color.wrong).multilineTextAlignment(.center) }
        }
    }
}

/// Signing in with what the provider's page shows, pasted: its steps, the guide, the box and Sign in.
private struct PasteSheet: View {
    let profile: Profile
    let ways: [[String: Any]]
    let guide: String
    @State private var pasted = ""
    @State private var busy = false
    @State private var failure = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let words = AccountWords(kind: profile.kind), steps = words.steps
        SheetPage(title: L("Paste cookies")) {
            VStack(alignment: .leading, spacing: 8) {
                VStack(alignment: .leading, spacing: 4) { ForEach(steps.indices, id: \.self) { Text("\($0 + 1). \(steps[$0])").type(15).foregroundStyle(look.soft) } }
                if let to = URL(string: guide), !guide.isEmpty { WordButton(title: L("Guide with screenshots")) { UIApplication.shared.open(to) }.padding(.leading, -12) }
                if let url = ways.first(where: { $0["way"] as? String == "page" })?["url"] as? String { BrowserLinks(url: url) }
                Field(hint: L("Copied request"), text: $pasted, secret: true, onSubmit: send)
                if !failure.isEmpty { Text(failure).type(14).foregroundStyle(Color.wrong) }
                Pill(title: busy ? Say.connecting : L("Sign in"), wide: true, action: send).disabled(busy || pasted.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty).padding(.vertical, 8)
            }
            .padding(.horizontal, Space.gutter)
        }
        .interactiveDismissDisabled(busy)
    }

    private func send() {
        guard !busy, !pasted.isEmpty else { return }
        (busy, failure) = (true, "")
        Task {
            do {
                let answer = try await Ask.signIn(profile.id, answer: pasted).answer()
                if let why = AccountWords(kind: profile.kind).failed(answer, .paste) { failure = why } else { Haptics.done(); dismiss(); Nori.shared.signedIn(profile.id, answer) }
            } catch { failure = (error as? Ask.Failure)?.said(during: Say.failed) ?? Say.failed }
            busy = false
        }
    }
}

/// The code step: the code large, its page opened in the browser or its address copied, and whether it waits, expired
/// or failed; a new code then.
struct CodeSheet: View {
    let ask: SignInAsk
    @State private var code: (code: String, url: String)?
    @State private var expired = false
    @State private var failure = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let words = AccountWords(kind: Profile.all().first { $0.id == ask.profile }?.kind ?? ""), renew = expired || !failure.isEmpty
        SheetPage(title: words.signIn) {
            VStack(spacing: 12) {
                Text(words.jellyfin ? L("In Jellyfin, open Quick Connect and enter this code.") : LF("Open the page in a browser where you’re signed in to %1$@, check the code, and allow nori.", words.name)).type(15).multilineTextAlignment(.center)
                if let code {
                    Text(code.code).type(28, .semibold, most: 40).tracking(4).textSelection(.enabled).foregroundStyle(renew ? look.soft : look.text)
                } else if failure.isEmpty {
                    LoadingDots()
                    Text(L("Getting a code…")).type(15).foregroundStyle(look.soft)
                }
                if !failure.isEmpty { Text(failure).type(15).foregroundStyle(Color.wrong).multilineTextAlignment(.center) } else if expired { Text(L("This code expired.")).type(15).foregroundStyle(look.soft) }
                if renew { Pill(title: L("Get a New Code"), glyph: Iconoir.refresh, wide: true, action: start) } else if let code {
                    BrowserLinks(url: code.url, filled: true)
                    Pill(title: L("Copy Code"), glyph: Iconoir.copy, filled: false, wide: true) { UIPasteboard.general.string = code.code; Nori.shared.say(L("Code copied")) }
                    HStack(spacing: 10) { LoadingDots(dot: 5); Text(L("Waiting for you to allow it…")).type(15).foregroundStyle(look.soft) }
                }
            }
            .foregroundStyle(look.text)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, Space.gutter)
        }
        .onAppear(perform: start)
        .onDisappear { Ask.signInCodeStop.go() }
        .onChange(of: Nori.shared.signInCode.count) { heard(words) }
    }

    private func start() {
        (code, expired, failure) = (nil, false, "")
        Task {
            do { try await Ask.signInCode(ask.profile).answer() } catch { failure = (error as? Ask.Failure)?.said(during: Say.failed) ?? Say.failed }
        }
    }

    private func heard(_ words: AccountWords) {
        let heard = Nori.shared.signInCode
        guard heard.profile == ask.profile else { return }
        switch heard.d["kind"] as? String {
        case "code": (code, expired, failure) = ((heard.d["code"] as? String ?? "", heard.d["url"] as? String ?? ""), false, "")
        case "expired": expired = true
        case "answer":
            if let why = words.failed(heard.d["result"], .code) { failure = why } else { Haptics.done(); dismiss(); Nori.shared.signedIn(ask.profile, heard.d["result"]) }
        default: break
        }
    }
}

/// A provider's own sign-in page, in a browser that forgets it: once its cookies say it is done, they go to
/// the library.
struct SignInPage: View {
    let ask: SignInAsk
    @State private var failure = ""
    @State private var finishing = false
    @State private var loading = true
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let look = Theme.shared.look, words = AccountWords(kind: Profile.all().first { $0.id == ask.profile }?.kind ?? "")
        VStack(spacing: 0) {
            ZStack {
                Text(words.name).type(16, .semibold).lineLimit(1).foregroundStyle(look.text).padding(.horizontal, 90)
                HStack { WordButton(title: Say.cancel) { dismiss() }; Spacer(); if loading, !finishing, failure.isEmpty { LoadingDots(dot: 5).padding(.trailing, Space.gutter) } }.padding(.leading, 4)
            }
            .frame(height: 52)
            Hairline()
            if finishing {
                VStack(spacing: 16) { LoadingDots(); Text(L("Signing in…")).type(15).foregroundStyle(look.soft) }.frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if !failure.isEmpty {
                VStack(spacing: 16) { Text(failure).type(16).foregroundStyle(look.text).multilineTextAlignment(.center); Pill(title: Say.tryAgain) { (failure, loading) = ("", true) } }
                    .padding(.horizontal, Space.gutter * 2).frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                Browser(url: ask.url, proxy: SignInPage.proxy(of: ask.profile), loading: { loading = $0 }) { address, cookies in await done(address, cookies, words) }.ignoresSafeArea(edges: .bottom)
            }
        }
        .wearing(look)
        .background(look.paper)
        .interactiveDismissDisabled(finishing)
    }

    /// The profile's SOCKS proxy, which its sign-in page goes through as its music does.
    private static func proxy(of profile: String) -> ProxyConfiguration? {
        let form = takenJSON(nori_ios_profile_form(dataDirectory.path, profile)) as? [String: Any] ?? [:]
        guard let typed = form["proxy"] as? String, !typed.isEmpty, let at = URLComponents(string: typed.contains("://") ? typed : "socks5://\(typed)"),
              let host = at.host, let port = NWEndpoint.Port(rawValue: UInt16(clamping: at.port ?? 1080)) else { return nil }
        var proxy = ProxyConfiguration(socksv5Proxy: .hostPort(host: .init(host), port: port))
        if let user = form["proxyUser"] as? String, !user.isEmpty { proxy.applyCredential(username: user, password: form["proxyPassword"] as? String ?? "") }
        return proxy
    }

    private func done(_ address: String, _ cookies: String, _ words: AccountWords) async -> Bool {
        guard !finishing, (try? await Ask.signInDone(ask.profile, address: address, cookies: cookies).answer()) as? Bool == true else { return false }
        finishing = true
        do {
            let answer = try await Ask.signIn(ask.profile, answer: cookies).answer()
            if let why = words.failed(answer, .page) { failure = why } else {
                Haptics.done()
                dismiss()
                Nori.shared.signedIn(ask.profile, answer)
            }
        } catch { failure = (error as? Ask.Failure)?.said(during: Say.failed) ?? Say.failed }
        finishing = false
        return true
    }
}

private struct Browser: UIViewRepresentable {
    let url: String
    let proxy: ProxyConfiguration?
    let loading: (Bool) -> Void
    let settled: (String, String) async -> Bool

    /// Hands on the cookies as a page finishes, and as they change: a page that never loads another signs in
    /// without one. A window the page opens (Google's, Apple's) covers it until it closes itself.
    final class Watch: NSObject, WKNavigationDelegate, WKUIDelegate, WKHTTPCookieStoreObserver {
        var settled: ((String, String) async -> Bool)?
        var loading: (Bool) -> Void = { _ in }
        weak var web: WKWebView?
        private var waiting: Task<Void, Never>?

        func webView(_: WKWebView, didStartProvisionalNavigation _: WKNavigation!) { loading(true) }
        func webView(_: WKWebView, didFinish _: WKNavigation!) { loading(false); look() }
        func webView(_: WKWebView, didFail _: WKNavigation!, withError _: Error) { loading(false) }
        func webView(_: WKWebView, didFailProvisionalNavigation _: WKNavigation!, withError _: Error) { loading(false) }
        func cookiesDidChange(in _: WKHTTPCookieStore) { look() }

        /// Web pages only: an app's own address opens nothing, but a sign-in may end there with its code.
        func webView(_: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
            guard let to = action.request.url, let scheme = to.scheme, !["https", "http", "about", "blob", "data"].contains(scheme) else { return .allow }
            _ = await settled?(to.absoluteString, "")
            return .cancel
        }

        /// Once for a burst of cookies.
        private func look() {
            waiting?.cancel()
            waiting = Task { @MainActor in
                try? await Task.sleep(for: .milliseconds(400))
                guard !Task.isCancelled, let web, let address = web.url, let host = address.host() else { return }
                let all = await web.configuration.websiteDataStore.httpCookieStore.allCookies()
                // The cookies a browser sends there: of this host, or of a domain above it.
                let mine = all.filter { let d = $0.domain.hasPrefix(".") ? String($0.domain.dropFirst()) : $0.domain; return host == d || host.hasSuffix("." + d) }
                _ = await settled?(address.absoluteString, mine.map { "\($0.name)=\($0.value)" }.joined(separator: "; "))
            }
        }

        func webView(_ web: WKWebView, createWebViewWith configuration: WKWebViewConfiguration, for _: WKNavigationAction, windowFeatures _: WKWindowFeatures) -> WKWebView? {
            let window = WKWebView(frame: web.bounds, configuration: configuration)
            window.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            window.uiDelegate = self
            window.navigationDelegate = self
            web.addSubview(window)
            return window
        }

        func webViewDidClose(_ window: WKWebView) {
            if window !== web { window.removeFromSuperview() }
            look()
        }
    }

    func makeCoordinator() -> Watch { Watch() }

    func makeUIView(context: Context) -> WKWebView {
        let c = WKWebViewConfiguration()
        c.websiteDataStore = .nonPersistent()
        if let proxy { c.websiteDataStore.proxyConfigurations = [proxy] }
        let web = WKWebView(frame: .zero, configuration: c), watch = context.coordinator
        (watch.settled, watch.web, watch.loading) = (settled, web, loading)
        web.navigationDelegate = watch
        web.uiDelegate = watch
        c.websiteDataStore.httpCookieStore.add(watch)
        if let u = URL(string: url) { web.load(URLRequest(url: u)) }
        return web
    }

    func updateUIView(_: WKWebView, context: Context) {}

    static func dismantleUIView(_ web: WKWebView, coordinator: Watch) {
        coordinator.settled = nil
        web.configuration.websiteDataStore.httpCookieStore.remove(coordinator)
    }
}
