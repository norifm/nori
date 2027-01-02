import Foundation

/// Additional words for the iPhone app, extending `Say.swift`.
extension Say {
    /// Who waits for an answer in a jam: "Ana wants to join", "Ana asked for “Song”".
    static func jamCall(_ c: JamCall) -> String { c.member == nil ? LF("%1$@ asked for “%2$@”", c.name.isolatedName, c.title.isolatedName) : jamKnocking(c.name) }

    /// Why plugins are off at this start: those nori stopped in, or every one.
    static func pluginsStopped(_ names: [String]?) -> String {
        guard let names, !names.isEmpty else { return L("nori didn’t finish starting last time. Plugins are off until it starts again.") }
        return LF("nori stopped while %1$@ was running. It’s off now.", names.formatted(.list(type: .and)))
    }

    /// A refusal of the phone door (crates/ios/src/phone) in words; nil for one the action's own words say best.
    static func refusal(_ why: String, detail: String?) -> String? {
        switch why {
        case "NoPassword": return L("Enter a password.")
        case "WrongPassword": return L("Wrong password, or the file is damaged.")
        case "NotABackup": return L("That isn’t a nori backup.")
        case "Newer": return L("This backup was made by a newer nori. Update nori to restore it.")
        case "Damaged": return L("The backup is damaged.")
        case "Database": return database
        case "File", "Local": return detail
        case "Unreadable": return L("That isn’t a nori plugin, or it is damaged.")
        case "Api": return L("This plugin was made for another version of nori.")
        case "Needs": return LF("This plugin needs what this nori lacks: %1$@.", detail ?? "")
        case "Signature": return L("The plugin’s signature doesn’t match its author’s.")
        case "OtherKey": return L("Another author signed this version. Remove the plugin first to install it.")
        case "Id", "UnknownKey": return detail
        case "Unreachable": return L("Couldn’t reach that address.")
        case "NotFound", "NotARepo": return L("There’s no plugin repository at that address.")
        case "Authentication", "Forbidden": return L("That repository doesn’t let nori in.")
        case "RateLimited", "Server", "Http": return L("The repository didn’t answer properly. Try again later.")
        case "NoSyncServer": return L("Hosting a Jam needs a sync server. Turn it on under Your devices.")
        case "SmartNotJson": return L("The playlist definition needs valid JSON.")
        case "SmartNotObject": return L("The playlist definition needs a JSON object.")
        case "SmartUnknownKey": return L("The definition contains an unrecognized key.")
        case "SmartNotRuleOrGroup": return L("Add a rule or a group of rules.")
        case "SmartSingleRule": return L("Put the rule inside a group.")
        case "SmartTooDeep": return L("There are too many nested rule groups.")
        case "SmartNotFlag": return L("A rule needs true or false.")
        case "SmartNotList": return L("A rule needs a list.")
        case "SmartNoField": return L("A rule is missing its field.")
        case "SmartUnknownField": return L("A rule uses an unknown field.")
        case "SmartNoOperator": return L("A rule is missing its operator.")
        case "SmartWrongOperator": return L("A rule uses an operator that does not apply to its field.")
        case "SmartNoValue": return L("A rule is missing its value.")
        case "SmartTakesNoValue": return L("Remove the value from the rule.")
        case "SmartNotNumber": return L("A rule needs a whole number.")
        case "SmartNotDate": return L("A rule needs a date like 2024-05-31.")
        case "SmartNotText": return L("A rule needs a text value.")
        case "SmartDaysOutOfRange": return L("Days must be between 0 and 100000.")
        case "SmartBackwards": return L("A range runs backwards: put the lower end first.")
        case "SmartCannotSort": return L("The playlist cannot be sorted by that field.")
        case "SmartNegative": return L("The limit can't be negative.")
        default: return nil
        }
    }

    private static var database: String { L("Could not access the local database.") }

    /// How long nori opens before AltStore must sign it again.
    static func signatureEnds(_ days: Int) -> String {
        days <= 0 ? L("nori stops opening today") : LP("signature_ends", days, "nori stops opening in %d day", "nori stops opening in %d days")
    }
    static var signatureHow: String { L("Refresh it in AltStore. Your music and settings stay.") }
}

extension Say {
    static var moveUp: String { L("Move up") }
    static var moveDown: String { L("Move down") }
    static var statsTitle: String { listening }
    static var position: String { L("Position in the song") }
    static var startJam: String { L("Start a Jam") }
    static var yourJam: String { L("Your Jam") }

    /// A first-run question's title.
    static func phoneSetupStep(_ step: String) -> String { step == "Data" ? L("On mobile data") : setupStep(step) }

    /// A first-run answer, including the quality on mobile data.
    static func phoneSetupAnswer(_ answer: String) -> (name: String, line: String) {
        switch answer {
        case "Original": return (L("Original quality"), L("Files as they are on your server"))
        case "High": return (L("High quality"), L("192 kbps, about 1.4 MB a minute"))
        case "SaveData": return (L("Save data"), L("128 kbps, about 1 MB a minute"))
        default: return setupAnswer(answer)
        }
    }
}

