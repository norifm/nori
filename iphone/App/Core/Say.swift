import Foundation

/// Translates a canonical English string using the active `.lproj` bundle, falling back to `en`.
func L(_ en: String) -> String {
    guard let b = Say.bundle else { return en }
    return b.localizedString(forKey: en, value: en, table: nil)
}

/// Translates a CLDR pluralized string from `Localizable.stringsdict`, falling back to English.
func LP(_ key: String, _ n: Int, _ one: String, _ other: String) -> String {
    if let b = Say.bundle {
        let fmt = b.localizedString(forKey: key, value: "__MISSING__", table: nil)
        if fmt != "__MISSING__" {
            return String(format: fmt, locale: Locale(identifier: Say.lang), n)
        }
    }
    return String(format: (n == 1 ? one : other).replacingOccurrences(of: "%d", with: "%lld"), n)
}

func LF(_ en: String, _ args: CVarArg...) -> String {
    // English counts keep the ungrouped digits used by the original labels.
    let locale = Say.lang == "en" ? nil : Locale(identifier: Say.lang)
    return String(format: L(en), locale: locale, arguments: args)
}

/// The app's words. The library answers with codes and keys; this is where they become localized text,
/// following the Android app's `strings.xml`.
enum Say {
    static var lang: String = "en"
    static var bundle: Bundle? = nil
    static let languageCodes = ["SYSTEM", "ENGLISH", "SPANISH", "POLISH", "CHINESE_SIMPLIFIED", "CHINESE_TRADITIONAL"]
    static var language: String { L("Language") }
    static var ok: String { L("OK") }
    static func languageChoice(_ code: String) -> String {
        switch code {
        case "SYSTEM": return L("System")
        case "ENGLISH": return "English"
        case "SPANISH": return "Español"
        case "POLISH": return "Polski"
        case "CHINESE_SIMPLIFIED": return "简体中文"
        case "CHINESE_TRADITIONAL": return "繁體中文"
        default: return code
        }
    }

    @discardableResult
    static func refreshLanguage() -> Bool {
        let sys = Locale.preferredLanguages.first ?? Locale.current.identifier
        let tag = sys.withCString { taken(nori_ios_language($0)) } ?? "en"
        let changed = tag != lang
        lang = tag
        // English has no table: L(...) falls back to the canonical English strings directly.
        if let path = Bundle.main.path(forResource: tag, ofType: "lproj") {
            bundle = Bundle(path: path)
        } else {
            bundle = nil
        }
        return changed
    }

    static var linkCopied: String { L("Link copied") }
    static var copyLink: String { L("Copy link") }
    static var openInBrowser: String { L("Open in browser") }
    static var signInBrowserFailed: String { L("Couldn’t open the browser. Copy the link to open it yourself.") }
    // Your devices and pairing, as Android's strings_ui.xml sync_* says them, "this device" as "this iPhone".
    static var yourDevices: String { L("Your devices") }
    static var syncNotPaired: String { L("Share profiles and control playback") }
    static var syncPair: String { L("Pair a device") }
    static var syncReset: String { L("Unpair this device") }
    static var syncResetTitle: String { L("Unpair this device?") }
    static var syncResetText: String { L("It stops syncing. Nothing is deleted.") }
    static func syncRemoveTitle(_ name: String) -> String { LF("Unpair %@?", name) }
    static var syncRemoveNote: String { L("It keeps your sign-ins. If it’s lost, change your passwords.") }
    /// `syncRemoveNote` with an auth key, which a lost device could still get in with.
    static var syncRemoveNoteAuthKey: String { L("It keeps your sign-ins. If it’s lost, change the auth key, then your passwords.") }
    static var syncRemoveFailed: String { L("Couldn’t unpair. Check your connection and update nori.") }
    static var syncResetConfirm: String { L("Unpair") }
    /// Under the field that renames a device.
    static var syncRenameNote: String { L("Shown on all your devices. Leave empty to use the device’s own name.") }
    static var syncSectionDevices: String { L("Devices") }
    static var syncSectionServer: String { L("Sync server") }
    static var syncOn: String { L("Use a sync server") }
    static var syncServer: String { L("Sync server address") }
    static var syncServerNori: String { L("nori’s server") }
    static var syncServerNoriDetail: String { L("End-to-end encrypted") }
    static var syncServerMine: String { L("Your own server") }
    static var syncServerFixed: String { L("Unpair to use another server") }
    static var syncServerBad: String { L("Not a server address") }
    static var syncServerOwnUse: String { L("Use your own sync server") }
    static var syncAuthKey: String { L("Auth key") }
    static var syncAuthKeyPlaceholder: String { L("If your server has one") }
    static var syncAuthKeyWrong: String { L("Not a valid auth key") }
    static var syncKeepCopy: String { L("Keep an encrypted copy") }
    static var syncKeepCopyDetail: String { L("Only your devices can read it") }
    static func yourDevicesCount(_ paired: Bool, _ others: Int) -> String {
        paired ? (others == 0 ? L("1 device") : LF("%lld devices", others + 1)) : L("Not paired")
    }
    /// When another device of the group was last seen.
    static func syncSeen(_ lastMs: Int64, online: Bool, now: Int64) -> String {
        if online { return L("Online") }
        let m = max(0, now - lastMs) / 60_000
        switch m {
        case 0: return L("Seen just now")
        case 1: return L("Seen 1 minute ago")
        case 2..<60: return LF("Seen %lld minutes ago", m)
        case 60..<120: return L("Seen 1 hour ago")
        case 120..<(24 * 60): return LF("Seen %lld hours ago", m / 60)
        case (24 * 60)..<(48 * 60): return L("Seen yesterday")
        default: return LF("Seen %lld days ago", m / (24 * 60))
        }
    }
    /// Why the sync server refused, by the core's refusal; empty for none.
    static func syncRefused(_ refused: String) -> String {
        switch refused {
        case "Limit": return L("The sync server is busy.")
        case "DailyWall": return L("The sync server reached its daily limit.")
        case "Version": return L("Update nori to use this sync server.")
        case "WrongSecret": return L("Couldn’t save the encrypted copy.")
        case "Unavailable": return L("The sync server is down.")
        case "Invalid": return L("Sync failed. Restart nori.")
        case "AuthKey": return L("Check the sync server’s auth key.")
        default: return ""
        }
    }
    /// Where sync stands, by the core's `SyncState`; a refusal says when it tries again.
    static func syncState(_ state: String, refused: String?, retryMs: Int64?) -> String {
        switch state {
        case "Connecting": return L("Connecting")
        case "Connected": return L("Connected")
        case "Offline": return L("Offline")
        case "Resting": return L("Paused in the background")
        case "Refused":
            let at = DateFormatter.localizedString(from: Date(timeIntervalSince1970: TimeInterval(retryMs ?? 0) / 1000), dateStyle: .none, timeStyle: .short)
            return LF("%@ Trying again at %@.", syncRefused(refused ?? ""), at)
        case "Stopped": return syncRefused(refused ?? "")
        default: return ""
        }
    }
    /// What happened in the group, by the core's `SyncEvent`.
    static func syncEvent(_ kind: String, name: String, refused: String) -> String? {
        switch kind {
        case "NewDevice": return LF("New device paired: %@", name)
        case "DeviceLeft": return LF("%@ stopped syncing with this iPhone.", name)
        case "Unpaired": return LF("%@ unpaired this iPhone.", name)
        case "UpdateThis": return L("Update nori to keep syncing.")
        case "UpdateOther": return LF("Update nori on %@ to keep syncing.", name)
        case "Refused": return syncRefused(refused)
        case "CopyTooLarge": return L("Your profiles are too large for the encrypted copy.")
        default: return nil
        }
    }
    static func syncConflict(_ profile: String, kept: String, other: String) -> String { LF("“%1$@” was changed on %2$@ and %3$@. Kept %3$@’s.", profile, other, kept) }
    static func syncRemovedWhileChanged(_ profile: String, removed: String, changed: String) -> String { LF("“%1$@” was removed on %2$@ while %3$@ changed it.", profile, removed, changed) }
    static func syncCertificateDropped(_ profile: String) -> String { LF("“%@” moved to another server. Choose its certificate again.", profile) }
    static var syncUseOther: String { L("Use the other") }
    static var syncRestore: String { L("Restore") }
    static var syncKeep: String { L("Keep") }
    static var mixing: String { L("Mixing") }
    static var jamNotPlayingHere: String { L("Not playing here") }
    static var syncPaired: String { L("Paired") }
    static var syncLink: String { L("Code or link") }
    static var syncCopyLink: String { L("Copy link") }
    static var syncCodeLasts: String { L("Works for 5 minutes") }
    static var syncCodeType: String { L("Scan or type this on your other device") }
    static var syncNewCode: String { L("New code") }
    static var syncStarting: String { L("Reaching the sync server…") }
    static var syncSectionNearby: String { L("Waiting nearby") }
    static func syncConfirmTitle(_ name: String, _ profiles: Int) -> String {
        // A device with no profile yet gives none: the question names only the device.
        profiles == 0 ? "\(syncPair) · \(name)" : profiles == 1 ? LF("Give %@ your sign-ins for 1 profile?", name) : LF("Give %@ your sign-ins for %lld profiles?", name, profiles)
    }
    static var syncConfirmWords: String { L("Same words on the other screen?") }
    static func syncMergeGroupsTitle(_ name: String) -> String { LF("Merge device groups with %@?", name) }
    static var syncMergingGroups: String { L("Merging device groups…") }
    static var syncMergeGroupsDetail: String { L("Every device in both groups, including offline ones, gets access to synced profiles and shared sign-ins. Update older apps to reconnect.") }
    static func syncJoinTitle(_ name: String) -> String { LF("Join %@’s devices?", name) }
    static var syncJoinAction: String { L("Join") }
    static func syncWaitingFor(_ name: String) -> String { LF("Waiting for %@ to confirm…", name) }
    static func syncConfirmLeaves(_ name: String, _ others: Int) -> String {
        others == 1 ? LF("%@ will stop syncing with its 1 other device.", name) : LF("%@ will stop syncing with its %lld other devices.", name, others)
    }
    static var syncPairAction: String { L("Pair") }
    /// Why pairing stopped or refused a code, by the core's `PairingRefused`; `showing`: on the device whose
    /// code ran out; `server`: the server's refusal, or the sync server a typed code found nobody on.
    static func pairingRefused(_ reason: String, showing: Bool, server: String?) -> String {
        switch reason {
        case "NotACode": return L("This isn’t a nori pairing code.")
        case "Newer": return L("Update nori to pair.")
        case "Older": return L("Update nori on the other device.")
        case "MissingKey": return LF("Update nori on %@ and reconnect it before merging.", server ?? "")
        case "MergeUnconfirmed": return L("Merge not confirmed. Check your devices before trying again.")
        case "Expired": return showing ? L("This code expired.") : L("This code expired. Make a new one.")
        case "AlreadyPaired": return L("Already paired.")
        case "Gone": return L("This code no longer works.")
        case "Tampered": return L("That didn’t match. Still waiting.")
        case "Spent": return L("This code was already used.")
        case "Server": return syncRefused(server ?? "")
        case "SyncOff": return L("To pair, turn on “Use a sync server”.")
        case "NoDevice": return LF("Not found on %@. Use the same server on both.", server ?? "")
        case "WrongCode": return L("Wrong code. Try the new one.")
        default: return ""
        }
    }
    static var syncProfile: String { L("Sync this profile") }
    static func syncProfileOffTitle(_ name: String) -> String { LF("Stop syncing %@?", name) }
    static var syncProfileOffText: String { L("Keep it on your other devices?") }
    static var syncProfileOffRemove: String { L("Remove there") }
    static var syncProfileOffKeep: String { L("Keep there") }
    static var syncAddressTitle: String { L("Use this address on all devices?") }
    static var syncAddressText: String { L("Otherwise they keep their own.") }
    static var syncAddressAll: String { L("All devices") }
    static var syncAddressHere: String { L("This device only") }
    static var syncRemoveEverywhere: String { L("It’s removed from all your devices.") }
    static var syncMergeTitle: String { L("The same account?") }
    static var syncMerge: String { L("Merge") }
    static var syncKeepBoth: String { L("Keep both") }
    static func shelf(_ key: String) -> String {
        switch key {
        case "mixes": return L("For you")
        case "top": return L("Top result")
        case "newest": return L("Recently added")
        case "newReleases": return L("New releases")
        case "recent": return L("Recently played")
        case "frequent": return L("Most played albums")
        case "topSongs": return L("Most played songs")
        case "starred": return L("Favorite albums")
        case "random": return L("Random")
        case "artists": return L("Artists")
        case "albums": return L("Albums")
        case "songs": return L("Songs")
        case "playlists": return L("Playlists")
        case "myPlaylists": return L("My playlists")
        case "sharedPlaylists": return L("Shared playlists")
        case "genres": return L("Genres")
        case "decades": return L("Decades")
        case "folders": return L("Folders")
        case "active": return L("Downloading")
        case "queued": return L("Waiting")
        case "failed": return L("Failed")
        case "stored": return L("Downloaded")
        case "queue": return L("Up next")
        case "similar": return L("Similar artists")
        default: return ""
        }
    }

