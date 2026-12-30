import Foundation

/// What the app asks of the library's phone door (`nori_ios_phone`): the same asks as `Ask` in
/// crates/ios/src/phone/mod.rs, by name.
struct Ask {
    let name: String
    var fields: [String: Any] = [:]

    static func started(killed: Bool) -> Ask { Ask(name: "started", fields: ["killed": killed]) }
    static func network(_ kind: String) -> Ask { Ask(name: "network", fields: ["kind": kind]) }

    static let settingsPages = Ask(name: "settingsPages")
    static func settingsPage(_ page: String) -> Ask { Ask(name: "settingsPage", fields: ["page": page]) }
    static let settingsAll = Ask(name: "settingsAll")
    static let settingsValues = Ask(name: "settingsValues")
    static func screen(wide: Bool, charging: Bool, lyrics: Bool) -> Ask { Ask(name: "screen", fields: ["wide": wide, "charging": charging, "lyrics": lyrics]) }
    static func drift(now: Int64, since: Int64) -> Ask { Ask(name: "drift", fields: ["now": now, "since": since]) }
    static func settingsDo(_ action: String) -> Ask { Ask(name: "settingsDo", fields: ["action": action]) }

    static var plugins: Ask { Ask(name: "plugins", fields: ["lang": Say.lang]) }
    static let pluginOffers = Ask(name: "pluginOffers")
    static func welcomeChoices(_ offered: [String]) -> Ask { Ask(name: "welcomeChoices", fields: ["offered": offered]) }
    static func pluginReadme(_ id: String) -> Ask { Ask(name: "pluginReadme", fields: ["id": id]) }
    static func pluginIcon(_ id: String) -> Ask { Ask(name: "pluginIcon", fields: ["id": id]) }
    static func pluginTurn(_ id: String, _ on: Bool) -> Ask { Ask(name: "pluginTurn", fields: ["id": id, "on": on]) }
    static func pluginAllOff(_ off: Bool) -> Ask { Ask(name: "pluginAllOff", fields: ["off": off]) }
    static func pluginPlace(_ id: String, _ index: Int) -> Ask { Ask(name: "pluginPlace", fields: ["id": id, "index": index]) }
    static func pluginHold(_ id: String, _ held: Bool) -> Ask { Ask(name: "pluginHold", fields: ["id": id, "held": held]) }
    /// `value` is `{switch}`, `{choice}`, `{flags}`, `{level}` or `{text}`.
    static func pluginSet(_ id: String, _ row: String, _ value: [String: Any]) -> Ask { Ask(name: "pluginSet", fields: ["id": id, "row": row, "value": value]) }
    static func pluginFlag(_ id: String, _ row: String, _ at: Int) -> Ask { Ask(name: "pluginFlag", fields: ["id": id, "row": row, "at": at]) }
    static func pluginAct(_ id: String, _ row: String) -> Ask { Ask(name: "pluginAct", fields: ["id": id, "row": row]) }
    static func pluginUninstall(_ id: String) -> Ask { Ask(name: "pluginUninstall", fields: ["id": id]) }
    static func pluginPreview(file: String) -> Ask { Ask(name: "pluginPreviewFile", fields: ["path": file, "lang": Say.lang]) }
    static func pluginPreview(repo: String, id: String, version: String) -> Ask {
        Ask(name: "pluginPreview", fields: ["repo": repo, "id": id, "version": version, "lang": Say.lang])
    }
    static let pluginInstall = Ask(name: "pluginInstall")
    static func pluginAllowAnyHost(_ id: String) -> Ask { Ask(name: "pluginAllowAnyHost", fields: ["id": id]) }
    static let pluginUpdate = Ask(name: "pluginUpdate")
    static let pluginSafeStart = Ask(name: "pluginSafeStart")
    static let repos = Ask(name: "repos")
    static func repoAdd(_ typed: String) -> Ask { Ask(name: "repoAdd", fields: ["typed": typed]) }
    static func repoRename(_ url: String, _ name: String) -> Ask { Ask(name: "repoRename", fields: ["url": url, "name": name]) }
    static func repoRemove(_ url: String) -> Ask { Ask(name: "repoRemove", fields: ["url": url]) }
    static func serviceFound(kind: String, name: String, host: String, port: Int, txt: [String: String]) -> Ask {
        Ask(name: "serviceFound", fields: ["kind": kind, "name": name, "host": host, "port": port, "txt": txt])
    }
    /// What plugins add to the menu of an item (`PluginItems`), and one picked, a scale's with its step.
    static func pluginMenu(_ of: [String: Any]) -> Ask { Ask(name: "pluginMenu", fields: ["of": of, "lang": Say.lang]) }
    static func pluginMenuRun(_ of: [String: Any], plugin: String, action: String, to: Int?) -> Ask {
        Ask(name: "pluginMenuRun", fields: ["of": of, "plugin": plugin, "action": action, "to": to as Any? ?? NSNull()])
    }
    static func pluginInfo(list: UInt64, index: Int) -> Ask { Ask(name: "pluginInfo", fields: ["list": list, "index": index, "lang": Say.lang]) }
    static func pluginArtwork(_ key: String) -> Ask { Ask(name: "pluginArtwork", fields: ["key": key]) }
    static func pluginLoop(_ key: String, _ url: String) -> Ask { Ask(name: "pluginLoop", fields: ["key": key, "url": url]) }
    static let pluginStatus = Ask(name: "pluginStatus")
    static var pluginDevices: Ask { Ask(name: "pluginDevices", fields: ["lang": Say.lang]) }
    static func playerShown(_ shown: Bool) -> Ask { Ask(name: "playerShown", fields: ["shown": shown]) }
    static let casts = Ask(name: "casts")
    static func castTo(plugin: String, id: String, name: String) -> Ask { Ask(name: "castTo", fields: ["plugin": plugin, "id": id, "name": name]) }
    static let castStop = Ask(name: "castStop")
    static func outputPicker(open: Bool) -> Ask { Ask(name: "outputPicker", fields: ["open": open]) }