/// What a profile plays from, in words: nori's own kinds, or a plugin by its name.
@MainActor enum Sources {
    private static var read: (at: String, plugins: [String: (name: String, about: String)]) = ("", [:])

    static func builtIn(_ kind: String) -> Bool { ["subsonic", "jellyfin", "local", "group"].contains(kind) }

    static func words(_ kind: String) -> Say.ProviderWords {
        let own = Say.provider(kind)
        guard !kind.isEmpty, !builtIn(kind) else { return own }
        let now = "\(Nori.shared.changes.plugins) \(Say.lang)"
        if read.at != now {
            let all = ((try? Ask.plugins.send().get()) as? [String: Any])?["cards"] as? [[String: Any]] ?? []
            read = (now, Dictionary(all.compactMap { p in (p["id"] as? String).map { ($0, (p["name"] as? String ?? $0, p["about"] as? String ?? "")) } }, uniquingKeysWith: { a, _ in a }))
        }
        // A plugin that is gone is named by its id, as on the desktop.
        guard let p = read.plugins[kind] else { return Say.ProviderWords(name: kind, about: "", note: "", add: LF("Add %1$@", kind)) }
        return Say.ProviderWords(name: p.name, about: p.about, note: "", add: LF("Add %1$@", p.name.isolatedName))
    }

    /// What `kind` is called, a plugin that isn't installed here as another device says (`elsewhere`).
    static func name(_ kind: String, elsewhere: String) -> String {
        let name = words(kind).name
        return name == kind && !elsewhere.isEmpty ? elsewhere : name
    }

    /// The kinds a new profile can be of.
    static var kinds: [String] { (takenValue(nori_ios_providers()) as? [[String: Any]] ?? []).compactMap { $0["kind"] as? String } }

    static func glyph(_ kind: String) -> [GlyphPart] {
        switch kind {
        case "jellyfin": Iconoir.jellyfin
        case "local": Iconoir.folder
        case "subsonic": Iconoir.subsonic
        case "group": Iconoir.server
        default: Iconoir.musicNote
        }
    }
}

extension Say {
    /// Why a download asks first: what it takes of the room left when it is `big`, and that it goes over mobile data.
    static func downloadQuestion(big: Bool, bytes: Int, free: Int?, fits: Bool, mobile: Bool) -> String {
        guard big else { return L("You’re not on Wi-Fi. The songs will download over mobile data now.") }
        let size = Fmt.bytes(bytes), room = free.map { Fmt.bytes($0) }
        let takes = room.map { fits ? LF("They take about %1$@; this phone has %2$@ free.", size, $0) : LF("They take about %1$@, more than the %2$@ free on this phone.", size, $0) } ?? LF("They take about %@.", size)
        return mobile ? takes + " " + L("You’re not on Wi-Fi: they download over mobile data.") : takes
    }
}

/// A size as every client writes it.
enum Size {
    static func words(_ bytes: Int) -> String { taken(nori_ios_size(Int64(bytes), Locale.current.decimalSeparator ?? ".")) ?? "" }
}

extension Say {
    /// A waiting profile's line in a list: that it can't be used, and why in a few words.
    static func unavailable(_ wait: String) -> String {
        switch wait {
        case "Install": return L("Unavailable: its plugin isn’t installed")
        case "Update": return L("Unavailable: its plugin is updating")
        case "UpdateByUser": return L("Unavailable: its plugin needs an update")
        case "TurnOn": return L("Unavailable: its plugin is off")
        case "PluginsOn": return L("Unavailable: plugins are off")
        default: return L("Unavailable: its plugin can’t run here")
        }
    }

    /// What the profile in use plays from and waits for.
    static func waits(_ name: String, _ wait: String) -> String {
        switch wait {
        case "Install": return LF("This profile plays from %1$@, a plugin that isn’t installed.", name.isolatedName)
        case "Update": return LF("This profile plays from %1$@, a plugin being updated for this version of nori.", name.isolatedName)
        case "UpdateByUser": return LF("This profile plays from %1$@, a plugin with an update for this version of nori.", name.isolatedName)
        case "TurnOn": return LF("This profile plays from %1$@, a plugin that’s off.", name.isolatedName)
        case "PluginsOn": return LF("This profile plays from %1$@, a plugin, and plugins are off.", name.isolatedName)
        default: return LF("This profile plays from %1$@, a plugin, which can’t run here.", name.isolatedName)
        }
    }

    /// The step that opens it; nil where nothing here can.
    static func waitStep(_ name: String, _ wait: String) -> String? {
        switch wait {
        case "Install": return LF("Install %1$@", name.isolatedName)
        case "TurnOn": return LF("Turn on %1$@", name.isolatedName)
        case "PluginsOn": return L("Turn on plugins")
        case "UpdateByUser": return LF("Update %1$@", name.isolatedName)
        default: return nil
        }
    }
}