    /// A "For you" mix by its `MixName` code.
    /// A built-in smart playlist by its `SmartBuiltin` code.
    static func smart(_ code: Int) -> String {
        [L("Most played"), L("Recently played"), L("Recently added"), L("Never played"), L("Top rated"),
         L("Forgotten favorites"), L("Long tracks")][safe: code] ?? L("Smart playlist")
    }

    static func mix(_ code: Int) -> String {
        [L("Favorites"), L("Quick picks"), L("Discover"), L("Rewind"), L("Listen again"), L("Top songs")][safe: code] ?? ""
    }

    /// A long list's order, by the name the core keeps it under: album orders by `AlbumSort::name`,
    /// song orders by `browse::song_sorts` name, Library > All's by `LibrarySort::name`, a playlist's songs'
    /// by `PlaylistSongSort::name`.
    static func sort(_ name: String) -> String {
        switch name {
        case "favorite": return L("Favorites")
        case "alphabeticalByName": return L("Title")
        case "name": return L("Name")
        case "songs": return L("Songs")
        case "decade": return L("Decade")
        case "alphabeticalByArtist", "artistRows", "ARTIST", "artist": return L("Artist")
        case "newest", "ADDED", "added": return L("Added")
        case "recent", "RECENT": return L("Played")
        case "frequent", "PLAYS": return L("Most played")
        case "byYear", "YEAR": return L("Year")
        case "newReleases": return L("New releases")
        case "random": return L("Random")
        case "TITLE", "title": return L("Title")
        case "ALBUM", "album": return L("Album")
        case "LONGEST": return L("Longest")
        case "ORIGINAL": return L("Folder order")
        case "length": return L("Length")
        case "custom": return L("Custom order")
        default: return name
        }
    }

    /// A running download's line: "45% · 1.2 MB/s · 0:30 left", each part only when known.
    static func downloading(percent: Int, speed: Int, left: Int) -> String {
        var bits: [String] = [percent >= 0 ? LF("%lld%%", percent) : L("Downloading")]
        if speed > 0 { bits.append(Fmt.bytes(speed) + L("/s")) }
        if left >= 0 { bits.append(LF("%@ left", Fmt.clock(ms: left * 1000))) }
        return bits.joined(separator: " · ")
    }

    /// The Downloads page's card (`work_json`): what works on what as its title, and the line under it.
    static func work(_ w: [String: Any]) -> (title: String, line: String) {
        let n = { (key: String) in w[key] as? Int ?? 0 }
        let text = { (key: String) in w[key] as? String ?? "" }
        let left = n("eta") < 0 ? "" : n("eta") < 60 ? LF("%lld s left", n("eta")) : LF("%@ left", Fmt.clock(ms: n("eta") * 1000))
        let join = { (bits: [String]) in bits.filter { !$0.isEmpty }.joined(separator: " · ") }
        guard text("stage") == "download" else {
            let title = n("lyrics") > 0 ? LF("Finding lyrics for %@…", songs(n("lyrics")))
                : n("analysing") > 0 ? LF("Analyzing %@…", songs(n("analysing"))) : LF("Detecting beats for %@…", songs(n("beats")))
            let analysing = n("lyrics") > 0 && n("analysing") > 0 ? LF("%lld to analyze", n("analysing")) : ""
            let beats = (n("lyrics") > 0 || n("analysing") > 0) && n("beats") > 0 ? LF("%lld for beat detection", n("beats")) : ""
            return (title, join([analysing, beats, left]))
        }
        let of = LF("%lld of %lld", n("position"), n("total"))
        switch n("notice") {
        case 0: return (L("Waiting for a network"), of)
        case 1: return (LF("Downloading “%@”", text("song")), join([text("artist"), left]))
        case 2: return (L("Downloading 1 song"), join([text("song"), text("artist"), left]))
        default:
            guard !text("album").isEmpty else { return (LF("Downloading %@", of), join([text("song"), left])) }
            return (LF("Downloading “%@”", text("album")), join([of, text("song"), left]))
        }
    }

    /// A built-in equalizer curve by its `PresetKind` code.
    static func preset(_ code: Int) -> String {
        [L("Flat"), L("Bass boost"), L("Bass cut"), L("Treble boost"), L("Treble cut"), L("Vocal boost"), L("Loudness"),
         L("Small speakers")][safe: code] ?? ""
    }

    static func songs(_ n: Int) -> String { LP("songs", n, "%d song", "%d songs") }
    static func releases(_ n: Int) -> String { LP("releases", n, "%d release", "%d releases") }
    /// A list head's "12 songs · 48:10".
    static func listCaption(_ n: Int, _ seconds: Int) -> String { songs(n) + " · " + Fmt.clock(ms: seconds * 1000) }
    /// An artist's shelf by its `ReleaseKind` code.
    static func release(_ kind: Int) -> String {
        switch kind {
        case 0: return albumsTitle
        case 1: return L("EPs")
        case 2: return L("Singles")
        case 3: return L("Live")
        case 4: return L("Compilations")
        case 5: return L("Soundtracks")
        case 6: return L("Remixes")
        default: return L("Others")
        }
    }
    static func albums(_ n: Int) -> String { LP("albums", n, "%d album", "%d albums") }

    static func note(_ code: Int32, _ count: Int, _ detail: String = "") -> String? {
        switch code {
        case NORI_NOTE_QUEUED_NEXT: return L("Playing next")
        case NORI_NOTE_QUEUED_LAST: return L("Added to queue")
        case NORI_NOTE_ASKED: return LF("Asked the host for “%@”", detail)
        case NORI_NOTE_NOTHING_TO_PLAY: return L("Nothing to play")
        case NORI_NOTE_SONGS_FAILED: return failure(Int32(clamping: count), detail, during: couldNotLoadSongs)
        case NORI_NOTE_NOTHING_TO_PUT_BACK: return L("Nothing to put back")
        case NORI_NOTE_DOWNLOADING: return count == 0 ? L("No new songs to download.") : LF("Downloading %@", songs(count))
        case NORI_NOTE_DOWNLOAD_FAILED: return failure(Int32(clamping: count), detail, during: couldNotDownload)
        case NORI_NOTE_STAR_FAILED: return failure(Int32(clamping: count), detail, during: L("Could not change the favorite"))
        case NORI_NOTE_INDEXING: return L("Filling the offline index…")
        case NORI_NOTE_INDEXED: return LF("Offline index: %@", songs(count))
        case NORI_NOTE_INDEX_STOPPED: return failure(Int32(clamping: count), detail, during: L("The offline index stopped"))
        case NORI_NOTE_CURVE_FAILED: return failure(Int32(clamping: count), detail, during: couldNotFetchCurve)
        default: return nil
        }
    }

