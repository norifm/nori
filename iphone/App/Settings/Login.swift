import SwiftUI
import UniformTypeIdentifiers

/// The login form's fields, as the library names them.
struct LoginForm: Equatable {
    var texts: [String: String] = [:]
    var switches: [String: Bool] = [:]

    init(id: String, kind: String) { texts = ["id": id, "kind": kind] }

    init(_ d: [String: Any]) {
        for (k, v) in d {
            if let on = v as? Bool, ["legacyAuth", "selfSigned", "wifiOnly", "syncOff"].contains(k) { switches[k] = on } else if let t = v as? String { texts[k] = t }
        }
    }

    var input: Input {
        .object(texts.mapValues(Input.text).merging(switches.mapValues(Input.bool)) { text, _ in text })
    }

    subscript(_ key: String) -> String { get { texts[key] ?? "" } set { texts[key] = newValue } }
}

/// Adds a profile of `kind`, or saves over `editing`: the fields the core shows for it, checked by signing in.
/// What few profiles set folds under Advanced. A saved one has its circle on top and where its plays go at the end.
struct LoginPage: View {
    var kind: String
    var editing: String?
    var added: (() -> Void)?

    @State private var form: LoginForm
    @State private var advanced = false
    @State private var busy = false
    /// The sign-in on its way.
    @State private var sent: SignInSent?
    @State private var failure = ""
    @State private var headers = false
    @State private var proxy = false
    @State private var cert: URL?
    @State private var certPassword = ""
    @State private var certFailure = ""
    /// A synced profile's new address: every device's, or this one's alone.
    @State private var asked = false
    @State private var picking = false
    @State private var moving = false
    @State private var saved: Profile?
    @State private var sync = SyncState.read()
    /// What choosing its kind leads to: its form, or signing in or going on as a guest.
    @State private var step = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    init(kind: String, editing: String? = nil, added: (() -> Void)? = nil) {
        (self.kind, self.editing, self.added) = (kind, editing, added)
        let saved = editing.flatMap { takenValue(nori_ios_profile_form(dataDirectory.path, $0)) as? [String: Any] }
        var form = saved.map(LoginForm.init) ?? LoginForm(id: taken(nori_ios_new_id()) ?? "", kind: kind)
        form.switches["saved"] = editing != nil
        _form = State(initialValue: form)
        _step = State(initialValue: editing == nil ? LoginPage.step(kind) : "Form")
    }

    static func step(_ kind: String) -> String { (try? Ask(name: .firstStep, fields: ["kind": .text(kind)]).send().get()) as? String ?? "Form" }

    private var fields: [[String: Any]] { takenValue(nori_ios_form_fields(form.input.owned())) as? [[String: Any]] ?? [] }

    /// Whether the form has something to send. Everything but the name applies at once where there is no sign-in to check.
    private var saves: Bool { editing == nil || saved.map { !fields.isEmpty || form["name"].trimmingCharacters(in: .whitespaces) != $0.name } == true }

