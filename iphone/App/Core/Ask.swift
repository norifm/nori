import Foundation

/// What the app asks of the library's phone door (`nori_ios_phone`): the same asks as `Ask` in
/// crates/ios/src/phone/mod.rs, by name.
struct Ask {
    enum Name: String {
        case started, settingsPages, settingsPage, settingsAll, settingsDo, screen, drift
        case plugins, pluginOffers, welcomeChoices, pluginReadme, pluginIcon, pluginTurn, pluginAllOff, pluginPlace, pluginHold
        case pluginSet, pluginFlag, pluginAct, pluginUninstall, pluginPreviewFile, pluginPreview, pluginInstall
        case pluginAllowAnyHost, pluginUpdate, pluginSafeStart, pluginAssets, pluginMobileAssets
        case repos, repoAdd, repoRemove, repoRename, serviceFound, pluginMenu, pluginMenuRun, pluginInfo
        case pluginArtwork, pluginLoop, pluginStatus, pluginDevices, playerShown, casts, castTo, castStop, outputPicker
        case account, accountLeft, firstStep, signInDue, signInWay, signInQuiet, signInDone, signIn, signInCode
        case signInCodeStop, signOut, identities, chooseIdentity, backupMake, backupRestore
        case jamHosted, jamStart, jamEnd, jamSet, jamDecide, jamAnswer, jamSeen, jamPromote, jamKick, glanceMixes, glanceAlbums
        case eqReset, eqAutoPreamp, eqTyped, eqImport, soundProfiles, soundProfileSave, soundProfileApply, soundProfileDelete
        case urlSchemes, libraryFacets, libraryNarrow, scopeLeft, downloading, upNext, downloadsStopAll, downloadsRetry, downloadsRetryFailed
        case report, crashFirst, crashLink, updateCheck, updateLater, updateInstalling, changelog
        case pluginCommand, kindWords, neededInstall, homeRefresh, supportCard, supportCardClosed, searchForget
        case smartSchema, smartOpen, smartSave, smartDelete
    }

    let name: Name
    var fields: [String: Input] = [:]

    static func started(killed: Bool) -> Ask { Ask(name: .started, fields: ["killed": .bool(killed)]) }

    static func settingsPage(_ page: String) -> Ask { Ask(name: .settingsPage, fields: ["page": .text(page)]) }
    static func screen(wide: Bool, charging: Bool, lyrics: Bool) -> Ask { Ask(name: .screen, fields: ["wide": .bool(wide), "charging": .bool(charging), "lyrics": .bool(lyrics)]) }
    static func drift(now: Int64, since: Int64) -> Ask { Ask(name: .drift, fields: ["now": .signed(now), "since": .signed(since)]) }
    static func settingsDo(_ action: String) -> Ask { Ask(name: .settingsDo, fields: ["action": .text(action)]) }