    static var waitingForServer: String { L("Waiting for the server…") }

    static func playbackError(_ kind: Int32) -> String {
        switch kind {
        case NORI_PLAYBACK_OUTPUT: return L("The audio output could not play.")
        case NORI_PLAYBACK_NETWORK: return L("Could not reach the server to play this song.")
        case NORI_PLAYBACK_SOURCE: return L("Could not read this song from its source.")
        case NORI_PLAYBACK_AUDIO: return L("This song’s audio is unsupported or damaged.")
        case NORI_PLAYBACK_MISSING: return L("This song could not be found.")
        case NORI_PLAYBACK_SIGN_IN: return L("Sign in to play.")
        case NORI_PLAYBACK_OTHER: fallthrough
        default: return L("This song could not be played.")
        }
    }

    static var couldNotLoadSongs: String { L("Could not load the songs") }
    static var couldNotDownload: String { L("Could not download") }
    static var couldNotAddToPlaylist: String { L("Could not add to the playlist") }
    static var couldNotCreatePlaylist: String { L("Could not create the playlist") }
    static var editPlaylist: String { L("Edit playlist") }
    static var playlistSaved: String { L("Playlist saved") }
    static var couldNotEditPlaylist: String { L("Could not edit the playlist") }
    static var couldNotDeletePlaylist: String { L("Could not delete the playlist") }
    static var couldNotFetchCurve: String { L("Could not fetch the sound curve") }
    static var couldNotApplyCurve: String { L("Could not apply the sound curve") }
    static var couldNotUpdateAutoEQ: String { L("Could not download the AutoEQ list") }

    static func failure(_ error: BridgeFailure, during action: String) -> String {
        guard let code = error.code else { return action }
        return failure(code, error.detail, during: action)
    }

    private static func failure(_ code: Int32, _ detail: String?, during action: String) -> String {
        let cause = code == NORI_LOGIN_NOT_SUBSONIC ? L("The server returned an invalid response.") : failure(code, detail)
        return LF("%@. %@", action, cause)
    }

    static func downloadFailure(_ kind: Int32, _ detail: String?) -> String {
        switch kind {
        case NORI_DOWNLOAD_AUTHENTICATION: return L("Sign in again to download.")
        case NORI_DOWNLOAD_FORBIDDEN: return L("This account cannot download this song.")
        case NORI_DOWNLOAD_NOT_FOUND: return L("This song could not be found.")
        case NORI_DOWNLOAD_NETWORK: return L("Could not reach the server to download.")
        case NORI_DOWNLOAD_TIMEOUT: return L("The download timed out.")
        case NORI_DOWNLOAD_STORAGE: return L("Could not save the download.")
        case NORI_DOWNLOAD_HTTP: return failure(NORI_LOGIN_HTTP, detail, during: couldNotDownload)
        default: return couldNotDownload
        }
    }

    /// A failure code from login or a page read.
    static func failure(_ code: Int32, _ detail: String?) -> String {
        switch code {
        case NORI_LOGIN_INCOMPLETE: return L("The server's address and a user name, please.")
        case NORI_LOGIN_NOT_FOUND: return L("Server not found. Check the address.")
        case NORI_LOGIN_UNREACHABLE: return L("Nothing is answering at that address. Is the port right, and is the server running?")
        case NORI_LOGIN_TIMEOUT: return L("The server did not answer in time.")
        case NORI_LOGIN_CERTIFICATE: return L("The server's certificate was not accepted.")
        case NORI_LOGIN_IO:
            if let detail, !detail.isEmpty { return detail }
            return L("The network request failed.")
        case NORI_LOGIN_HTTP:
            guard let detail, !detail.isEmpty else { return L("The server returned an HTTP error.") }
            return LF("The server returned %@.", detail)
        case NORI_ERROR_NO_FILTERS: return L("The sound curve has no usable filters.")
        case NORI_LOGIN_PASSWORD: return L("Wrong user name or password.")
        case NORI_LOGIN_FORBIDDEN: return L("This user is not allowed to do that.")
        case NORI_ERROR_PLAYLIST_READ_ONLY: return L("This playlist is read-only for your account.")
        case NORI_ERROR_PLAYLIST_CHANGED: return L("This playlist changed. Reopen it and try again.")
        case NORI_ERROR_LIBRARY_UNCONFIRMED: return L("The device with the files didn’t confirm the change.")
        case NORI_LOGIN_NOT_SUBSONIC: return L("That address answered, but not as expected. Check the URL (and any reverse-proxy path).")
        case NORI_LOGIN_DATABASE:
            guard let detail, !detail.isEmpty else { return L("Could not access the database.") }
            return LF("Database error. %@", detail)
        case NORI_LOGIN_CLEARTEXT: return L("Cleartext HTTP was refused; use https://")
        case NORI_LOGIN_METERED: return L("This server is set to Wi-Fi only.")
        case NORI_LOGIN_PROXY: return L("The proxy is host:port, SOCKS5 only. Its login goes in its user and password fields.")
        case NORI_LOGIN_PROXY_UNREACHABLE: return L("The proxy is not answering. Check its address, and that it is running.")
        case NORI_LOGIN_PROXY_LOGIN: return L("The proxy did not accept the login. Check its user and password.")
        case NORI_LOGIN_PROXY_NO_ROUTE: return L("The proxy could not reach the server. Check the server's address.")
        default:
            if let detail, !detail.isEmpty { return detail }
            return L("The request could not be completed.")
        }
    }

    /// The settings this client shows by section, in its order, with their labels: the other clients' sections
    /// (`SectionId` in `crates/settings/src/settings_pages.rs`) in Android's words. One with no settings here
    /// is empty.
    static var settings: [(id: String, section: String, rows: [(name: String, label: String)])] {
        [
            ("Between", L("Between songs"), [
                ("autoMix", L("AutoMix")),
                ("crossfadeSec", L("Crossfade")),
                ("crossfadeKeepAlbums", L("Keep albums gapless")),
            ]),
            ("Autoplay", L("Autoplay"), [
                ("autoFill", L("When the queue ends")),
                ("autoFillBasis", L("Choose by")),
                ("autoFillRemote", L("Include remote songs")),
                ("autoFillLive", L("Include live songs")),
            ]),
            ("Queue", L("Queue"), [
                ("skipExplicit", L("Skip explicit songs")),
            ]),
            ("Equalizer", equalizer, []),
            ("Effects", L("Effects"), [
                ("headphoneSound", L("Headphone sound")),
                ("compressor", L("Compressor")),
            ]),
            ("Volume", volume, [
                ("replayGain", L("Volume leveling")),
                ("loudnessLevel", L("Level")),
            ]),
            ("Output", output, [
                ("profilePerOutput", L("Remember sound per device")),
                ("mono", L("Mono")),
                ("limiter", L("Limiter")),
            ]),
            ("Display", L("Display"), [
                ("lyricsAutoSync", L("Sync lyrics automatically")),
                ("lyricsSweep", L("Prefer highlighting")),
                ("lyricsTranslation", L("Show translations")),
            ]),
            ("Sources", L("Online lyrics"), [
                ("lyricsOnline", L("Find missing lyrics online")),
            ]),
            ("Lists", L("Song actions"), [
                ("swipeRight", L("Swipe right")),
                ("swipeLeft", L("Swipe left")),
            ]),
            ("Search", search, []),
            ("Online", L("Online services"), [
                ("thirdPartyLookups", L("Look things up online")),
                ("similarListenBrainz", L("Similar music from ListenBrainz")),
                ("updateImports", L("Sync imported playlists")),
            ]),
            ("Devices", L("Other devices"), [
                ("remoteControl", L("Remote control and Jams")),
            ]),
            ("Downloads", downloads, [
                ("bridgeOffline", L("Play downloads when offline")),
            ]),
            ("Storage", L("Storage"), []),
        ]
    }

    /// The line under a setting, as Android's: what it shares with an online service.
    static func settingDetail(_ name: String) -> String? {
        name == "similarListenBrainz" ? L("Shares artist and song names") : nil
    }

    static var themeSection: String { L("Theme") }
    static var layoutSection: String { L("Layout") }

