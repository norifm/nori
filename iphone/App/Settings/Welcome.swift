import SwiftUI

/// The first run: where the music is, as many sources as one plays from picked, then each one's form: one picked
/// on its own page, several in a list. The core's `WelcomeFlow` keeps the picks.
struct Welcome: View {
    /// The link of the pairing asked for, empty for this device's own code.
    @State private var pairing = ""
    @State private var flow = Flow()
    @State private var path: [Step] = []
    @State private var offers: [[String: Any]] = []
    @State private var restoring = false
    @State private var preview: Preview?
    @State private var fetching = ""
    @State private var state = Flow.State()
    @State private var needsLibrary: Profile?
    @Environment(\.look) private var look

    private enum Step: Hashable { case form(String), signIns, pair }

    /// The flow's handle, freed with the page.
    final class Flow {
        struct State { var picked: [String] = [], added: [String] = [], one: String? }
        let p = nori_ios_welcome_new()
        deinit { nori_ios_welcome_free(p) }
        @discardableResult func on(_ event: Int32, _ kind: String = "") -> Int32 { nori_ios_welcome_on(p, event, kind) }
        var state: State {
            let d = takenJSON(nori_ios_welcome(p)) as? [String: Any] ?? [:]
            return State(picked: d["picked"] as? [String] ?? [], added: d["added"] as? [String] ?? [], one: d["one"] as? String)
        }
    }

    var body: some View {
        let _ = Nori.shared.changes.plugins
        NavigationStack(path: $path) {
            sources.toolbar(.hidden, for: .navigationBar).background(StackSeat(depth: path.count, held: path.last == .signIns && !state.added.isEmpty)).navigationDestination(for: Step.self) { step in
                switch step {
                case .form(let kind): LoginPage(kind: kind) { added(kind) }
                case .signIns: signIns.toolbar(.hidden, for: .navigationBar)
                case .pair: PairPage(link: pairing)
                }
            }
        }
        .wearing(look)
        .backupRestore(isPresented: $restoring)
        .sheet(item: $preview) { InstallSheet(preview: $0) }
        .onAppear { if !Nori.shared.signingIn { flow.on(NORI_WELCOME_BACK) }; state = flow.state }
        .task { offers = ((try? await Ask.pluginOffers.answer()) as? [String: Any])?["offers"] as? [[String: Any]] ?? [] }
        .onChange(of: path) { if path.isEmpty, state.added.isEmpty { flow.on(NORI_WELCOME_BACK); state = flow.state } }
        // A plugin picked and installed is a source like the others, picked already.
        .onChange(of: Nori.shared.changes.plugins) { if !fetching.isEmpty, Sources.kinds.contains(fetching) { flow.on(NORI_WELCOME_TOGGLED, fetching); fetching = ""; state = flow.state } }
        // A pairing link opened from outside brings its code.
        .onChange(of: Nori.shared.wanted, initial: true) { _, route in
            guard case .pair(let link) = route else { return }
            (Nori.shared.wanted, pairing) = (nil, link)
            path.append(.pair)
        }
    }

    /// Where the music is: nori's own and the plugins' sources, and those a repo offers, on an equal footing.
    private var sources: some View {
        let kinds = Sources.kinds.filter { $0 != needsLibrary?.kind }
        let more = offers.filter { ($0["points"] as? [String] ?? []).contains("provider") && !Sources.kinds.contains($0["id"] as? String ?? "") }
        return ActionPage {
            head(needsLibrary.map { LF("%@ needs a library", $0.called) } ?? Say.welcomeTitle)
            Group(title: Say.welcomeWhere) {
                ForEach(kinds, id: \.self) { k in
                    let on = state.picked.contains(k)
                    SourceLine(id: k, open: { flow.on(NORI_WELCOME_TOGGLED, k); state = flow.state }) { PickMark(on: on) }.accessibilityAddTraits(on ? .isSelected : [])
                }
                ForEach(more.indices, id: \.self) { i in
                    let id = more[i]["id"] as? String ?? ""
                    SourceLine(id: id, name: more[i]["name"] as? String, open: { fetching = id; Task { preview = await Preview.of(more[i]) } }) { PickMark(on: false) }
                }
            }
            VStack(alignment: .leading, spacing: 10) {
                Button(SettingWords.restore) { restoring = true }.frame(minHeight: 44)
                Button(Say.syncPair) { pairing = ""; path.append(.pair) }.frame(minHeight: 44)
            }
            .type(14, .semibold, most: 21).foregroundStyle(look.text).buttonStyle(Pressed()).padding(.horizontal, Space.gutter).padding(.top, 10)
        } foot: {
            Pill(title: Say.continueLabel, wide: true) {
                flow.on(NORI_WELCOME_CONTINUE)
                state = flow.state
                if let kind = state.one { path.append(.form(kind)) } else if !state.picked.isEmpty { path.append(.signIns) }
            }
            .disabled(state.picked.isEmpty)
        }
    }