    static var plugins: Ask { Ask(name: .plugins, fields: ["lang": .text(Say.lang)]) }
    static func welcomeChoices(_ offered: [String]) -> Ask { Ask(name: .welcomeChoices, fields: ["offered": .array(offered.map(Input.text))]) }
    static func pluginReadme(_ id: String) -> Ask { Ask(name: .pluginReadme, fields: ["id": .text(id)]) }
    static func pluginIcon(_ id: String) -> Ask { Ask(name: .pluginIcon, fields: ["id": .text(id)]) }
    static func pluginTurn(_ id: String, _ on: Bool) -> Ask { Ask(name: .pluginTurn, fields: ["id": .text(id), "on": .bool(on)]) }
    static func pluginAllOff(_ off: Bool) -> Ask { Ask(name: .pluginAllOff, fields: ["off": .bool(off)]) }
    static func pluginPlace(_ id: String, _ index: Int) -> Ask { Ask(name: .pluginPlace, fields: ["id": .text(id), "index": .int(index)]) }
    static func pluginHold(_ id: String, _ held: Bool) -> Ask { Ask(name: .pluginHold, fields: ["id": .text(id), "held": .bool(held)]) }
    /// `value` is `{switch}`, `{choice}`, `{flags}`, `{level}` or `{text}`.
    static func pluginSet(_ id: String, _ row: String, _ value: [String: Input]) -> Ask { Ask(name: .pluginSet, fields: ["id": .text(id), "row": .text(row), "value": .object(value)]) }
    static func pluginFlag(_ id: String, _ row: String, _ at: Int) -> Ask { Ask(name: .pluginFlag, fields: ["id": .text(id), "row": .text(row), "at": .int(at)]) }
    static func pluginAct(_ id: String, _ row: String) -> Ask { Ask(name: .pluginAct, fields: ["id": .text(id), "row": .text(row)]) }
    static func pluginUninstall(_ id: String) -> Ask { Ask(name: .pluginUninstall, fields: ["id": .text(id)]) }
    static func pluginPreview(file: String) -> Ask { Ask(name: .pluginPreviewFile, fields: ["path": .text(file), "lang": .text(Say.lang)]) }
    static func pluginPreview(repo: String, id: String, version: String) -> Ask {
        Ask(name: .pluginPreview, fields: ["repo": .text(repo), "id": .text(id), "version": .text(version), "lang": .text(Say.lang)])
    }
    static func pluginAllowAnyHost(_ id: String) -> Ask { Ask(name: .pluginAllowAnyHost, fields: ["id": .text(id)]) }
    static func repoAdd(_ typed: String) -> Ask { Ask(name: .repoAdd, fields: ["typed": .text(typed)]) }
    static func repoRename(_ url: String, _ name: String) -> Ask { Ask(name: .repoRename, fields: ["url": .text(url), "name": .text(name)]) }
    static func repoRemove(_ url: String) -> Ask { Ask(name: .repoRemove, fields: ["url": .text(url)]) }
    static func serviceFound(kind: String, name: String, host: String, port: Int, txt: [String: String]) -> Ask {
        Ask(name: .serviceFound, fields: ["kind": .text(kind), "name": .text(name), "host": .text(host), "port": .int(port), "txt": .object(txt.mapValues(Input.text))])
    }
    /// What plugins add to the menu of an item (`PluginItems`), and one picked, a scale's with its step.
    static func pluginMenu(_ of: [String: Input]) -> Ask { Ask(name: .pluginMenu, fields: ["of": .object(of), "lang": .text(Say.lang)]) }
    static func pluginMenuRun(_ of: [String: Input], plugin: String, action: String, to: Int?) -> Ask {
        Ask(name: .pluginMenuRun, fields: ["of": .object(of), "plugin": .text(plugin), "action": .text(action), "to": to.map(Input.int) ?? .null])
    }
    static func pluginInfo(list: UInt64, index: Int) -> Ask { Ask(name: .pluginInfo, fields: ["list": .unsigned(list), "index": .int(index), "lang": .text(Say.lang)]) }
    static func pluginArtwork(_ key: String) -> Ask { Ask(name: .pluginArtwork, fields: ["key": .text(key)]) }
    static func pluginLoop(_ key: String, _ url: String) -> Ask { Ask(name: .pluginLoop, fields: ["key": .text(key), "url": .text(url)]) }
    static var pluginDevices: Ask { Ask(name: .pluginDevices, fields: ["lang": .text(Say.lang)]) }
    static func playerShown(_ shown: Bool) -> Ask { Ask(name: .playerShown, fields: ["shown": .bool(shown)]) }
    static func castTo(plugin: String, id: String, name: String) -> Ask { Ask(name: .castTo, fields: ["plugin": .text(plugin), "id": .text(id), "name": .text(name)]) }
    static func outputPicker(open: Bool) -> Ask { Ask(name: .outputPicker, fields: ["open": .bool(open)]) }

    static func account(_ id: String) -> Ask { Ask(name: .account, fields: ["id": .text(id)]) }
    static func signInDone(_ id: String, address: String, cookies: String) -> Ask { Ask(name: .signInDone, fields: ["id": .text(id), "address": .text(address), "cookies": .text(cookies)]) }
    static func signIn(_ id: String, answer: String) -> Ask { Ask(name: .signIn, fields: ["id": .text(id), "answer": .text(answer)]) }
    static func signInCode(_ id: String) -> Ask { Ask(name: .signInCode, fields: ["id": .text(id)]) }
    static func signOut(_ id: String) -> Ask { Ask(name: .signOut, fields: ["id": .text(id)]) }
    static func identities(_ id: String) -> Ask { Ask(name: .identities, fields: ["id": .text(id)]) }
    static func chooseIdentity(_ id: String, _ index: Int) -> Ask { Ask(name: .chooseIdentity, fields: ["id": .text(id), "index": .int(index)]) }

    static func backupMake(path: String, password: String) -> Ask { Ask(name: .backupMake, fields: ["path": .text(path), "password": .text(password)]) }
    static func backupRestore(path: String, password: String) -> Ask { Ask(name: .backupRestore, fields: ["path": .text(path), "password": .text(password)]) }

    static func jamStart(_ choice: [String: Bool]) -> Ask { Ask(name: .jamStart, fields: ["choice": .object(choice.mapValues(Input.bool))]) }
    enum JamSetting: String { case askFirst, along, autoAccept, nearby, peerAnswer, remoteSongs }
    static func jamSet(_ what: JamSetting, _ on: Bool) -> Ask { Ask(name: .jamSet, fields: ["what": .text(what.rawValue), "on": .bool(on)]) }
    static func jamDecide(_ request: UInt64, _ accept: Bool) -> Ask { Ask(name: .jamDecide, fields: ["request": .unsigned(request), "accept": .bool(accept)]) }
    static func jamAnswer(_ call: JamCall, _ accept: Bool) -> Ask { Ask(name: .jamAnswer, fields: ["member": call.member.map(Input.text) ?? .null, "request": .unsigned(call.request), "accept": .bool(accept)]) }
    static func jamPromote(_ member: String, _ admin: Bool) -> Ask { Ask(name: .jamPromote, fields: ["member": .text(member), "admin": .bool(admin)]) }
    static func jamKick(_ member: String) -> Ask { Ask(name: .jamKick, fields: ["member": .text(member)]) }