    var body: some View {
        let words = Sources.words(form["kind"]), all = fields, note = words.note.isEmpty && !Sources.builtIn(form["kind"]) ? words.about : words.note
        // An account's provider asks nothing but who signs in.
        let accounts = step == "Account"
        let folded = all.filter { $0["advanced"] as? Bool == true }
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                PushedTitle(text: editing == nil ? words.name : form["name"].isEmpty ? words.name : form["name"]) {
                    // A group's changes are kept as they are made: with no new name to save, there is nothing to cancel.
                    GlyphButton(glyph: Iconoir.xmark, label: saved?.isGroup == true && !saves ? Say.done : Say.cancel, size: 22, side: 48, action: leave)
                }
                if !note.isEmpty, editing == nil { Text(note).type(16).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.vertical, 4) }
                if let saved { head(saved) }
                ForEach(LoginPage.parts(accounts ? [] : all.filter { $0["advanced"] as? Bool != true }), id: \.0) { group, whats in
                    Group(title: Say.formGroup(group)) { ForEach(whats, id: \.self) { row($0) } }
                }
                if saved?.guest != true && saved?.isGroup != true {
                    Group {
                        GroupRow(title: Say.advanced, action: { withAnimation(Theme.shared.motion) { advanced.toggle() } }) {
                            Glyph(Iconoir.navArrowDown, 20).foregroundStyle(look.soft).rotationEffect(.degrees(advanced ? 180 : 0))
                        }
                    }
                    .padding(.top, 20)
                    if advanced {
                        VStack(alignment: .leading, spacing: 0) {
                            ForEach(LoginPage.parts(folded), id: \.0) { group, whats in
                                Group(title: Say.formGroup(group)) { ForEach(whats, id: \.self) { row($0) } }
                            }
                            Group { SwitchRow(title: L("Sync this profile"), on: form.switches["syncOff"] != true) { synced($0) } }.padding(.top, 12)
                        }
                        .transition(.opacity)
                    }
                }
                // A group's members scrobble on their own.
                if let saved, !saved.isGroup { ScrobblingPart(profile: saved) }
            }
            .padding(.bottom, 24)
        }
        .modifier(UnderClock())
        // What the form does stands at the foot; what scrolls fades out above it.
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if saves { VStack(alignment: .leading, spacing: 10) {
                if !failure.isEmpty { Text(failure).type(14).foregroundStyle(Color.wrong).padding(.horizontal, Space.groupInset) }
                if accounts {
                    Pill(title: busy ? Say.connecting : AccountWords(kind: form["kind"]).signIn, wide: true) { submit("signIn") }.disabled(busy || !ready)
                    Pill(title: L("Continue as guest"), filled: false, wide: true) { submit("guest") }.disabled(busy || !ready)
                } else { Pill(title: busy ? Say.connecting : editing == nil ? words.add : all.isEmpty ? L("Save name") : Say.save, wide: true) { submit() }.disabled(busy || !ready) }
            }
            .padding(.horizontal, 16).padding(.top, 8).padding(.bottom, 12)
            .background(alignment: .top) { LinearGradient(colors: [look.paper.opacity(0), look.paper], startPoint: .top, endPoint: .bottom).frame(height: 18).offset(y: -18) }
            .background(look.paper.ignoresSafeArea()) }
        }
        .scrollDismissesKeyboard(.interactively)
        .background(look.paper.ignoresSafeArea())
        .toolbar(.hidden, for: .navigationBar)
        // Swiped away, as by the cross.
        .onDisappear { sent?.cancel() }
        .onChange(of: Nori.shared.changes, initial: true) { read() }
        .sheet(isPresented: $moving) { if let saved { ProfileDestinations(profile: saved) } }
        .sheet(isPresented: $picking) { if let editing { ProfileIcons(profile: editing) } }
        .sheet(isPresented: $headers) { HeadersSheet(text: $form["headers"]) }
        .sheet(isPresented: $proxy) { ProxySheet(form: $form) }
        .alert(Say.clientCert, isPresented: Binding(get: { cert != nil }, set: { if !$0 { cert = nil } }), presenting: cert) { file in
            SecureField(L("Its password"), text: $certPassword)
            Button(Say.cancel, role: .cancel) {}
            Button(Say.save) { keepCert(file) }
        } message: { Text(certFailure.isEmpty ? $0.lastPathComponent : certFailure) }
        .alert(L("Use this address on all devices?"), isPresented: $asked) {
            Button(L("All devices")) { keep() }
            Button(L("This device only")) { keep(ownAddress: true) }
            Button(Say.cancel, role: .cancel) {}
        } message: { Text(L("Otherwise they keep their own.")) }
        .onAppear { advanced = editing != nil && fields.contains { f in f["advanced"] as? Bool == true && (f["what"] as? String).map { !form[$0].isEmpty || form.switches[$0] == true } ?? false } }
    }

    private func read() {
        guard let editing else { return }
        let was = saved
        (saved, sync) = (Profile.all().first { $0.id == editing }, SyncState.read())
        // A group goes with its last member.
        if was != nil, saved == nil { dismiss() }
    }

    /// A saved profile's circle, a tap picking what it shows; then a group's own switch, or a provider's account.
    @ViewBuilder private func head(_ p: Profile) -> some View {
        Button { picking = true } label: {
            VStack(spacing: 4) {
                ProfileMark(profile: p, side: 88)
                Text(L("Edit picture")).type(14, .semibold).foregroundStyle(look.text).frame(minHeight: 40)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(Pressed())
        .frame(maxWidth: .infinity)
        .padding(.top, 12)
        if fields.isEmpty { Group { row("name") } }
        if p.pairs {
            Group { GroupRow(L("Use with a library"), arrow: true) { Nori.shared.pairing = p } }.padding(.top, 8)
        } else if p.moves {
            Group { GroupRow(Say.moveToGroup, arrow: true) { moving = true } }.padding(.top, 8)
        }
        if p.isGroup {
            Group {
                SwitchRow(title: L("Show source badges"), detail: L("Mark covers with the profile each song comes from."), on: !p.hidesSources) {
                    nori_ios_sources_shown(dataDirectory.path, p.id, $0)
                    Nori.shared.profilesChanged()
                }
            }
            .padding(.top, 8)
        } else if !["subsonic", "local"].contains(p.kind) {
            AccountPart(profile: p)
        }
    }

    /// The profile synced with the paired devices, or not: they may keep it, or drop it too. A new one is told as it is added.
    private func synced(_ on: Bool) {
        guard let p = saved else { return form.switches["syncOff"] = !on }
        let dir = dataDirectory.path, id = p.id
        let set = { (on: Int32, elsewhere: Int32) in form.switches["syncOff"] = on == 0; nori_ios_profile_sync(dir, id, on, elsewhere); Nori.shared.profilesChanged() }
        if on { return set(1, 0) }
        // Only what other devices have too asks about them.
        guard sync.paired, sync.synced.contains(p.id) else { return set(0, 0) }
        Nori.shared.question = Question(title: Say.syncProfileOffTitle(p.called), text: L("Keep it on your other devices?"), yes: L("Remove there"), no: L("Keep there"), destructive: true, declined: { set(0, 0) }) { set(0, 1) }
    }

    private static func parts(_ fields: [[String: Any]]) -> [(String, [String])] {
        var out: [(String, [String])] = []
        for f in fields {
            guard let what = f["what"] as? String else { continue }
            let group = f["group"] as? String ?? ""
            if out.last?.0 == group { out[out.count - 1].1.append(what) } else { out.append((group, [what])) }
        }
        return out
    }

    /// Whether there is enough to sign in with.
    private var ready: Bool {
        let asks = Set(fields.compactMap { $0["what"] as? String })
        return (!asks.contains("url") || !form["url"].trimmingCharacters(in: .whitespaces).isEmpty) && (!asks.contains("user") || !form["user"].isEmpty || !form["key"].isEmpty || (form["kind"] == "jellyfin" && form["password"].isEmpty))
    }

    @ViewBuilder private func row(_ what: String) -> some View {
        switch what {
        case "url":
            let schemes = (try? Ask.urlSchemes(form[what]).send().get()) as? [String] ?? []
            VStack(alignment: .leading, spacing: 0) {
                typed(L("Server URL"), "", what, L("https://music.example.com"))
                if !schemes.isEmpty { HStack(spacing: 8) { ForEach(schemes, id: \.self) { s in Chip(title: s, on: false) { form[what] = s + form[what] } } }.padding(.horizontal, 4).padding(.bottom, 6) }
            }
            .animation(Theme.shared.motion, value: schemes)
        case "user": typed(Say.user, "", what, "")
        case "password": typed(Say.password, "", what, "")
        case "jamUser": typed(L("Jam guest username"), L("Use a separate, restricted account. Requires HTTPS. Anyone admitted to a Jam can reuse its access after leaving. Revoke the guest account on your server to end access."), what, "")
        case "jamPassword": typed(L("Jam guest password"), "", what, "")
        case "name": typed(L("Name (optional)"), "", what, "")
        case "alt": typed(L("Second address"), L("Used when the first one doesn’t respond."), what, L("https://music.example.com"))
        case "key": typed(Say.apiKey, L("Replaces user and password. OpenSubsonic servers only."), what, "")
        case "headers": GroupRow(Say.extraHeaders, value: Say.headers(form["headers"].split(separator: "\n").count), arrow: true) { headers = true }
        case "legacyAuth": toggle(L("Legacy authentication"), Say.legacyAuthHint, what)
        case "selfSigned": toggle(L("Self-signed certificate"), Say.selfSignedHint, what)
        case "wifiOnly": toggle(L("Wi-Fi only"), L("Not over mobile data."), what)
        case "clientCert":
            GroupRow(Say.clientCert, value: form["clientCert"].isEmpty ? Say.none : L("Imported"), arrow: true) {
                if form["clientCert"].isEmpty { return pickCert() }
                Nori.shared.question = Question(title: Say.clientCert, yes: L("Remove certificate"), no: Say.cancel, destructive: true) { form["clientCert"] = ""; form["clientCertPassword"] = "" }
            }
        case "proxy": GroupRow(Say.proxy, value: form["proxy"].isEmpty ? Say.proxyNone : form["proxy"], arrow: true) { proxy = true }
        default: EmptyView()
        }
    }

    private func typed(_ title: String, _ detail: String, _ what: String, _ hint: String) -> some View {
        GroupField(title: title, text: $form[what], hint: hint, detail: detail, keyboard: what == "alt" || what == "url" ? .URL : .default, capitals: what == "name" ? .words : .never,
                   secret: what == "password" || what == "jamPassword", content: what == "user" ? .username : what == "password" ? .password : nil, submit: .next)
    }

    private func toggle(_ title: String, _ detail: String, _ what: String) -> some View {
        SwitchRow(title: title, detail: detail, on: form.switches[what] ?? false) { form.switches[what] = $0 }
    }

    private func pickCert() {
        FilePicker.pick([UTType("com.rsa.pkcs-12") ?? .data, .data]) { (certPassword, certFailure) = ("", ""); cert = $0 }
    }

    private func keepCert(_ file: URL) {
        var error: Int32 = 0
        if let name = taken(nori_ios_import_cert(dataDirectory.path, form["id"], file.path, certPassword, &error)) {
            form["clientCert"] = name
            form["clientCertPassword"] = certPassword
        } else {
            certFailure = Say.certError(error)
            DispatchQueue.main.async { cert = file }
        }
    }

    private func submit(_ as_: String = "remind") {
        guard !busy, ready else { return }
        UIApplication.shared.window?.endEditing(true)
        if let editing, fields.isEmpty {
            nori_ios_rename_server(dataDirectory.path, editing, form["name"])
            Nori.shared.profilesChanged()
            dismiss()
            return
        }
        guard editing == nil || nori_ios_address_asked(form.input.owned()) == 0 else { return asked = true }
        keep(as_)
    }

    /// Takes back a sign-in on its way. One saved already goes on where its answer, due any moment, leads.
    private func leave() { if sent?.cancel() ?? true { dismiss() } }

    /// Has the core check the form and keep its profile.
    private func keep(_ as_: String = "remind", ownAddress: Bool = false) {
        (busy, failure) = (true, "")
        var whole = form
        if ownAddress { whole.switches["ownAddress"] = true }
        sent = LoginPage.send(whole, as: editing == nil ? as_ : nil) { why in
            (busy, sent) = (false, nil)
            guard why == nil else { return failure = why ?? "" }
            if let added { added() } else { dismiss() }
        }
    }

    /// Has the core check `form` and keep its profile, one just added as `added`; then why not, or nil. Empty when it
    /// was taken back, with nothing kept.
    static func send(_ form: LoginForm, as added: String?, _ done: @escaping (String?) -> Void) -> SignInSent {
        let dir = dataDirectory.path, sent = SignInSent()
        off({ () -> (Int32, String?) in
            var detail: UnsafeMutablePointer<CChar>?
            let code = nori_ios_login(dir, form.input.owned(), sent.p, &detail)
            return (code, taken(detail))
        }) { code, detail in
            guard code != NORI_LOGIN_CANCELLED else { return done("") }
            guard code == NORI_LOGIN_OK || code == NORI_LOGIN_KEPT else { return done(Say.failure(code, detail)) }
            Haptics.done()
            if code == NORI_LOGIN_OK {
                let nori = Nori.shared
                nori.addedAs = added
                nori.reopen {
                    if added != nil, !nori.asksSetup, !nori.signingIn { nori.offerLatePairing() }
                }
            } else {
                Nori.shared.profilesChanged()
                if added != nil { Nori.shared.offerPairing(form["id"]) }
            }
            done(nil)
        }
        return sent
    }
}

/// A sign-in sent, freed once neither its page nor its thread holds it.
final class SignInSent: @unchecked Sendable {
    let p = nori_ios_login_new()
    deinit { nori_ios_login_free(p) }
    /// Whether nothing of it is kept: false once its profile was saved.
    @discardableResult func cancel() -> Bool { nori_ios_login_cancel(p) != 0 }
}

private struct HeadersSheet: View {
    @Binding var text: String
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look
    @State private var typed = ""
    var body: some View {
        SheetPage(title: Say.extraHeaders, detail: L("One per line, as Name: value.")) {
            TextField("", text: $typed, prompt: Text(L("Name: value")).foregroundStyle(look.rest), axis: .vertical).lineLimit(4...8).type(16)
                .textInputAutocapitalization(.never).autocorrectionDisabled().padding(14)
                .background(look.raised, in: RoundedRectangle(cornerRadius: Radius.card)).padding(.horizontal, Space.gutter)
            Pill(title: Say.save, wide: true) { text = typed.split(separator: "\n").filter { !$0.trimmingCharacters(in: .whitespaces).isEmpty }.joined(separator: "\n"); dismiss() }.padding(.horizontal, Space.gutter)
        }
        .onAppear { typed = text }
    }
}

private struct ProxySheet: View {
    @Binding var form: LoginForm
    @Environment(\.dismiss) private var dismiss
    @State private var address = ""
    @State private var user = ""
    @State private var password = ""
    @State private var failure = ""

    var body: some View {
        SheetPage(title: Say.proxy) {
            Group {
                GroupField(title: L("SOCKS5 address (host:port)"), text: $address, keyboard: .URL, submit: .next)
                GroupField(title: Say.user, text: $user, submit: .next)
                GroupField(title: Say.password, text: $password, secret: true, done: save)
            }
            VStack(spacing: 12) {
                if !failure.isEmpty { Text(failure).type(14).foregroundStyle(Color.wrong) }
                Pill(title: Say.save, wide: true, action: save)
                if !form["proxy"].isEmpty { Pill(title: L("Remove proxy"), filled: false, wide: true) { (address, user, password) = ("", "", ""); save() } }
            }
            .padding(.horizontal, Space.gutter).padding(.top, 14)
        }
        .onAppear { (address, user, password) = (form["proxy"], form["proxyUser"], form["proxyPassword"]) }
    }

    private func save() {
        var error: Int32 = 0
        guard let shown = taken(nori_ios_proxy(address, user, password, &error)) else { return failure = Say.proxyError(error) }
        (form["proxy"], form["proxyUser"], form["proxyPassword"]) = (shown, shown.isEmpty ? "" : user, shown.isEmpty ? "" : password)
        dismiss()
    }
}

/// What a new profile plays from: nori's own kinds and the plugins', then, quieter, services a repo offers, whose
/// install sheet a tap opens; and a group, made of saved profiles.
struct ProvidersPage: View {
    @State private var offers: [[String: Any]] = []
    @State private var preview: Preview?
    @State private var fetching = false
    @State private var naming = false
    /// Being added at once: its kind asks nothing.
    @State private var adding = ""
    @State private var sent: SignInSent?
    @State private var off = false
    @State private var installed: [Plugin] = []
    @Environment(\.push) private var push
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        let _ = Nori.shared.changes.plugins, kinds = Sources.kinds
        let more = offers.filter { ($0["points"] as? [String] ?? []).contains("provider") && !kinds.contains($0["id"] as? String ?? "") }
        SettingsScroll {
            PushedTitle(text: L("Choose a provider")) { GlyphButton(glyph: Iconoir.plus, label: L("Get plugins")) { push(.getPlugins) } }
            Group {
                ForEach(kinds, id: \.self) { k in
                    let words = Sources.words(k)
                    line(id: Sources.builtIn(k) ? "" : k, glyph: Sources.glyph(k), words.name, Sources.builtIn(k) ? words.about : "") { choose(k) } end: { if adding == k { LoadingDots(dot: 5) } }
                }
                ForEach(more.indices, id: \.self) { i in
                    let o = more[i]
                    line(id: o["id"] as? String ?? "", glyph: Iconoir.musicNote, o["name"] as? String ?? "", "") {
                        let id = o["id"] as? String ?? ""
                        // With every plugin off none could run: it leads to the switch.
                        if off { return push(.plugins) }
                        if installed.contains(where: { $0.id == id }) {
                            Task { _ = try? await Ask.pluginTurn(id, true).answer(); choose(id) }
                            return
                        }
                        guard !fetching else { return }
                        fetching = true
                        Task { preview = await Preview.of(o); fetching = false }
                    } end: { EmptyView() }
                    .opacity(0.5)
                }
            }
            .padding(.top, 12)
            Group { line(id: "", glyph: Iconoir.community, Say.newGroup, L("Several profiles as one library")) { naming = true } end: { EmptyView() } }.padding(.top, 20)
        }
        .onDisappear { sent?.cancel() }
        .task { offers = ((try? await Ask(name: .pluginOffers).answer()) as? [String: Any])?["offers"] as? [[String: Any]] ?? [] }
        .task(id: Nori.shared.changes.plugins) { (installed, off) = await Plugin.read() }
        .sheet(item: $preview) { p in InstallSheet(preview: p) { choose(p.card.id) } }
        .sheet(isPresented: $naming) { NewGroup { dismiss() } }
    }

    /// What asks nothing is added at once, its page showing only why not; anything else opens its page. The files here say
    /// on theirs how they come.
    private func choose(_ kind: String) {
        guard kind != "local", LoginPage.step(kind) == "AddNow" else { return push(.addProfile(kind)) }
        guard adding.isEmpty else { return }
        adding = kind
        sent = LoginPage.send(LoginForm(id: taken(nori_ios_new_id()) ?? "", kind: kind), as: "remind") { why in
            (adding, sent) = ("", nil)
            if why == "" { return }
            if let why { Nori.shared.say(why); push(.addProfile(kind)) } else { dismiss() }
        }
    }

    private func line(id: String, glyph: [GlyphPart], _ name: String, _ about: String, _ open: @escaping () -> Void, @ViewBuilder end: () -> some View) -> some View {
        let end = end()
        return Button(action: open) {
            HStack(spacing: 12) {
                PluginMark(id: id, name: name, glyph: id.isEmpty ? glyph : nil)
                VStack(alignment: .leading, spacing: 0) {
                    Text(name).type(16).foregroundStyle(look.text)
                    if !about.isEmpty { Text(about).type(13).foregroundStyle(look.soft).multilineTextAlignment(.leading) }
                }
                Spacer(minLength: 0)
                end
            }
            .padding(.horizontal, Space.groupInset).padding(.vertical, 12).contentShape(Rectangle())
        }
        .buttonStyle(Pressed())
        ._trait(RowInset.self, Space.groupInset + 56)
    }
}

/// A new group: its name, what a group is, and Create at the foot.
private struct NewGroup: View {
    let made: () -> Void
    @State private var name = ""
    @Environment(\.dismiss) private var dismiss
    @Environment(\.look) private var look

    var body: some View {
        SheetPage(title: Say.newGroup) {
            Group { GroupField(title: Say.name, text: $name, hint: L("Everything"), capitals: .words, done: create) }
            Text(L("Open the group to add profiles, or drag them onto it in Settings.")).type(13).foregroundStyle(look.soft).padding(.horizontal, Space.gutter).padding(.top, 10)
            Pill(title: L("Create group"), wide: true, action: create).disabled(typed.isEmpty).padding(.horizontal, 16).padding(.top, 14)
        }
    }

    private var typed: String { name.trimmingCharacters(in: .whitespaces) }

    private func create() {
        guard !typed.isEmpty else { return }
        _ = taken(nori_ios_new_group(dataDirectory.path, typed))
        Nori.shared.profilesChanged()
        dismiss()
        made()
    }
}