    /// Several sources picked: each with Connect, or a check once its profile is in; Continue once one is.
    private var signIns: some View {
        ActionPage {
            head(L("Sign in"))
            Group {
                ForEach(state.picked, id: \.self) { k in
                    let done = state.added.contains(k)
                    SourceLine(id: k, open: { if !done { path.append(.form(k)) } }) {
                        if done { Glyph(Iconoir.check, 20).foregroundStyle(look.lit) } else { Text(L("Connect")).type(14, .semibold, most: 21).foregroundStyle(look.text) }
                    }
                }
            }
        } foot: {
            Pill(title: Say.continueLabel, wide: true) { finish(flow.on(NORI_WELCOME_CONTINUE)) }.disabled(state.added.isEmpty)
        }
        .navigationBarBackButtonHidden(!state.added.isEmpty)
    }

    private func head(_ words: String) -> some View {
        Text(words).type(38, .bold, .title, most: 58).tracking(-0.3).foregroundStyle(look.text).padding(.horizontal, Space.gutter).padding(.top, 72).padding(.bottom, 10).accessibilityAddTraits(.isHeader)
    }

    private func added(_ kind: String) {
        // Several picked: the list stands over the app, which the first profile opens.
        if state.picked.count > 1 { Nori.shared.signingIn = true }
        let next = flow.on(NORI_WELCOME_ADDED, kind)
        state = flow.state
        if next == NORI_WELCOME_QUESTIONS || state.picked.count < 2 { return finish(NORI_WELCOME_QUESTIONS) }
        path = [.signIns]
    }

    private func finish(_ next: Int32) {
        guard next == NORI_WELCOME_QUESTIONS else { return }
        // A playback provider has no library to open. Stay on the source picker until one is added.
        if let id = Nori.shared.pairLater, PairSheet.targets(id).isEmpty,
           let provider = Profile.all().first(where: { $0.id == id && $0.pairs }) {
            needsLibrary = provider
            flow = Flow()
            state = Flow.State()
            path = []
            return
        }
        Nori.shared.asksSetup = true
        Nori.shared.signingIn = false
    }
}

/// A page whose one action stands at the foot; what scrolls fades out above it.
private struct ActionPage<Content: View, Foot: View>: View {
    @ViewBuilder let content: Content
    @ViewBuilder let foot: Foot
    @Environment(\.look) private var look

    var body: some View {
        ScrollView { VStack(alignment: .leading, spacing: 0) { content }.frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 24) }
            .scrollBounceBehavior(.basedOnSize)
            .modifier(UnderClock())
            .safeAreaInset(edge: .bottom, spacing: 0) {
                VStack(spacing: 8) { foot }
                    .padding(.horizontal, 16).padding(.top, 8).padding(.bottom, 12)
                    .background(alignment: .top) { LinearGradient(colors: [look.paper.opacity(0), look.paper], startPoint: .top, endPoint: .bottom).frame(height: 18).offset(y: -18) }
                    .background(look.paper.ignoresSafeArea())
            }
            .background(look.paper.ignoresSafeArea())
    }
}

/// One source of music as a row: its mark, its name and what it is.
private struct SourceLine<End: View>: View {
    let id: String
    var name: String?
    let open: () -> Void
    @ViewBuilder let end: End
    @Environment(\.look) private var look