    enum BandField: String { case frequency, gain, q }
    static func eqTyped(_ i: Int, _ field: BandField, _ text: String) -> Ask { Ask(name: .eqTyped, fields: ["index": .int(i), "field": .text(field.rawValue), "text": .text(text)]) }
    static func eqAutoPreamp(_ on: Bool) -> Ask { Ask(name: .eqAutoPreamp, fields: ["on": .bool(on)]) }

    static func eqImport(_ text: String) -> Ask { Ask(name: .eqImport, fields: ["text": .text(text)]) }
    static func soundProfileSave(_ name: String) -> Ask { Ask(name: .soundProfileSave, fields: ["name": .text(name)]) }
    static func soundProfileApply(_ name: String) -> Ask { Ask(name: .soundProfileApply, fields: ["name": .text(name)]) }
    static func soundProfileDelete(_ name: String) -> Ask { Ask(name: .soundProfileDelete, fields: ["name": .text(name)]) }

    static func urlSchemes(_ url: String) -> Ask { Ask(name: .urlSchemes, fields: ["url": .text(url)]) }
    /// `scope` is a genre's page, `{genre}` by its name, or a decade's, `{decade}` by its first year.
    static func libraryFacets(albums: Bool, scope: [String: Input]?) -> Ask { Ask(name: .libraryFacets, fields: ["albums": .bool(albums), "scope": scope.map(Input.object) ?? .null]) }
    static func libraryNarrow(albums: Bool, _ to: Narrowing) -> Ask { Ask(name: .libraryNarrow, fields: ["albums": .bool(albums), "to": .object(to.sent)]) }
    static func scopeLeft(albums: Bool, scope: [String: Input], _ to: Narrowing) -> Ask { Ask(name: .scopeLeft, fields: ["albums": .bool(albums), "scope": .object(scope), "to": .object(to.sent)]) }

    static func upNext(_ n: Int) -> Ask { Ask(name: .upNext, fields: ["n": .int(n)]) }
    static func downloading(since: Int64) -> Ask { Ask(name: .downloading, fields: ["since": .signed(since)]) }
    static func downloadsRetry(list: UInt64, index: Int) -> Ask { Ask(name: .downloadsRetry, fields: ["list": .unsigned(list), "index": .int(index)]) }

    /// What Home shows at its top, nori being signed `until`: `{shows, offers}`, the support card and whether the queue left
    /// may be offered; `ending`: Home says that the signature runs out.
    static func supportCard(until: Date, ending: Bool) -> Ask { Ask(name: .supportCard, fields: ["until": .signed(Int64(until.timeIntervalSince1970)), "ending": .bool(ending)]) }

    /// Forgets a recent search, or all of them.
    static func searchForget(_ query: String?) -> Ask { Ask(name: .searchForget, fields: query.map { ["query": .text($0)] } ?? [:]) }

    static func smartOpen(_ id: String) -> Ask { Ask(name: .smartOpen, fields: ["id": .text(id)]) }
    static func smartSave(_ draft: [String: Input]) -> Ask { Ask(name: .smartSave, fields: ["draft": .object(draft)]) }
    static func smartDelete(_ id: String) -> Ask { Ask(name: .smartDelete, fields: ["id": .text(id)]) }

    /// Asks and waits, on the calling thread; never the main one for an ask that may wait on the network.
    @discardableResult
    func send() -> Result<Any, BridgeFailure> {
        if fields.isEmpty { return takeAction(nori_ios_phone_named(dataDirectory.path, name.rawValue)) }
        guard let input = Input.request(name.rawValue, fields: fields) else { return .failure(.unavailable) }
        return takeAction(nori_ios_phone(dataDirectory.path, input))
    }

    /// Asks off the main thread.
    @discardableResult
    func answer() async throws(BridgeFailure) -> Any {
        try await offMain { self.send() }.get()
    }

    /// Asks off the main thread, with no word of how it went.
    func go() { DispatchQueue.global(qos: .userInitiated).async { self.send() } }
}

/// Runs blocking `work` off the main thread.
func offMain<T>(_ work: @escaping () -> T) async -> T {
    await withCheckedContinuation { done in DispatchQueue.global(qos: .userInitiated).async { done.resume(returning: work()) } }
}