    // Screens. Android's strings.xml where it has the phrase; the rest are this client's own (servers,
    // the offline index, the downloads line).
    static var home: String { L("Home") }
    static var library: String { L("Library") }
    static var search: String { L("Search") }
    static var settingsTitle: String { L("Settings") }
    static var playlists: String { L("Playlists") }
    static var artists: String { L("Artists") }
    static var albumsTitle: String { L("Albums") }
    static var songsTitle: String { L("Songs") }
    static var genres: String { L("Genres") }
    static var folders: String { L("Folders") }
    static var stations: String { L("Radio") }
    static var newStation: String { L("New station") }
    static var streamUrl: String { L("Stream URL") }
    static var noStations: String { L("No stations yet") }
    static var live: String { L("Live") }
    static var favorites: String { L("Favorites") }
    static var smartPlaylists: String { L("Smart playlists") }
    static var downloaded: String { L("Downloaded") }
    static var downloads: String { L("Downloads") }
    static var saveAsPlaylist: String { L("Save as playlist") }
    static var newMix: String { L("New mix") }
    static var instantMix: String { L("Instant mix") }
    static var downloadEverything: String { L("Download everything") }
    /// A page's download glyph by its act: all, the missing ones, removal, or stop.
    static func downloadEntry(_ act: Int, _ n: Int) -> String {
        switch act {
        case 1: return downloadOther(n)
        case 2: return removeDownloads
        case 3: return L("Stop download")
        default: return download
        }
    }
    static var continueLabel: String { L("Continue") }
    static var resume: String { L("Resume") }
    /// The offered queue's line: "Artist · 3 of 12".
    static func offerPlace(_ artist: String, _ at: Int, _ of: Int) -> String { LF("%@ · %lld of %lld", artist, at, of) }
    static var downloadsRun: String { L("Downloads run while nori is open or playing.") }
    static var searchHint: String { L("Songs, albums, artists") }
    /// The search's first chip: every kind.
    static var searchAll: String { L("All") }
    static var nothingPlaying: String { L("Nothing playing") }
    /// A song's album as the player names it: Single for one that has none but a release to open.
    /// A song's title as shown: some uploads have a blank one.
    static func title(_ name: String) -> String { name.trimmingCharacters(in: .whitespaces).isEmpty ? L("Untitled") : name }
    static func album(_ name: String, id: String) -> String { name.isEmpty && !id.isEmpty ? L("Single") : name }
    static var lookingForLyrics: String { L("Looking for lyrics…") }
    static var noLyrics: String { L("No lyrics for this song") }
    static var lyricsFailed: String { L("Could not look up lyrics") }
    static var noServer: String { L("No profile yet") }
    static var noServerDetail: String { L("Add one in Settings → Profiles.") }
    /// Why the profile in use did not open: its data could not be read (the core's word), or what was said.
    static func unopened(kind: String, said: String) -> String {
        switch kind {
        case "storage": return L("Could not access the local database.")
        case "repairing": return L("nori’s data is being repaired. Try again in a moment.")
        case "noProvider": return L("This profile’s plugin isn’t installed here.")
        default: return said
        }
    }
    static var tryAgain: String { L("Try Again") }
    static var couldNotLoad: String { L("Could not load this page") }
    static var offline: String { L("You're offline") }
    static var offlineDetail: String { L("Connect to the internet to see this page. Downloaded songs still play.") }

    /// What an empty page says for a failed read: the network being gone is not a page that is broken.
    static func pageFailure(_ code: Int32, _ detail: String?) -> (title: String, detail: String) {
        switch code {
        case NORI_LOGIN_NOT_FOUND, NORI_LOGIN_UNREACHABLE, NORI_LOGIN_TIMEOUT: return (offline, offlineDetail)
        default: return (couldNotLoad, failure(code, detail))
        }
    }
    static var nothingHere: String { L("Nothing here yet") }
    static var playNext: String { L("Play next") }
    static var addToQueue: String { L("Add to queue") }
    static var favorite: String { L("Favorite") }
    static var unfavorite: String { L("Unfavorite") }
    static var download: String { L("Download") }
    static func downloadOther(_ n: Int) -> String { LF("Download the other %lld", n) }
    static var removeDownloads: String { L("Remove downloads") }
    static func removeDownloaded(_ n: Int) -> String { LF("Remove the %lld downloaded", n) }
    static func removeDownloadsTitle(_ n: Int) -> String { LP("remove_downloads_title", n, "Remove the download?", "Remove %d downloads?") }
    static func removeDownloadsNote(_ n: Int) -> String { LP("remove_downloads_text", n, "It no longer plays offline.", "They no longer play offline.") }
    static func downloadsRemoved(_ n: Int) -> String { LP("said_downloads_removed", n, "Removed %d download", "Removed %d downloads") }
    static var addToFavorites: String { L("Add to favorites") }
    static var removeFromFavorites: String { L("Remove from favorites") }
    static var play: String { L("Play") }
    static var shuffle: String { L("Shuffle") }
    static var servers: String { L("Profiles") }
    static var thisProfile: String { L("This profile") }
    static var none: String { L("None") }
    static var addServer: String { L("Add profile") }
    static var newGroup: String { L("New group") }
    static var moveToGroup: String { L("Move to group") }
    static var noGroup: String { L("No group") }
    static var showProfiles: String { L("Show profiles") }
    static var showSources: String { L("Show source badges") }
    static var hideSources: String { L("Hide sources") }
    static var hideProfiles: String { L("Hide profiles") }
    static var edit: String { L("Edit") }
    static var groupEmpty: String { L("No profiles yet") }
    static var profileIcon: String { L("Icon") }
    /// What `icon` is called on the picker: the letter, the provider's (`provider`), or the face.
    static func profileIconName(_ icon: ProfileIcon, provider: String) -> String {
        switch icon {
        case .letter: return L("Letter")
        case .provider: return provider
        case .sing: return L("Singing")
        case .surprise: return L("Surprised")
        case .talking: return L("Talking")
        case .lookUp: return L("Looking up")
        case .satisfied: return L("Smiling")
        case .think: return L("Thinking")
        case .picture: return L("Your picture")
        }
    }
    static var choosePicture: String { L("Choose picture") }
    static var removePicture: String { L("Remove picture") }
    /// Why a picture picked for a profile's circle wasn't taken, by `nori_ios_profile_picture`'s code.
    static func pictureError(_ code: Int32) -> String {
        switch code {
        case 1: return L("That picture is too large")
        case 2: return L("nori can’t read that picture")
        default: return L("The picture couldn’t be saved")
        }
    }
    static var libraryElsewhere: String { L("On another device") }
    static var waitingForFiles: String { L("These files are on another device. Open nori there.") }
    static var profileWaitsNoPlugins: String { L("Plays from a plugin, which can’t run here") }
    static func forgetServer(_ name: String) -> String { LF("Forget %@?", name) }
    static var profilesUnsaved: String { L("Could not save the profiles.") }
    static var forgetServerNote: String { L("Its downloads stay on this iPhone until you add it again.") }
    static var forget: String { L("Forget") }
    static var rename: String { L("Rename") }
    static var renameServer: String { L("Rename server") }
    static var scrobbling: String { L("Scrobbling") }
    static var scrobblingNote: String { L("Plays go to each one that’s on, whatever this profile plays from.") }
    static func scrobbler(_ kind: String) -> String {
        ["listenbrainz": "ListenBrainz", "librefm": "Libre.fm", "lastfm": "Last.fm"][kind] ?? kind
    }
    static func addScrobbler(_ kind: String) -> String { LF("Add %@", scrobbler(kind)) }
    static func scrobblerHint(_ kind: String) -> String {
        [
            "listenbrainz": L("Address: empty for ListenBrainz; Maloja, Koito: their ListenBrainz API address."),
            "librefm": L("The password signs in once; only the session is kept. Address: empty for Libre.fm; another GNU FM server: its API address."),
            "lastfm": L("The key and secret are from last.fm/api/account/create. Then you allow nori on Last.fm."),
        ][kind] ?? ""
    }
    static var addScrobblerTitle: String { L("Add a scrobbler") }
    /// The profile's own server, first among where its plays go.
    static let scrobblerServer = "OpenSubsonic"
    static var scrobblerBuiltIn: String { L("Built in") }
    /// What an account costs, where it does.
    static func scrobblerCost(_ kind: String) -> String? { kind == "lastfm" ? L("Needs Last.fm Pro") : nil }
    static func scrobblerHelp(_ kind: String) -> String { kind == "lastfm" ? L("Get an API key") : L("Get your token") }
    static func scrobblerContinue(_ kind: String) -> String { LF("Continue on %@", scrobbler(kind)) }
    static func scrobblerAllow(_ kind: String) -> String { LF("Allow nori on %@ in Safari, then come back and tap Done.", scrobbler(kind)) }
    /// What a field adding a scrobbling account asks.
    static func scrobblerField(_ id: String) -> String {
        ["token": L("User token"), "apiKey": L("API key"), "secret": L("Shared secret"), "user": user, "password": password, "address": L("Address (optional)")][id] ?? id
    }
    static var add: String { L("Add") }
    static var done: String { L("Done") }
    static var save: String { L("Save") }
    static var user: String { L("User") }
    static var password: String { L("Password") }
    static var connect: String { L("Connect") }
    static var connecting: String { L("Connecting…") }
    /// A kind of profile's words (the core's providers, by the name the settings store them under):
    /// what it is called, what it plays from (the welcome's line), what adding one does, and the login page's
    /// button. The only words a provider needs here.
    struct ProviderWords {
        let name: String
        let about: String
        let note: String
        let add: String
    }