    var body: some View {
        let own = Sources.builtIn(id), words = Sources.words(id)
        Button(action: open) {
            HStack(spacing: 12) {
                PluginMark(id: own ? "" : id, name: name ?? words.name, glyph: own ? Sources.glyph(id) : nil)
                VStack(alignment: .leading, spacing: 0) {
                    Text(name ?? words.name).type(16).foregroundStyle(look.text)
                    if own { Text(words.about).type(13).foregroundStyle(look.soft).multilineTextAlignment(.leading) }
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

struct PickMark: View {
    let on: Bool
    @Environment(\.look) private var look
    var body: some View {
        ZStack {
            if on { Circle().fill(look.lit); Glyph(Iconoir.check, 15).foregroundStyle(look.paper) } else { Circle().strokeBorder(look.text.opacity(0.3), lineWidth: 1.5) }
        }
        .frame(width: 24, height: 24)
        .accessibilityHidden(true)
    }
}

/// The first run's questions (`nori_ios_setup`), one to a page. An answer sets what it stands for at once.
struct SetupPages: View {
    private struct Step { let name: String; let answers: [String]; let settings: [String] }
    @State private var steps: [Step] = []
    @State private var at = 0
    @State private var answers: [Int: Int] = [:]
    @State private var pairing = false
    @State private var draft = ServerDraft()
    @State private var way: CGFloat = 1
    /// Across the picture as an answer is picked.
    @State private var playhead: CGFloat = 0
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let look = Theme.shared.look
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                HStack { if at > 0 { GlyphButton(glyph: Iconoir.navArrowLeft, label: Say.setupBack) { move(-1) } }; Spacer(minLength: 0) }.frame(width: 96)
                HStack(spacing: 6) { ForEach(steps.indices, id: \.self) { Capsule().fill($0 == at ? look.lit : look.text.opacity(0.22)).frame(width: $0 == at ? 18 : 6, height: 6) } }.frame(maxWidth: .infinity).accessibilityHidden(true)
                HStack { Spacer(minLength: 0); if !["Look", "Pair"].contains(steps[safe: at]?.name ?? "") { Button(Say.setupSkip) { move(1) }.type(14, .semibold, most: 21).foregroundStyle(look.text).buttonStyle(Pressed()).padding(.horizontal, 12).frame(minHeight: 44) } }.frame(width: 96)
            }
            .frame(height: 52).padding(.horizontal, 4)
            if let step = steps[safe: at] {
                ActionPage {
                    Text(Say.phoneSetupStep(step.name)).type(31, .bold, .title, most: 48).tracking(-0.3).foregroundStyle(look.text).padding(.horizontal, Space.gutter).padding(.top, 20).padding(.bottom, 22).accessibilityAddTraits(.isHeader)
                    page(step)
                } foot: {
                    if step.name == "Pair" {
                        Pill(title: Say.syncPair, glyph: Iconoir.plus, wide: true) { if draft.keep() { pairing = true } }.disabled(!SyncState.read().on)
                        Button(Say.setupStart) { move(1) }.type(14, .semibold, most: 21).foregroundStyle(look.text).buttonStyle(Pressed()).frame(minHeight: 44)
                    } else { Pill(title: at >= steps.count - 1 ? Say.setupStart : Say.continueLabel, wide: true) { move(1) }.disabled(!step.answers.isEmpty && answers[at] == nil) }
                }
                .id(at)
                .transition(Theme.shared.moves ? .asymmetric(insertion: .opacity.combined(with: .offset(x: 80 * way)), removal: .opacity.combined(with: .offset(x: -80 * way))) : .opacity)
            }
        }
        .background(look.paper.ignoresSafeArea())
        .wearing(look)
        .sheet(isPresented: $pairing) { NavigationStack { PairPage(link: "") } }
        .onAppear {
            steps = (takenJSON(nori_ios_setup()) as? [[String: Any]] ?? []).map { Step(name: $0["step"] as? String ?? "", answers: $0["answers"] as? [String] ?? [], settings: $0["settings"] as? [String] ?? []) }
            if steps.isEmpty { dismiss() }
        }
    }

    private func move(_ way: Int) {
        guard at + way < steps.count else { return dismiss() }
        self.way = CGFloat(way)
        // Its page takes the way it goes before it is drawn leaving.
        DispatchQueue.main.async { withAnimation(Theme.shared.motion) { at = max(0, at + way) } }
    }

    private func play() {
        guard Theme.shared.moves else { return }
        var still = Transaction()
        still.disablesAnimations = true
        withTransaction(still) { playhead = 0.001 }
        withAnimation(.linear(duration: 0.9)) { playhead = 1 } completion: { withTransaction(still) { playhead = 0 } }
    }

    @ViewBuilder private func page(_ step: Step) -> some View {
        if !step.answers.isEmpty {
            let chosen = answers[at].map { step.answers[$0] }
            SwiftUI.Group { if step.name == "Listening" { MixPreview(answer: chosen, playhead: playhead) } else { WavePreview(answer: chosen, playhead: playhead) } }
                .frame(maxWidth: .infinity)
                .background(Theme.shared.look.raised, in: RoundedRectangle(cornerRadius: Radius.tile, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: Radius.tile, style: .continuous).strokeBorder(Theme.shared.look.line, lineWidth: 0.5))
                .padding(.horizontal, 16).padding(.bottom, 6)
            Group {
                ForEach(step.answers.indices, id: \.self) { i in
                    let words = Say.phoneSetupAnswer(step.answers[i])
                    GroupRow(title: words.name, detail: words.line, action: {
                        nori_ios_setup_answer(UInt32(at), UInt32(i))
                        withAnimation(Theme.shared.motion) { answers[at] = i }
                        Haptics.tap()
                        play()
                    }) { if answers[at] == i { Glyph(Iconoir.check, 20).foregroundStyle(Theme.shared.look.lit).padding(.leading, 8) } }
                        .frame(minHeight: 64)
                        .accessibilityAddTraits(answers[at] == i ? .isSelected : [])
                }
            }
        } else if !step.settings.isEmpty {
            Group(title: L("Online services")) {
                ForEach(step.settings, id: \.self) { name in
                    let _ = Nori.shared.changes.settings
                    SwitchRow(title: SettingWords.title(name), detail: SettingWords.detail(name), on: Setting.value(name) == "true") { Setting.set(name, $0 ? "true" : "false") }
                }
            }
        } else if step.name == "Look" { LookControls(language: false) } else if step.name == "Pair" { let _ = Nori.shared.changes; SyncServer(state: SyncState.read(), draft: draft) }
    }
}

/// The covers played as the answer picked plays songs: apart, blended, or drawn close and blended longer over a beat.
private struct MixPreview: View {
    let answer: String?
    let playhead: CGFloat
    @State private var covers: [Int: UIImage] = [:]
    @State private var width: CGFloat = 300
    @Environment(\.look) private var look

    var body: some View {
        let count = Int(nori_ios_setup_covers()), (step, fade): (CGFloat, CGFloat) = answer == "AutoMix" ? (0.72, 0.28) : answer == "AutoMixDj" ? (0.5, 0.5) : (1.12, 0)
        let gaps = CGFloat(max(1, count) - 1), side = width / (1 + 1.12 * gaps), span = side * (1 + step * gaps), left = (width - span) / 2
        ZStack(alignment: .topLeading) {
            Color.clear.onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
            ForEach(0..<count, id: \.self) { i in
                ZStack { look.veil(0.1); if let image = covers[i] { Image(uiImage: image).resizable() } }
                    .frame(width: side, height: side)
                    .clipShape(RoundedRectangle(cornerRadius: Radius.cover, style: .continuous))
                    .mask(LinearGradient(stops: [.init(color: .black.opacity(i == 0 || fade == 0 ? 1 : 0), location: 0), .init(color: .black, location: i == 0 ? 0 : max(0.001, fade))], startPoint: .leading, endPoint: .trailing))
                    .offset(x: left + CGFloat(i) * step * side)
            }
            HStack(spacing: 0) { ForEach(0..<17, id: \.self) { i in Rectangle().fill(look.text.opacity(0.32)).frame(width: 1.5, height: 8); if i < 16 { Spacer(minLength: 0) } } }
                .frame(width: span).offset(x: left, y: side + 12).opacity(answer == "AutoMixDj" ? 1 : 0)
            Rectangle().fill(look.lit).frame(width: 2, height: side + 12).offset(x: left + span * playhead - 1, y: -6).opacity(playhead > 0 ? 1 : 0)
        }
        .frame(height: side + 24)
        .padding(.top, 22).padding(.bottom, 14).padding(.horizontal, 18)
        .accessibilityHidden(true)
        .onAppear { for i in 0..<count { Covers.setup(i, px: 256) { covers[i] = $0 } } }
    }
}

/// The quality picked as a waveform, in fewer and coarser steps the more it saves.
private struct WavePreview: View {
    let answer: String?
    let playhead: CGFloat
    @Environment(\.look) private var look

    var body: some View {
        let (n, steps, share): (Int, Double, CGFloat) = answer == "SaveData" ? (18, 4, 0.62) : answer == "High" ? (32, 8, 0.56) : (56, 0, 0.5)
        GeometryReader { g in
            let span = g.size.width - 44
            Canvas { c, size in
                let slot = span / CGFloat(n), thick = slot * share
                for i in 0..<n {
                    let t = Double(i) * 22 / Double(n), v = 0.25 + 0.75 * abs(sin(t * 0.55) * cos(t * 0.21 + 0.4)), level = steps > 0 ? min(1, (v * steps).rounded(.up) / steps) : v, tall = size.height * 0.62 * level
                    c.fill(Path(roundedRect: CGRect(x: 22 + slot * CGFloat(i) + (slot - thick) / 2, y: (size.height - tall) / 2, width: thick, height: tall), cornerRadius: thick / 2), with: .color(look.text.opacity(0.78)))
                }
            }
            .id(answer ?? "").transition(.opacity)
            Rectangle().fill(look.lit).frame(width: 2, height: g.size.height * 0.76).offset(x: 22 + span * playhead - 1, y: g.size.height * 0.12).opacity(playhead > 0 ? 1 : 0)
        }
        .frame(height: 120)
        .accessibilityHidden(true)
    }
}