    static func account(_ id: String) -> Ask { Ask(name: "account", fields: ["id": id]) }
    static func signInDone(_ id: String, address: String, cookies: String) -> Ask { Ask(name: "signInDone", fields: ["id": id, "address": address, "cookies": cookies]) }
    static func signIn(_ id: String, answer: String) -> Ask { Ask(name: "signIn", fields: ["id": id, "answer": answer]) }
    static func signInCode(_ id: String) -> Ask { Ask(name: "signInCode", fields: ["id": id]) }
    static let signInCodeStop = Ask(name: "signInCodeStop")
    static func signOut(_ id: String) -> Ask { Ask(name: "signOut", fields: ["id": id]) }
    static func identities(_ id: String) -> Ask { Ask(name: "identities", fields: ["id": id]) }
    static func chooseIdentity(_ id: String, _ index: Int) -> Ask { Ask(name: "chooseIdentity", fields: ["id": id, "index": index]) }

    static func backupMake(path: String, password: String) -> Ask { Ask(name: "backupMake", fields: ["path": path, "password": password]) }
    static func backupRestore(path: String, password: String) -> Ask { Ask(name: "backupRestore", fields: ["path": path, "password": password]) }

    static let jamHosted = Ask(name: "jamHosted")
    static func jamStart(_ choice: [String: Bool]) -> Ask { Ask(name: "jamStart", fields: ["choice": choice]) }
    static let jamEnd = Ask(name: "jamEnd")
    static func jamSet(_ what: String, _ on: Bool) -> Ask { Ask(name: "jamSet", fields: ["what": what, "on": on]) }
    static func jamDecide(_ request: UInt64, _ accept: Bool) -> Ask { Ask(name: "jamDecide", fields: ["request": request, "accept": accept]) }
    static func jamAnswer(_ call: JamCall, _ accept: Bool) -> Ask { Ask(name: "jamAnswer", fields: ["member": call.member as Any? ?? NSNull(), "request": call.request, "accept": accept]) }
    static let jamSeen = Ask(name: "jamSeen")
    static func jamPromote(_ member: String, _ admin: Bool) -> Ask { Ask(name: "jamPromote", fields: ["member": member, "admin": admin]) }
    static func jamKick(_ member: String) -> Ask { Ask(name: "jamKick", fields: ["member": member]) }

    static let eqReset = Ask(name: "eqReset")
    static func eqTyped(_ i: Int, _ field: String, _ text: String) -> Ask { Ask(name: "eqTyped", fields: ["index": i, "field": field, "text": text]) }
    static func eqAutoPreamp(_ on: Bool) -> Ask { Ask(name: "eqAutoPreamp", fields: ["on": on]) }

    static func eqImport(_ text: String) -> Ask { Ask(name: "eqImport", fields: ["text": text]) }
    static let soundProfiles = Ask(name: "soundProfiles")
    static func soundProfileSave(_ name: String) -> Ask { Ask(name: "soundProfileSave", fields: ["name": name]) }
    static func soundProfileApply(_ name: String) -> Ask { Ask(name: "soundProfileApply", fields: ["name": name]) }
    static func soundProfileDelete(_ name: String) -> Ask { Ask(name: "soundProfileDelete", fields: ["name": name]) }