    static func provider(_ kind: String) -> ProviderWords {
        switch kind {
        case "jellyfin":
            return ProviderWords(name: "Jellyfin", about: L("Music on your Jellyfin server"), note: L("Leave user and password blank for Quick Connect."), add: connect)
        case "subsonic":
            return ProviderWords(name: "OpenSubsonic", about: L("Navidrome and other servers"), note: L("Navidrome, octo-fiesta or any Subsonic server"), add: connect)
        case "local":
            return ProviderWords(name: L("Local files"), about: L("Songs copied to nori"), note: L("Copy songs to nori in Finder or iTunes: they show up here."), add: L("Add"))
        case "group":
            return ProviderWords(name: L("Group"), about: "", note: "", add: newGroup)
        default:
            // A plugin's kind.
            return ProviderWords(name: L("Plugin"), about: "", note: "", add: connect)
        }
    }
    // The first run: the welcome, then the questions once its first profile is in (nori-settings setup.rs).
    static var welcomeTitle: String { L("Welcome to nori") }
    static var welcomeWhere: String { L("Where's your music?") }
    static var setupBack: String { L("Back") }
    static var setupSkip: String { L("Skip") }
    static var setupStart: String { L("Start listening") }
    /// A first-run question's title, by its name in the core. `phoneSetupStep` adds mobile data's.
    static func setupStep(_ step: String) -> String {
        switch step {
        case "Listening": return L("Between songs")
        case "Pair": return syncPair
        case "Online": return L("Online extras")
        default: return L("Make it yours")
        }
    }
    /// A first-run answer's name and the line under it, by its name in the core.
    static func setupAnswer(_ answer: String) -> (name: String, line: String) {
        switch answer {
        case "NoMixing": return (L("No mixing"), L("Songs play whole, one after another"))
        case "AutoMix": return (L("AutoMix"), L("Blends each song into the next, on the beat"))
        default: return (L("DJ"), L("Loops, tempo bends and drops, like a DJ"))
        }
    }
    static var serverUrl: String { L("Server URL") }
    static var advanced: String { L("Advanced") }
    static var hideAdvanced: String { L("Hide advanced") }
    /// A part of the login form (nori_ios_form_fields' `group`).
    static func formGroup(_ group: String) -> String {
        switch group {
        case "profile": return L("Profile")
        case "server": return L("Server")
        case "account": return L("Account")
        case "security": return L("Security")
        default: return L("Network")
        }
    }
    static var name: String { L("Name") }
    static var optional: String { L("Optional") }
    static var secondAddress: String { L("Second address") }
    static var secondAddressHint: String { L("Used when the first one doesn’t respond.") }
    static var secondAddressPlaceholder: String { L("https://music.example.com") }
    static var apiKey: String { L("API key") }
    static var apiKeyHint: String { L("Replaces user and password. OpenSubsonic servers only.") }
    static var proxy: String { L("Proxy") }
    static var proxyNone: String { L("None") }
    static var proxyAddress: String { L("SOCKS5 address (host:port)") }
    static var proxyUser: String { L("User (optional)") }
    static var proxyRemove: String { L("Remove proxy") }
    static var extraHeaders: String { L("HTTP headers") }
    static var extraHeadersHint: String { L("One per line, as Name: value.") }
    static var headerPlaceholder: String { L("Name: value") }
    /// How many extra headers are set.
    static func headers(_ n: Int) -> String { n == 0 ? proxyNone : LP("extra_header_count", n, "%d header", "%d headers") }
    static var legacyAuth: String { L("Legacy authentication") }
    static var legacyAuthHint: String { L("Sends the password instead of a token. Set automatically when the server requires it.") }
    static var selfSigned: String { L("Self-signed certificate") }
    static var selfSignedHint: String { L("Accepts this server’s own certificate. Not needed for installed certificates.") }
    static var clientCert: String { L("Client certificate") }
    static var clientCertImported: String { L("Imported") }
    static var clientCertPassword: String { L("Its password") }
    static var clientCertReplace: String { L("Replace certificate") }
    static var clientCertRemove: String { L("Remove certificate") }
    /// Why a client certificate was not taken (a NORI_CERT_ code).
    static func certError(_ code: Int32) -> String {
        switch code {
        case NORI_CERT_FILE: return L("The file can’t be read.")
        case NORI_CERT_WRITE_FILE: return L("The client certificate could not be saved.")
        case NORI_CERT_PASSWORD: return L("The password doesn’t open this certificate.")
        case NORI_CERT_UNSUPPORTED: return L("This certificate is encrypted in a way nori doesn’t read.")
        default: return L("This isn’t a .p12 certificate with its key.")
        }
    }
    /// Why the proxy's sheet's fields are not a proxy (a NORI_PROXY_ code).
    static func proxyError(_ code: Int32) -> String {
        switch code {
        case NORI_PROXY_NOT_SOCKS5: return L("Only SOCKS5 proxies work here.")
        case NORI_PROXY_PORT: return L("The proxy’s port is a number from 1 to 65535.")
        case NORI_PROXY_LOGIN: return L("The proxy’s login goes in its user and password fields, and a password needs a user.")
        default: return L("The proxy needs a host: a name or an IP address.")
        }
    }
    static var equalizer: String { L("Equalizer") }
    static var presets: String { L("Presets") }
    static var graphic: String { L("Graphic") }
    static var parametric: String { L("Parametric") }
    static var bandFilter: String { L("Filter type") }
    static var bandChannel: String { L("Audio channel") }
    static var removeBand: String { L("Remove the band") }
    static var narrower: String { L("Narrower") }
    static var wider: String { L("Wider") }
    static var eqHintGraphic: String { L("Drag a point up or down.") }
    static var eqHintParametric: String { L("Drag a band to move it, or touch the curve to add one.") }
    /// A parametric band's kind by its `EqKind` ordinal.
    static func bandKind(_ k: Int) -> String {
        [L("Peak"), L("Low shelf"), L("High shelf"), L("Low pass"), L("High pass"), L("Band pass"), L("Notch"), L("All pass"),
         L("Low shelf (slope)"), L("High shelf (slope)")][safe: k] ?? ""
    }
    /// Which side a band is heard on, by its `BandChannel` ordinal.
    static func bandSide(_ c: Int) -> String { [L("Both sides"), L("Left only"), L("Right only")][safe: c] ?? "" }
    /// The chosen band in a line: "125  +11.0 dB", a parametric one with its kind, width and side.
    static func eqBand(_ label: String, _ value: String, kind: Int?, width: String, side: Int, usesGain: Bool) -> String {
        guard let kind = kind else { return LF("%@  %@ dB", label, value) }
        let gain = usesGain ? LF("  %@ dB", value) : ""
        let w = kind >= 8 ? L("slope") : "Q"
        return LF("%@%@  ·  %@  ·  %@ %@  ·  %@", label, gain, bandKind(kind), w, width, bandSide(side).lowercased())
    }
    static var on: String { L("On") }
    static var off: String { L("Off") }
    static var refreshIndex: String { L("Refresh the offline index") }
    static var about: String { L("About") }
    static var version: String { L("Version") }
    static var streamed: String { L("Streamed music") }
    static var appearance: String { L("Appearance") }
    static var season: String { L("Season") }
    static var homeRows: String { L("Home rows") }
    static var holdToMove: String { L("Hold a row to move it") }
    /// A Home row by the name the core gives it.
    static func homeRow(_ name: String) -> String {
        switch name {
        case "Playlists": return L("Playlists")
        case "Recent": return L("Recently played")
        case "Newest": return L("Recently added")
        case "NewReleases": return L("New releases")
        case "Frequent": return L("Most played albums")
        case "TopSongs": return L("Most played songs")
        case "Random": return L("Random")
        case "Starred": return L("Favorite albums")
        default: return L("Favorite albums")
        }
    }
    static var followSeasons: String { L("Follow the seasons") }
    /// A mode of the `theme` setting.
    static func mode(_ value: String) -> String {
        switch value {
        case "LIGHT": return L("Day")
        case "DARK": return L("Night")
        case "MIDNIGHT": return L("Midnight")
        default: return L("System")
        }
    }

    // The settings' groups, from Android's strings.xml (settings_group_*).
    static var groupPlaying: String { L("Playback") }
    static var groupPlayingSummary: String { L("Transitions, queue and autoplay") }
    static var groupSoundSummary: String { L("Equalizer, effects and output") }
    static var lookSummary: String { L("Theme and layout") }
    static var groupLyricsSummary: String { L("Display and sources") }
    static var groupLibrarySummary: String { L("Lists and search") }
    static var groupAboutSummary: String { L("Version, licenses") }
    /// A season by the core's number (0 spring to 3 winter).
    static var seasons: [(String, String)] { [(L("Spring"), "春"), (L("Summer"), "夏"), (L("Autumn"), "秋"), (L("Winter"), "冬")] }

    // What controls drawn as glyphs say to VoiceOver, from Android's strings.xml.
    static var pause: String { L("Pause") }
    static var next: String { L("Next") }
    static var previous: String { L("Previous") }
    static var close: String { L("Close") }
    static var more: String { L("More") }
    static var less: String { L("Less") }
    /// A page an artist's about part links to, by its own name (the core's `lastFm`, `musicBrainz`).
    static func link(_ page: String) -> String { page == "lastFm" ? "last.fm" : "MusicBrainz" }
    static var lyrics: String { L("Lyrics") }
    static var repeatMode: String { L("Repeat") }
    static var sort: String { L("Sort") }
    static var output: String { L("Output") }

    // History and the listening stats, from Android's strings.
    static var listeningStats: String { L("Listening stats") }
    static var clearHistory: String { L("Clear history") }
    static var listening: String { L("Listening") }
    static var whenYouListen: String { L("When you listen") }
    static var topSongs: String { L("Top songs") }
    static var topArtists: String { L("Top artists") }
    static var topAlbums: String { L("Top albums") }
    static var topGenres: String { L("Top genres") }
    /// A listening stats choice, by the core's name (`StatsPeriod`, `StatsSource`).
    static func statsChoice(_ name: String) -> String {
        ["Week": L("Week"), "Month": L("Month"), "Year": L("Year"), "AllTime": L("All time"), "Device": L("This device"), "ServerAccount": L("All devices")][name] ?? name
    }
    static func statsDuration(_ ms: Int, estimated: Bool) -> String {
        if estimated && ms <= 0 { return "" }
        let seconds = max(0, ms / 1_000)
        let duration = Duration.seconds(seconds < 60 ? seconds : seconds / 60 * 60)
        let units: Set<Duration.UnitsFormatStyle.Unit> = seconds < 60 ? [.seconds] : [.hours, .minutes]
        let text = duration.formatted(.units(allowed: units, width: .narrow).locale(Locale(identifier: Say.lang)))
        return (estimated ? "≈" : "") + text
    }
    /// What the server account's figures are, or why they are missing or old (the core's `ServerHistory`).
    static func statsServerNote(_ h: String?) -> String {
        switch h {
        case "Recent": return L("Only recent account history is available. Time is estimated from known song lengths.")
        case "SignInRequired": return L("Sign in to see listening history across devices.")
        case "Unsupported": return L("This source doesn’t share listening history across devices.")
        case "Failed": return L("Couldn’t load your account’s listening history.")
        case "Unreached": return L("Your server didn’t answer. Showing the plays fetched before.")
        case "Unavailable": return L("Your server doesn’t share listening history. It needs Navidrome 0.59 or later and a password login.")
        default: return L("Navidrome counts plays since version 0.59. Time is estimated from known song lengths.")
        }
    }
    /// "Most around 21:00, mostly on Fridays".
    static func statsHabit(hour: Int, weekday: Int?) -> String {
        let days = [L("Mondays"), L("Tuesdays"), L("Wednesdays"), L("Thursdays"), L("Fridays"), L("Saturdays"), L("Sundays")]
        guard let d = weekday, days.indices.contains(d) else { return LF("Most around %lld:00", hour) }
        return LF("Most around %lld:00, mostly on %@", hour, days[d])
    }
    /// What a number of the listening stats counts, by the core's `StatKind`.
    static func statKind(_ kind: String) -> String {
        ["Songs": L("songs"), "Artists": L("artists"), "Albums": L("albums"), "Skips": L("skips"), "ActiveDays": L("active days"), "DayStreak": L("day streak")][kind] ?? kind
    }

