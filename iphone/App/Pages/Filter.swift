import SwiftUI

/// What a Filter leaves of the albums or songs of the Library, or of a genre's or a decade's page.
struct Narrowing: Equatable {
    enum Part: String, CaseIterable, Identifiable { case favorites, genre, year, grouping, mood, releaseType, compilation; var id: Self { self } }

    var favorites = false
    /// A value picked for each part of the metadata, as it is asked for; a compilation's "1" or "0".
    var picked: [Part: String] = [:]

    /// What the songs' Find holds; no part of what is picked.
    var find = ""

    var isEmpty: Bool { !favorites && picked.isEmpty }

    static func name(_ part: Part) -> String {
        switch part {
        case .favorites: return Say.favorites
        case .genre: return L("Genre")
        case .year: return L("Year")
        case .grouping: return L("Grouping")
        case .mood: return L("Mood")
        case .releaseType: return L("Release type")
        case .compilation: return L("Compilation")
        }
    }

    static func words(_ part: Part, _ value: String) -> String { part == .compilation ? value == "1" ? L("Compilations") : L("Not compilations") : value }

    var words: [(Part, String)] {
        (favorites ? [(.favorites, Say.favorites)] : []) + Part.allCases.compactMap { p in picked[p].map { (p, Narrowing.words(p, $0)) } }
    }

    mutating func drop(_ part: Part) { if part == .favorites { favorites = false } else { picked[part] = nil } }

    /// As the library reads it (`Narrowing` in crates/ios/src/phone/mod.rs).
    var sent: [String: Any] {
        var fields: [String: Any] = ["favorites": favorites, "find": find]
        for (part, value) in picked {
            switch part {
            case .year: fields["year"] = Int(value) ?? 0
            case .compilation: fields["compilation"] = value == "1"
            default: fields[part.rawValue] = value
            }
        }
        return fields
    }
}

/// Opens the Filter of a list; lit while it leaves something out.
struct FilterChip: View {
    let on: Bool
    let tap: () -> Void
    @Environment(\.look) private var look

    var body: some View {
        Button(action: tap) {
            HStack(spacing: 6) { Glyph(Iconoir.filterList, 16).foregroundStyle(on ? look.lit : look.soft); Text(L("Filter")).type(14, .medium, most: 21).foregroundStyle(on ? look.text : look.soft) }
                .padding(.horizontal, 8).frame(minHeight: 34).contentShape(Rectangle())
        }
        .buttonStyle(Pressed())
    }
}

/// Each filter on, taken off with a tap.
struct NarrowingChips: View {
    let now: Narrowing
    let narrow: (Narrowing) -> Void
    @Environment(\.look) private var look

    var body: some View {
        if !now.isEmpty {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(now.words, id: \.0) { part, words in
                        Button { var left = now; left.drop(part); narrow(left) } label: {
                            HStack(spacing: 6) {
                                if part == .favorites { Glyph(Iconoir.seal, 16).foregroundStyle(look.lit) }
                                Text(words).type(14, .medium, most: 21)
                                Glyph(Iconoir.xmark, 14).foregroundStyle(look.soft)
                            }
                            .foregroundStyle(look.text).padding(.horizontal, 8).frame(minHeight: 34).contentShape(Rectangle())
                        }
                        .buttonStyle(Pressed())
                        .accessibilityLabel("\(Say.remove) \(words)")
                    }
                }
                .padding(.horizontal, Space.gutter - 8)
            }
            .padding(.bottom, 8)
        }
    }
}

/// Favorites alone, and each part of the metadata the library has, opening its values.
struct FilterSheet: View {
    let albums: Bool
    /// The genre's or decade's page it filters; nil for the Library's.
    var scope: [String: Any]?
    @Binding var now: Narrowing
    @State private var facets: [String: Any] = [:]
    @State private var picking: Narrowing.Part?
    @State private var query = ""
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let look = Theme.shared.look
        SheetPage {
            HStack(spacing: 4) {
                if picking != nil { GlyphButton(glyph: Iconoir.navArrowLeft, label: Say.setupBack) { turn(nil) }.padding(.leading, -12) }
                Text(picking.map(Narrowing.name) ?? (albums ? L("Filter albums") : L("Filter songs"))).type(16, .semibold, most: 24).tracking(-0.2).frame(maxWidth: .infinity, alignment: .leading).accessibilityAddTraits(.isHeader)
                if picking == nil {
                    if !now.isEmpty { Button(Say.clear) { now = Narrowing() }.padding(.trailing, 16) }
                    Button(L("Done")) { dismiss() }
                }
            }
            .type(14, .semibold, most: 20).foregroundStyle(look.text).buttonStyle(Pressed()).frame(minHeight: 44)
            .padding(.horizontal, Space.gutter).padding(.bottom, 6)
            if let part = picking { values(part) } else { parts }
        }
        .task { facets = (try? await Ask.libraryFacets(albums: albums, scope: scope).answer()) as? [String: Any] ?? [:] }
    }

    private func turn(_ part: Narrowing.Part?) {
        query = ""
        withAnimation(Theme.shared.motion) { picking = part }
    }

    private func offered(_ part: Narrowing.Part) -> [String] {
        switch part {
        case .genre: return facets["genres"] as? [String] ?? []
        case .year: return (facets["years"] as? [Int] ?? []).map(String.init)
        case .grouping: return facets["groupings"] as? [String] ?? []
        case .mood: return facets["moods"] as? [String] ?? []
        case .releaseType: return albums ? facets["releaseTypes"] as? [String] ?? [] : []
        case .compilation: return albums && facets["compilations"] as? Bool == true ? ["1", "0"] : []
        case .favorites: return []
        }
    }

    @ViewBuilder private var parts: some View {
        if Nori.shared.rules.stars {
            Group {
                GroupRow(title: Say.favorites, glyph: now.favorites ? Iconoir.seal : Iconoir.sealOutline, action: { now.favorites.toggle() }) {
                    Toggle(Say.favorites, isOn: $now.favorites).toggleStyle(NoriToggle(bare: true))
                }
            }
        }
        let shown = Narrowing.Part.allCases.filter { !offered($0).isEmpty || now.picked[$0] != nil }
        if !shown.isEmpty {
            Group { ForEach(shown) { p in GroupRow(Narrowing.name(p), value: now.picked[p].map { Narrowing.words(p, $0) } ?? L("Any"), arrow: true) { turn(p) } } }
        }
    }

    @ViewBuilder private func values(_ part: Narrowing.Part) -> some View {
        let all = offered(part), words = query.trimmingCharacters(in: .whitespaces)
        let shown = words.isEmpty ? all : all.filter { $0.localizedStandardContains(words) }
        // A long list is searched.
        if all.count >= 10 { Field(hint: L("Filter values"), text: $query, glyph: Iconoir.search).padding(.horizontal, Space.gutter).padding(.bottom, 8) }
        Group {
            if words.isEmpty { choice(part, nil) }
            ForEach(shown, id: \.self) { choice(part, $0) }
            if shown.isEmpty, !words.isEmpty { GroupRow(Say.nothingMatches) }
        }
    }

    private func choice(_ part: Narrowing.Part, _ value: String?) -> some View {
        SheetRow(title: value.map { Narrowing.words(part, $0) } ?? L("Any"), checked: now.picked[part] == value) {
            now.picked[part] = value
            turn(nil)
        }
    }
}