    static func urlSchemes(_ url: String) -> Ask { Ask(name: "urlSchemes", fields: ["url": url]) }
    /// `scope` is a genre's page, `{genre}` by its name, or a decade's, `{decade}` by its first year.
    static func libraryFacets(albums: Bool, scope: [String: Any]?) -> Ask { Ask(name: "libraryFacets", fields: scope.map { ["albums": albums, "scope": $0] } ?? ["albums": albums]) }
    static func libraryNarrow(albums: Bool, _ to: Narrowing) -> Ask { Ask(name: "libraryNarrow", fields: ["albums": albums, "to": to.sent]) }
    static func scopeLeft(albums: Bool, scope: [String: Any], _ to: Narrowing) -> Ask { Ask(name: "scopeLeft", fields: ["albums": albums, "scope": scope, "to": to.sent]) }

    static func upNext(_ n: Int) -> Ask { Ask(name: "upNext", fields: ["n": n]) }
    static func downloading(since: Int64) -> Ask { Ask(name: "downloading", fields: ["since": since]) }
    static let downloadsStopAll = Ask(name: "downloadsStopAll")
    static func downloadsRetry(list: UInt64, index: Int) -> Ask { Ask(name: "downloadsRetry", fields: ["list": list, "index": index]) }
    static let downloadsRetryFailed = Ask(name: "downloadsRetryFailed")

    /// Home pulled down: its stored pages go, and the library syncs.
    static let homeRefresh = Ask(name: "homeRefresh")

    /// What Home shows at its top, nori being signed `until`: `{shows, offers}`, the support card and whether the queue left
    /// may be offered; `ending`: Home says that the signature runs out.
    static func supportCard(until: Date, ending: Bool) -> Ask { Ask(name: "supportCard", fields: ["until": Int64(until.timeIntervalSince1970), "ending": ending]) }
    static let supportCardClosed = Ask(name: "supportCardClosed")

    /// Forgets a recent search, or all of them.
    static func searchForget(_ query: String?) -> Ask { Ask(name: "searchForget", fields: query.map { ["query": $0] } ?? [:]) }

    static let smartSchema = Ask(name: "smartSchema")
    static func smartOpen(_ id: String) -> Ask { Ask(name: "smartOpen", fields: ["id": id]) }
    static func smartSave(_ draft: [String: Any]) -> Ask { Ask(name: "smartSave", fields: ["draft": draft]) }
    static func smartDelete(_ id: String) -> Ask { Ask(name: "smartDelete", fields: ["id": id]) }

    /// How an ask failed: a code Say words with its detail, or a refusal by name.
    struct Failure: Error {
        var code: Int32?
        var refused: String?
        var detail: String?

        /// The failure worded, `action` being what could not be done.
        func said(during action: String) -> String {
            if let refused, let words = Say.refusal(refused, detail: detail) { return words }
            return Say.failure(BridgeFailure(code: code, detail: detail), during: action)
        }
    }

    /// Asks and waits, on the calling thread; never the main one for an ask that may wait on the network.
    @discardableResult
    func send() -> Result<Any, Failure> {
        var all = fields
        all["ask"] = name
        guard let data = try? JSONSerialization.data(withJSONObject: all), let text = String(data: data, encoding: .utf8) else { return .failure(Failure()) }
        let answer = takenJSON(nori_ios_phone(dataDirectory.path, text)) as? [String: Any] ?? [:]
        if let value = answer["value"] { return .success(value) }
        return .failure(Failure(code: (answer["error"] as? Int).map(Int32.init), refused: answer["refused"] as? String, detail: answer["detail"] as? String))
    }

    /// Asks off the main thread.
    @discardableResult
    func answer() async throws -> Any {
        try await withCheckedThrowingContinuation { done in
            DispatchQueue.global(qos: .userInitiated).async { done.resume(with: self.send().mapError { $0 as Error }) }
        }
    }

    /// Asks off the main thread, with no word of how it went.
    func go() { DispatchQueue.global(qos: .userInitiated).async { self.send() } }
}

/// Runs blocking `work` off the main thread.
func offMain<T>(_ work: @escaping () -> T) async -> T {
    await withCheckedContinuation { done in DispatchQueue.global(qos: .userInitiated).async { done.resume(returning: work()) } }
}