    // The queue, from Android's strings.xml.
    static var queue: String { L("Queue") }
    static var history: String { L("History") }
    static var upNext: String { L("Playing next") }
    static func queueFrom(_ album: String) -> String { LF("From %@", album) }
    /// What plays next in the queue: "8 songs · 32:10", the length only when known; nothing for no songs.
    static func queueNext(_ n: Int, seconds: Int) -> String? {
        guard n > 0 else { return nil }
        return seconds > 0 ? "\(songs(n)) · \(Fmt.clock(ms: seconds * 1000))" : songs(n)
    }
    static var clear: String { L("Clear") }
    static func previousQueue(_ n: Int) -> String { "\(L("Previous queue")) · \(songs(n))" }
    static var restoreQueue: String { L("Restore") }
    static var remove: String { L("Remove") }
    static var undo: String { L("Undo") }
    static func queueRemoved(_ title: String) -> String { LF("Removed “%@”", title) }
    static func queueCleared(_ count: Int) -> String { LP("queue_cleared", count, "Cleared %d song", "Cleared %d songs") }

    // About, from Android's strings.xml.
    static var licences: String { L("Licenses") }
    static var supportTitle: String { L("Support nori") }
    static var supportLine: String { L("nori is and always will be free.") }
    static var supportAmount: String { L("Amount") }
    static var supportOther: String { L("Other") }
    static var supportEveryMonth: String { L("Every month") }
    static var supportCurrency: String { L("Currency") }
    static var supportChoose: String { L("Choose an amount") }
    static func supportGive(_ amount: String, monthly: Bool) -> String { monthly ? LF("Give %@ a month", amount) : LF("Give %@", amount) }
    static func supportLeast(_ amount: String) -> String { LF("At least %@", amount) }
    static func supportMost(_ amount: String) -> String { LF("At most %@", amount) }
    static var supportMonthly: String { L("Monthly support") }
    static var supportMonthlyOn: String { L("On") }
    static func supportEnds(_ day: String) -> String { LF("Ends %@", day) }
    static var supportCard: String { L("Card and receipts") }
    static var supportStop: String { L("Stop") }
    static var supportKeep: String { L("Keep going") }
    static func supportThanksMonths(_ n: Int) -> String { LP("support_thanks_months", n, "Thank you for a month of support.", "Thank you for %d months of support.") }
    static var supportThanks: String { L("Thank you") }
    static var supportInSafari: String { L("Finish in Safari, or scan to pay on your phone") }
    static var supportOtherCurrency: String { L("Your monthly support is in another currency") }
    /// A currency support is offered in, by its code; the library's English `name` for another.
    static func currency(_ code: String, name: String) -> String {
        switch code {
        case "EUR": return L("Euro")
        case "USD": return L("US Dollar")
        case "GBP": return L("British Pound")
        case "PLN": return L("Polish Zloty")
        case "CHF": return L("Swiss Franc")
        case "CZK": return L("Czech Koruna")
        case "SEK": return L("Swedish Krona")
        case "NOK": return L("Norwegian Krone")
        case "DKK": return L("Danish Krone")
        case "CAD": return L("Canadian Dollar")
        case "AUD": return L("Australian Dollar")
        case "JPY": return L("Japanese Yen")
        default: return name
        }
    }
    static var supportFailed: String { L("The support service didn't answer") }
    static var freeSoftware: String { L("nori is free software") }
    static var rustCore: String { L("Rust core") }
    static var fontsAndData: String { L("Fonts and data") }
    static var noLicenceText: String { L("No license text to reproduce.") }
    static var licenceUnreadable: String { L("The license text could not be read.") }

    // The song menu, from Android's strings.xml (menu_*, said_*, sleep_choice_*).
    static var addToPlaylist: String { L("Add to playlist") }
    /// "1990s".
    static func decade(_ year: Int) -> String { LF("%1$ds", year) }

    static var newPlaylist: String { L("New playlist") }
    static var create: String { L("Create") }
    static var cancel: String { L("Cancel") }
    static var sortBy: String { L("Sort by") }
    static var sleepTimer: String { L("Sleep timer") }
    static var detailsTitle: String { L("Details") }
    static var excludedFromMixes: String { L("Excluded from mixes") }
    static var backInMixes: String { L("Back in mixes") }
    static var serverDownloading: String { L("The server is downloading it into your library") }
    static var removeFromPlaylist: String { L("Remove from playlist") }
    static var reorder: String { L("Drag to reorder") }
    static func addedToPlaylist(_ name: String) -> String { LF("Added to %@", name) }
    static var sync: String { L("Sync") }
    static var syncing: String { L("Syncing…") }
    static var syncUnreadable: String { L("Its link no longer shows this playlist") }
    static var couldNotSync: String { L("Could not sync the playlist") }
    /// What syncing an imported playlist changed: "3 added · 1 removed", or that nothing did.
    static func synced(added: Int, removed: Int) -> String {
        let parts = (added > 0 ? [LF("%lld added", added)] : []) + (removed > 0 ? [LF("%lld removed", removed)] : [])
        return parts.isEmpty ? L("Already in sync") : parts.joined(separator: " · ")
    }
    /// A playlist of one source, `on`, which takes only that source's songs.
    static func takesOnlyItsSongs(_ name: String, on: String) -> String { LF("%@ is on %@, so it takes only songs from there", name, on) }
    static func playlistCreated(_ name: String) -> String { LF("Created %@", name) }
    static var importFromSpotify: String { L("Import from Spotify") }
    static var playlistLink: String { L("Playlist or album link") }
    static var importIt: String { L("Import") }
    static var importPlaylist: String { L("Import playlist") }
    static var importFromLink: String { L("From a Spotify link") }
    static var importFromFile: String { L("From a file") }
    /// Why a link gave no list (`nori_ios_import_link`'s `kind`).
    static func linkUnread(_ kind: String?) -> String {
        kind == "notAList" ? L("Not a Spotify playlist or album link") : L("Spotify doesn’t show this. A playlist may be private.")
    }
    /// An import's name: its list's, or Liked Songs for a data export's liked songs.
    static func importName(_ name: String?) -> String { name ?? L("Liked Songs") }
    static func importFound(_ found: Int, of songs: Int) -> String { LF("%lld of %lld found", found, songs) }
    static func importCut(_ songs: Int) -> String { LF("Spotify gave only the first %lld songs.", songs) }
    /// "Finding songs: 48 of 201 · 3:40 left", the time once it can be said.
    static func importFinding(_ looked: Int, of songs: Int, secondsLeft: Int?) -> String {
        let finding = LF("Finding songs: %lld of %lld", looked, songs)
        guard let s = secondsLeft else { return finding }
        return "\(finding) · \(s < 60 ? LF("%lld s left", s) : LF("%@ left", Fmt.clock(ms: s * 1000)))"
    }
    static var importNotFound: String { L("Not found") }
    static var importLeftOut: String { L("Left out") }
    static var leaveOut: String { L("Leave out") }
    static var createPlaylist: String { L("Create playlist") }
    static var playlistsInFile: String { L("Playlists in this file") }
    static var importFileEmpty: String { L("No playlists in this file") }
    static func deleteNamed(_ name: String) -> String { LF("Delete %@", name) }

    /// A song menu line by its code (`nori_ios_song_menu`'s `a`), with the fields it carries.
    static func songAction(_ code: Int, _ item: [String: Any]) -> String {
        switch code {
        case 0: return item["on"] as? Bool ?? true ? L("Add to favorites") : L("Remove from favorites")
        case 1: return L("Play next")
        case 2: return L("Add to queue")
        case 3: return addToPlaylist
        case 4: return L("Remove download")
        case 5: return L("Stop download")
        case 6: return L("Download")
        case 7: return L("Go to album")
        case 8:
            guard item["named"] as? Bool == true, let name = item["name"] as? String else { return L("Go to artist") }
            return LF("Go to %@", name)
        case 9: return L("Add to library")
        case 10: return L("Sleep timer")
        case 11: return instantMix
        case 13: return item["on"] as? Bool ?? true ? L("Exclude from mixes") : L("Include in mixes")
        case 14: return L("Share link")
        case 19: return L("Lyrics timing")
        case 20: return L("Play original")
        default: return detailsTitle
        }
    }

    /// "30 minutes", "End of track", "After 3 songs", or "Off" (all zeros).
    static func sleepChoice(minutes: Int, end: Bool, songs: Int) -> String {
        if end { return L("End of track") }
        if songs > 0 { return LF("After %lld songs", songs) }
        if minutes > 0 { return LF("%lld minutes", minutes) }
        return L("Off")
    }

    /// The details sheet's rows as "Label: value".
    static func details(_ d: [String: Any]) -> String { detailRows(d).map { LF("%@: %@", $0, $1) }.joined(separator: "\n") }

    /// What the server said about a song, a label and its value a row, each only when known (Android's `Say.trackInfo`).
    static func detailRows(_ d: [String: Any]) -> [(String, String)] {
        let text = { (k: String) -> String? in (d[k] as? String).flatMap { $0.trimmingCharacters(in: .whitespaces).isEmpty ? nil : $0 } }
        let number = { (k: String) -> Int? in (d[k] as? Int).flatMap { $0 > 0 ? $0 : nil } }
        let fixed = { (k: String, places: Int, sign: Bool) -> String? in
            (d[k] as? Double).map { String(format: sign ? "%+.\(places)f" : "%.\(places)f", $0) }
        }
        let artists = (d["artists"] as? [String] ?? []).joined(separator: ", ")
        let track = [number("disc").map { LF("disc %lld", $0) }, number("track").map { LF("track %lld", $0) }].compactMap { $0 }.joined(separator: ", ")
        let format = [text("suffix")?.uppercased(), text("type")].compactMap { $0 }.joined(separator: " · ")
        let khz = number("hz").map { hz in hz % 1000 == 0 ? "\(hz / 1000)" : String(format: "%g", Double(hz) / 1000) }
        let quality = [number("kbps").map { "\($0) kbps" }, khz.map { "\($0) kHz" }, number("bits").map { "\($0) bit" }, number("channels").map { "\($0) ch" }].compactMap { $0 }.joined(separator: " · ")
        let gain = [fixed("trackGain", 2, true).map { LF("track %@ dB", $0) }, fixed("albumGain", 2, true).map { LF("album %@ dB", $0) },
                    fixed("peak", 3, false).map { LF("peak %@", $0) }].compactMap { $0 }.joined(separator: " · ")
        let source = text("playingFrom") ?? text("playingKind").map { provider($0).name }
        let reason: String?
        switch text("fallback") {
        case "NoMatch": reason = L("No matching recording")
        case "TimedOut": reason = L("Search timed out")
        case "Unavailable": reason = L("Playback source unavailable")
        default: reason = nil
        }
        let rows: [(String, String?)] = [
            (L("Playing from"), source),
            (L("Why the original?"), reason),
            (L("Title"), text("title")),
            (L("Artist"), artists.isEmpty ? text("artist") : artists),
            (L("Album"), text("album")),
            (L("Track"), track),
            (L("Year"), number("year").map(String.init)),
            (L("Genre"), text("genre")),
            (L("Duration"), number("seconds").map { Fmt.clock(ms: $0 * 1000) }),
            (L("Format"), format),
            (L("Quality"), quality),
            (L("Size"), number("bytes").map(Fmt.bytes)),
            (L("ReplayGain"), gain),
            (L("BPM"), number("bpm").map(String.init)),
            (L("Plays (server)"), number("plays").map(String.init)),
            (L("Last played"), text("played").map { String($0.prefix(16)).replacingOccurrences(of: "T", with: " ") }),
            (L("Added"), text("added").map { String($0.prefix(10)) }),
            (L("Path"), text("path")),
            (L("MusicBrainz"), text("mbid")),
            (L("Comment"), text("comment")),
            (L("Id"), text("id")),
        ]
        return rows.compactMap { label, v in v.flatMap { $0.isEmpty ? nil : (label, $0) } }
    }

    // Remote control, from Android's strings_ui.xml (devices_*).
    static var playOn: String { L("Play on") }
    static var thisIPhone: String { L("This iPhone") }
    static var volume: String { L("Volume") }
    static func playingOn(_ device: String) -> String { LF("Playing on %@", device) }
    static func deviceOptions(_ device: String) -> String { LF("Options for %@", device) }
    static var moveHere: String { L("Move the music here") }
    static var disconnect: String { L("Disconnect") }
    static func disconnectDetail(playing: Bool) -> String { playing ? L("Keeps playing there") : L("Your own queue comes back") }
    static var connectDetail: String { L("Control what plays there") }

    // Jams, from the desktop's words.rs (jam_*).
    static var jamGuest: String { L("Jam") }
    /// Under the profile of a jam joined here.
    static var guest: String { L("Guest") }
    static var joinJam: String { L("Join a Jam") }
    static var offlineMode: String { L("Offline mode") }
    static var turnOff: String { L("Turn off") }
    static var joinJamHow: String { L("Paste the invite link") }
    static var inviteLink: String { L("Invite link") }
    static var pasteInviteLink: String { L("Paste an invite link") }
    /// A jam shown to people nearby, by its host's device: "Pixel's jam".
    static func nearbyJam(_ host: String) -> String { LF("%@’s Jam", host) }
    static var join: String { L("Join") }
    static var joining: String { L("Joining…") }
    static var notAnInvite: String { L("Not a Jam invite") }
    static var ownJam: String { L("That’s your own Jam") }
    static var jamInviteEnded: String { L("This Jam has ended") }
    static func jamJoinFailed(_ kind: Int32, code: Int32, detail: String) -> String {
        switch kind {
        case NORI_JAM_OWN: return ownJam
        case NORI_JAM_INVALID_INVITE: return notAnInvite
        case NORI_JAM_NO_SYNC_SERVER: return L("To start a Jam, turn on “Use a sync server”.")
        case NORI_JAM_BROWSER_LAN: return L("Open this Jam in the nori app")
        case NORI_JAM_LOCAL: return L("Couldn’t connect to the Jam")
        default: return failure(code, detail, during: L("Couldn’t join the Jam"))
        }
    }
    static var leaveJam: String { L("Leave") }
    static var jamLeft: String { L("You left the Jam") }
    /// What repairing the app's damaged data did (`nori_ios_repair`), said until the user closes it.
    static func repaired(saved: Bool, lost: [String]) -> String {
        let done = saved ? L("nori found its data damaged and repaired it.") : L("nori can't save its data on this device; changes last until it closes.")
        if lost.isEmpty { return done }
        let words = lost.map { (data: String) -> String in
            switch data {
            case "Settings": return L("settings")
            case "SoundProfiles": return L("sound profiles")
            case "Favorites": return L("favorites")
            case "Playlists": return L("playlists")
            case "Searches": return L("recent searches")
            case "History": return L("play history")
            case "MixExclusions": return L("songs excluded from mixes")
            case "Unsent": return L("changes not yet sent")
            case "Downloads": return L("downloads")
            default: return L("the queue")
            }
        }
        return LF("%1$@ Some of it was lost: %2$@.", done, words.joined(separator: ", "))
    }
    static var curveOffered: String { L("Tune the sound for these headphones?") }
    static var curveApplied: String { L("Sound tuned for these headphones") }
    static var curveApply: String { L("Apply") }
    static var curveNotNow: String { L("Not Now") }
    static var curveUndo: String { L("Undo") }
    static var curveKeep: String { L("Keep") }
    static func analysisOfferTitle(_ n: Int) -> String { LP("analysis_offer_title", n, "Analyze %d downloaded song?", "Analyze %d downloaded songs?") }
    /// Why, then the time (the core rounds it) and, for long work, the battery it takes.
    static func analysisOfferText(minutes: Int, changed: Bool, heavy: Bool) -> String {
        let why = changed ? L("AutoMix's analysis changed in this update.") : L("AutoMix mixes songs best once they're analyzed.")
        let time = minutes == 0 ? L("under a minute") : minutes < 60 ? LF("about %lld min", minutes) : minutes % 60 == 0 ? LF("about %lld h", minutes / 60) : LF("about %lld h %lld min", minutes / 60, minutes % 60)
        guard heavy else { return LF("%@ It takes %@. Otherwise each is analyzed when it plays.", why, time) }
        return LF("%@ It takes %@ and uses a lot of battery, so it's best while charging. Otherwise each is analyzed when it plays.", why, time)
    }
    static func downloadAskTitle(_ n: Int) -> String { LP("download_ask_title", n, "Download %d song?", "Download %d songs?") }
    /// What the songs take and the room left for them, when iOS reports free space.
    static func downloadAskText(bytes: Int, free: Int?, fits: Bool) -> String {
        let size = Fmt.bytes(bytes)
        guard let free else { return LF("They take about %@.", size) }
        return fits ? LF("They take about %@; this iPhone has %@ free.", size, Fmt.bytes(free)) : LF("They take about %@, more than the %@ free on this iPhone.", size, Fmt.bytes(free))
    }
    static var share: String { L("Share") }
    static var shareLasts: String { L("Link works for") }
    /// The share sheet's choices, in the core's ShareLasts order.
    static var shareLastsChoices: [String] { [L("A day"), L("A week"), L("A month"), L("A year")] }
    static var shareDownloads: String { L("Allow downloads") }
    static var shareLink: String { L("Share link") }
    static var openInNori: String { L("Open in nori") }
    /// A nori link opened to what this library does not hold; `sharedInBrowser` when its public link
    /// opened in Safari instead.
    static func sharedElsewhere(_ name: String) -> String { LF("“%@” isn’t in this library", name) }
    static func sharedInBrowser(_ name: String) -> String { LF("“%@” isn’t in this library. Opened in the browser.", name) }
    static var analysisOfferYes: String { L("Analyze") }
    static var analysisOfferNo: String { L("Not Now") }
    static func jamEnded(_ host: String) -> String { host.isEmpty ? L("The Jam ended") : LF("%@ ended the Jam", host) }
    static var listenHere: String { L("Listen Here") }
    static var playingHere: String { L("Playing Here") }
    static var youAskedFor: String { L("You Asked For") }
    static var asked: String { L("Asked") }
    static func jamOf(_ host: String) -> String { host.isEmpty ? "Jam" : LF("%@’s Jam", host) }
    static func listening(_ n: Int) -> String { n == 0 ? L("No one yet") : LF("%lld joined", n) }
    /// The jam on the player: "Jam · Desk · 2 joined".
    static func jamStrip(_ host: String, _ n: Int) -> String { LF("Jam · %@ · %@", host, listening(n)) }
    /// The jam of a guest who is not in yet: whether it `waits` to be let in, or has yet to hear the host.
    static func jamOutside(waits: Bool) -> String { waits ? "Jam · " + L("Waiting for the host") : "Jam" }
    /// A jam guest paused its own listening; play joins the jam again.
    static var jamPausedHere: String { L("Paused here · Jam still playing") }
    static func waitingFor(_ host: String) -> String { LF("Waiting for %@", host) }
    /// The line under a guest's jam, by `nori_ios_jam` note code.
    static func jamNote(_ code: Int, host: String, plugin: String) -> String? {
        switch code {
        case 1: return jamWaitingToJoin
        case 2: return L("The host left. The Jam ends in 5 minutes.")
        case 3: return LF("Paused by %@", host)
        case 4: return L("You can only listen on the host’s network")
        default: return nil
        }
    }
    static var jamWaitingToJoin: String { L("Waiting for the host to let you in") }
    static func jamKnocking(_ name: String) -> String { LF("%@ wants to join", name) }
    static var jamLetIn: String { L("Let in") }
    static var jamRefuse: String { L("Decline") }
    static var jamSkippedHere: String { L("Skipped here") }
    static var syncMoved: String { L("Pair your devices") }
    static var syncMovedPair: String { L("Your devices now need to be paired once") }
    static var syncLater: String { L("Later") }

    /// Why a guest who asked to listen along does not, by `nori_ios_jam` listening code.
    static func jamAlong(_ code: Int) -> String? {
        switch code {
        case 2: return L("The host turned off listening along")
        case 4: return L("You can only listen on the host’s network")
        default: return nil
        }
    }

    /// A device's answer to the last thing asked of it, by `nori_ios_remote_devices` refusal code.
    static func refused(_ code: Int) -> String? {
        switch code {
        case 1: return L("The queue changed there. Try again.")
        case 2: return L("That device doesn’t allow this.")
        case 3: return L("That is no longer there.")
        case 4: return L("Too many songs waiting")
        case 5: return L("That device plays from another source.")
        case 6: return L("Connect both devices to the same network")
        case 7: return L("That device needs a newer nori for the jam.")
        case 8: return L("A jam on your own network can’t move to another device.")
        case 9: return L("That device hosts another jam.")
        default: return nil
        }
    }

    // The Sound page, from Android's strings.xml (devices, output_*, device_*, autoeq_*).
    static var sound: String { L("Sound") }
    static var devices: String { L("Devices") }
    static var playingNow: String { L("Playing now") }
    static var automatic: String { L("Automatic") }
    static var flat: String { L("Flat") }
    static var noProcessing: String { L("No processing") }
    static var leaveAsIs: String { L("Leave as is") }
    static var savedProfile: String { L("Saved profile") }
    static var forgetDevice: String { L("Forget this device") }
    static var headphonePresets: String { L("Headphone presets") }
    static var autoeqCurves: String { L("AutoEQ curves") }
    static var downloadTheList: String { L("Download the list") }
    static var refreshList: String { L("Refresh list") }
    static var autoeqNoCurve: String { L("AutoEQ has no curve for that one, so it's left out of the list from now on.") }
    static var nothingMatches: String { L("Nothing matches") }
    static var failed: String { L("Failed") }

    static func autoeqSearch(_ n: Int) -> String { LF("Search %lld headphones", n) }
    static func autoeqApplied(_ name: String) -> String { LF("Applied %@. The equalizer screen now holds that curve.", name) }
    /// Who measured it, the form and the target, whichever are known.
    static func autoeqCaption(_ c: Curve) -> String {
        let form: String
        switch c.form {
        case "over-ear": form = L("over-ear")
        case "in-ear": form = L("in-ear")
        case "earbud": form = L("earbud")
        default: form = c.form
        }
        return [c.source, form, c.target].filter { !$0.isEmpty }.joined(separator: " · ")
    }

    /// Where a device is plugged in, when worth saying, by `nori_ios_devices` port code.
    static func outputKind(port: Int) -> String? {
        switch port {
        case 2: return "USB"
        case 3: return "Bluetooth"
        default: return nil
        }
    }

    /// What the output button says to VoiceOver: "Output: Wired headphones".
    static func outputDescription(port: Int, name: String?) -> String { LF("Output: %@", outputLabel(port: port, name: name)) }

    /// A device's name: its own, or the app's for one without.
    static func outputName(port: Int, name: String?) -> String {
        switch port {
        #if NORI_IPHONE
        case 0: return L("Phone speaker")
        #else
        case 0: return L("Speaker")
        #endif
        case 1: return L("Wired headphones")
        case 2: return name ?? "DAC"
        case 3: return name ?? L("device")
        default: return name ?? L("Other output")
        }
    }

    /// "Bluetooth: Buds", "Wired headphones".
    static func outputLabel(port: Int, name: String?) -> String {
        let named = outputName(port: port, name: name)
        return outputKind(port: port).map { LF("%@: %@", $0, named) } ?? named
    }

    /// The sound a device gets, by `nori_ios_devices` choice code.
    static func deviceSound(choice: Int, profile: String?) -> String {
        switch choice {
        case 1: return leaveAsIs
        case 2: return flat
        case 3: return profile ?? ""
        case 4: return noProcessing
        default: return automatic
        }
    }

    /// The line under a fixed choice in a device's page.
    static func choiceDetail(code: Int, autoEq: Bool, autoApply: Bool) -> String {
        switch code {
        case 0 where !autoEq: return L("AutoEQ is off in Sound settings.")
        case 0: return autoApply ? L("Uses a matching AutoEQ curve when one is known") : L("Offers a matching AutoEQ curve when one is known")
        case 1: return L("Nothing switches and nothing is offered")
        case 2: return L("The equalizer off on this device")
        default: return L("No equalizer or effects on this device")
        }
    }

    static func deviceIntro(kind: String?) -> String {
        LF("What music played through %@ sounds like. It switches by itself whenever the device connects.", kind.map { LF("this %@ device", $0) } ?? L("this"))
    }

    /// A setting's value in words; the few whose names say too little have their own.
    static func choice(_ name: String, _ value: String) -> String {
        switch (name, value) {
        case ("crossfadeSec", "0"): return L("Off")
        case ("crossfadeSec", _): return LF("%@ s", value)
        case ("autoFill", "OFF"): return L("Stop")
        case ("autoFill", "SONGS"): return L("Add songs")
        case ("autoFill", "ALBUMS"): return L("Add albums")
        case ("replayGain", "TRACK"): return L("Song")
        case ("autoFillBasis", "SIMILAR"): return L("Similar music")
        case ("autoFillBasis", "ARTIST"): return L("The same artist")
        case ("autoFillBasis", "GENRE"): return L("The same genre")
        case ("autoFillBasis", "ERA"): return L("The same era")
        case ("autoMix", "DJ"), ("autoMix", "Dj"): return L("DJ")
        case ("swipeRight", "NONE"), ("swipeLeft", "NONE"): return L("Nothing")
        case ("swipeRight", "QUEUE"), ("swipeLeft", "QUEUE"): return addToQueue
        case ("swipeRight", "PLAY_NEXT"), ("swipeLeft", "PLAY_NEXT"): return playNext
        case ("swipeRight", "FAVOURITE"), ("swipeLeft", "FAVOURITE"): return favorite
        case ("swipeRight", "DOWNLOAD"), ("swipeLeft", "DOWNLOAD"): return download
        default: return choice(value)
        }
    }

    static func choice(_ value: String) -> String {
        switch value {
        case "true": return L("On")
        case "false": return L("Off")
        default:
            // Enum names come camel-cased or in capitals: "EqualPower" → "Equal power", "OFF" → "Off".
            // A word starts only where a lower-case letter meets a capital.
            var out = ""
            var previous: Character?
            for ch in value {
                if let p = previous, p.isLowercase, ch.isUppercase { out += " " }
                out += out.isEmpty ? String(ch).uppercased() : String(ch).lowercased()
                previous = ch
            }
            return L(out)
        }
    }
}

extension Array {
    subscript(safe i: Int) -> Element? { indices.contains(i) ? self[i] : nil }
}

/// Numbers and times as the Android app writes them (`core/text/Fmt.kt`).
enum Fmt {
    /// "3:07", "1:02:03".
    static func clock(ms: Int) -> String {
        let s = max(0, ms / 1000)
        let (h, m, sec) = (s / 3600, (s / 60) % 60, s % 60)
        return h > 0 ? String(format: L("%d:%02d:%02d"), h, m, sec) : String(format: L("%d:%02d"), m, sec)
    }

    /// "42 min", "1 hr 5 min".
    static func length(seconds: Int) -> String {
        let m = (seconds + 30) / 60
        if m < 60 { return LF("%lld min", m) }
        let (h, rest) = (m / 60, m % 60)
        return rest == 0 ? LF("%lld hr", h) : LF("%lld hr %lld min", h, rest)
    }

    static func bytes(_ n: Int) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(n), countStyle: .file)
    }

    /// "FLAC · 24-bit · 96 kHz", "MP3 · 320 kbps".
    static func quality(suffix: String, kbps: Int, hz: Int, bits: Int) -> String {
        var parts: [String] = []
        if !suffix.isEmpty { parts.append(suffix.uppercased()) }
        if bits > 0 { parts.append(LF("%lld-bit", bits)) }
        if hz > 0 {
            let k = Double(hz) / 1000
            parts.append(k == k.rounded() ? LF("%lld kHz", Int(k)) : LF("%.1f kHz", k))
        }
        if bits == 0 && kbps > 0 { parts.append(LF("%lld kbps", kbps)) }
        return parts.joined(separator: " · ")
    }
}
