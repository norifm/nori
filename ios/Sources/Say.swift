import Foundation

/// The app's words. The library answers with codes and keys; this is where they become English,
/// following the Android app's `strings.xml`.
enum Say {
    static let pairDevice = "Pair a device"
    static let pairHow = "Copy this iPod's code to your other device, or paste its pairing link here. Paired devices play and control each other on this network."
    static let pairCopy = "Copy my code"
    static let pairAccept = "Pair"
    static let pairing = "Pairing…"
    static let linkCopied = "Link copied"
    static let copyLink = "Copy link"
    static let openInBrowser = "Open in browser"
    static let signInBrowserFailed = "Couldn’t open the browser. Copy the link to open it yourself."
    static let forgetHow = "It stops controlling this iPod, and this iPod it. Pair again to undo."
    static func forgetDevice(_ name: String) -> String { "Forget \(name)?" }
    static func pairedWith(_ name: String) -> String { "Paired with \(name)" }
    static func paired(_ seen: String) -> String { "Paired · \(seen)" }
    /// Whether a paired device answers now (`reach` 0; 1 found, not answering; 2 not found), or when it was
    /// last nearby.
    static func seen(reach: Int, days: Int) -> String {
        switch (reach, days) {
        case (0, _): return "nearby"
        case (1, _): return "can’t reach it"
        case (_, 0): return "not nearby · seen today"
        case (_, 1): return "not nearby · seen yesterday"
        default: return "not nearby · seen \(days) days ago"
        }
    }
    /// Why pairing with the device `name` (empty when its code doesn't say) failed, by its NORI_PAIR_FAILED_* code.
    static func pairFailed(_ code: Int32, name: String) -> String {
        let who = name.isEmpty ? "the other device" : name
        let atStart = name.isEmpty ? "The other device" : name
        switch code {
        case NORI_PAIR_FAILED_NOT_A_CODE: return "That is not a pairing link. Copy the whole link from the other device."
        case NORI_PAIR_FAILED_OWN: return "That is this iPod's own code."
        case NORI_PAIR_FAILED_UNAVAILABLE: return "This profile doesn't pair: devices signed in to one server find each other."
        case NORI_PAIR_FAILED_UNREACHABLE: return "Can't reach \(who). Is it on this network, with remote control on?"
        case NORI_PAIR_FAILED_INCOMPATIBLE: return "\(atStart) uses an incompatible version of nori. Update both devices."
        case NORI_PAIR_FAILED_TIMED_OUT: return "\(atStart) didn't answer in time."
        default: return "\(atStart) turned the code down. Paste the one it shows now."
        }
    }
    static let mixing = "Mixing"
    static let jamNotPlayingHere = "Not playing here"
    static func shelf(_ key: String) -> String {
        switch key {
        case "mixes": return "For you"
        case "top": return "Top result"
        case "newest": return "Recently added"
        case "recent": return "Recently played"
        case "frequent": return "Most played albums"
        case "pinned": return "Favorite playlists"
        case "topSongs": return "Most played songs"
        case "starred": return "Favorite albums"
        case "random": return "Random"
        case "artists": return "Artists"
        case "albums": return "Albums"
        case "songs": return "Songs"
        case "playlists": return "Playlists"
        case "genres": return "Genres"
        case "active": return "Downloading"
        case "queued": return "Waiting"
        case "failed": return "Failed"
        case "stored": return "Downloaded"
        case "queue": return "Up next"
        case "similar": return "Similar artists"
        default: return ""
        }
    }

    /// A "For you" mix by its `MixName` code.
    /// A built-in smart playlist by its `SmartBuiltin` code.
    static func smart(_ code: Int) -> String {
        ["Most played", "Recently played", "Recently added", "Never played", "Top rated",
         "Forgotten favorites", "Long tracks"][safe: code] ?? "Smart playlist"
    }

    static func mix(_ code: Int) -> String {
        ["Favorites", "Quick picks", "Discover", "Rewind", "Listen again", "Top songs"][safe: code] ?? ""
    }

    /// A long list's order, by the name the core keeps it under: album orders by `AlbumSort::name`,
    /// song orders by `browse::song_sorts` name.
    static func sort(_ name: String) -> String {
        switch name {
        case "alphabeticalByName": return "Title"
        case "alphabeticalByArtist", "artistRows", "ARTIST": return "Artist"
        case "newest", "ADDED": return "Added"
        case "recent": return "Played"
        case "frequent", "PLAYS": return "Most played"
        case "byYear", "YEAR": return "Year"
        case "random": return "Random"
        case "TITLE": return "Title"
        case "ALBUM": return "Album"
        case "LONGEST": return "Longest"
        default: return name
        }
    }

    /// A running download's line: "45% · 1.2 MB/s · 0:30 left", each part only when known.
    static func downloading(percent: Int, speed: Int, left: Int) -> String {
        var bits: [String] = [percent >= 0 ? "\(percent)%" : "Downloading"]
        if speed > 0 { bits.append(Fmt.bytes(speed) + "/s") }
        if left >= 0 { bits.append(Fmt.clock(ms: left * 1000) + " left") }
        return bits.joined(separator: " · ")
    }

    /// The Downloads page's card (`work_json`): what works on what as its title, and the line under it.
    static func work(_ w: [String: Any]) -> (title: String, line: String) {
        let n = { (key: String) in w[key] as? Int ?? 0 }
        let text = { (key: String) in w[key] as? String ?? "" }
        let left = n("eta") < 0 ? "" : n("eta") < 60 ? "\(n("eta")) s left" : Fmt.clock(ms: n("eta") * 1000) + " left"
        let join = { (bits: [String]) in bits.filter { !$0.isEmpty }.joined(separator: " · ") }
        guard text("stage") == "download" else {
            let title = n("lyrics") > 0 ? "Finding lyrics for \(songs(n("lyrics")))…"
                : n("analysing") > 0 ? "Analyzing \(songs(n("analysing")))…" : "Detecting beats for \(songs(n("beats")))…"
            let analysing = n("lyrics") > 0 && n("analysing") > 0 ? "\(n("analysing")) to analyze" : ""
            let beats = (n("lyrics") > 0 || n("analysing") > 0) && n("beats") > 0 ? "\(n("beats")) for beat detection" : ""
            return (title, join([analysing, beats, left]))
        }
        let of = "\(n("position")) of \(n("total"))"
        switch n("notice") {
        case 0: return ("Waiting for a network", of)
        case 1: return ("Downloading “\(text("song"))”", join([text("artist"), left]))
        case 2: return ("Downloading 1 song", join([text("song"), text("artist"), left]))
        default:
            guard !text("album").isEmpty else { return ("Downloading \(of)", join([text("song"), left])) }
            return ("Downloading “\(text("album"))”", join([of, text("song"), left]))
        }
    }

    /// A built-in equalizer curve by its `PresetKind` code.
    static func preset(_ code: Int) -> String {
        ["Flat", "Bass boost", "Bass cut", "Treble boost", "Treble cut", "Vocal boost", "Loudness",
         "Small speakers"][safe: code] ?? ""
    }

    static func songs(_ n: Int) -> String { n == 1 ? "1 song" : "\(n) songs" }
    static func releases(_ n: Int) -> String { n == 1 ? "1 release" : "\(n) releases" }
    /// A list head's "12 songs · 48:10".
    static func listCaption(_ n: Int, _ seconds: Int) -> String { songs(n) + " · " + Fmt.clock(ms: seconds * 1000) }
    /// An artist's shelf by its `ReleaseKind` code, a tagged one by the server's tag.
    static func release(_ kind: Int, _ tag: String) -> String {
        switch kind {
        case 0: return albumsTitle
        case 1: return "EPs"
        case 2: return "Singles"
        case 3: return "Live"
        case 4: return "Compilations"
        case 5: return "Soundtracks"
        case 6: return "Remixes"
        case 7: return "Others"
        default: return tag.hasSuffix("s") ? tag : tag + "s"
        }
    }
    static func albums(_ n: Int) -> String { n == 1 ? "1 album" : "\(n) albums" }

    static func note(_ code: Int32, _ count: Int, _ detail: String = "") -> String? {
        switch code {
        case NORI_NOTE_QUEUED_NEXT: return "Playing next: \(songs(count))"
        case NORI_NOTE_QUEUED_LAST: return "Added to the queue: \(songs(count))"
        case NORI_NOTE_NOTHING_TO_PLAY: return "Nothing to play"
        case NORI_NOTE_SONGS_FAILED: return failure(Int32(clamping: count), detail, during: couldNotLoadSongs)
        case NORI_NOTE_NOTHING_TO_PUT_BACK: return "Nothing to put back"
        case NORI_NOTE_DOWNLOADING: return "Downloading \(songs(count))"
        case NORI_NOTE_DOWNLOAD_FAILED: return failure(Int32(clamping: count), detail, during: couldNotDownload)
        case NORI_NOTE_STAR_FAILED: return failure(Int32(clamping: count), detail, during: "Could not change the favorite")
        case NORI_NOTE_INDEXING: return "Filling the offline index…"
        case NORI_NOTE_INDEXED: return "Offline index: \(songs(count))"
        case NORI_NOTE_INDEX_STOPPED: return failure(Int32(clamping: count), detail, during: "The offline index stopped")
        case NORI_NOTE_CURVE_FAILED: return failure(Int32(clamping: count), detail, during: couldNotFetchCurve)
        default: return nil
        }
    }

    static let waitingForServer = "Waiting for the server…"

    static func playbackError(_ kind: Int32) -> String {
        switch kind {
        case NORI_PLAYBACK_OUTPUT: return "The audio output could not play."
        case NORI_PLAYBACK_NETWORK: return "Could not reach the server to play this song."
        case NORI_PLAYBACK_SOURCE: return "Could not read this song from its source."
        case NORI_PLAYBACK_AUDIO: return "This song’s audio is unsupported or damaged."
        case NORI_PLAYBACK_MISSING: return "This song could not be found."
        default: return "This song could not be played."
        }
    }

    static let couldNotLoadSongs = "Could not load the songs"
    static let couldNotDownload = "Could not download"
    static let couldNotAddToPlaylist = "Could not add to the playlist"
    static let couldNotCreatePlaylist = "Could not create the playlist"
    static let couldNotEditPlaylist = "Could not edit the playlist"
    static let couldNotDeletePlaylist = "Could not delete the playlist"
    static let couldNotFetchCurve = "Could not fetch the sound curve"
    static let couldNotApplyCurve = "Could not apply the sound curve"
    static let couldNotUpdateAutoEQ = "Could not download the AutoEQ list"

    static func failure(_ error: BridgeFailure, during action: String) -> String {
        guard let code = error.code else { return action }
        return failure(code, error.detail, during: action)
    }

    private static func failure(_ code: Int32, _ detail: String?, during action: String) -> String {
        let cause = code == NORI_LOGIN_NOT_SUBSONIC ? "The server returned an invalid response." : failure(code, detail)
        return "\(action). \(cause)"
    }

    static func downloadFailure(_ kind: Int32, _ detail: String?) -> String {
        switch kind {
        case NORI_DOWNLOAD_AUTHENTICATION: return "Sign in again to download."
        case NORI_DOWNLOAD_FORBIDDEN: return "This account cannot download this song."
        case NORI_DOWNLOAD_NOT_FOUND: return "This song could not be found."
        case NORI_DOWNLOAD_NETWORK: return "Could not reach the server to download."
        case NORI_DOWNLOAD_TIMEOUT: return "The download timed out."
        case NORI_DOWNLOAD_STORAGE: return "Could not save the download."
        case NORI_DOWNLOAD_HTTP: return failure(NORI_LOGIN_HTTP, detail, during: couldNotDownload)
        default: return couldNotDownload
        }
    }

    /// A failure code from login or a page read.
    static func failure(_ code: Int32, _ detail: String?) -> String {
        switch code {
        case NORI_LOGIN_INCOMPLETE: return "The server's address and a user name, please."
        case NORI_LOGIN_NOT_FOUND: return "Server not found. Check the address."
        case NORI_LOGIN_UNREACHABLE: return "Nothing is answering at that address. Is the port right, and is the server running?"
        case NORI_LOGIN_TIMEOUT: return "The server did not answer in time."
        case NORI_LOGIN_CERTIFICATE: return "The server's certificate was not accepted."
        case NORI_LOGIN_IO:
            if let detail, !detail.isEmpty { return detail }
            return "The network request failed."
        case NORI_LOGIN_HTTP:
            guard let detail, !detail.isEmpty else { return "The server returned an HTTP error." }
            return "The server returned \(detail)."
        case NORI_ERROR_NO_FILTERS: return "The sound curve has no usable filters."
        case NORI_LOGIN_PASSWORD: return "Wrong user name or password."
        case NORI_LOGIN_FORBIDDEN: return "This user is not allowed to do that."
        case NORI_LOGIN_NOT_SUBSONIC: return "That address answered, but not like a Subsonic server. Check the URL."
        case NORI_LOGIN_DATABASE:
            guard let detail, !detail.isEmpty else { return "Could not access the database." }
            return "Database error. \(detail)"
        case NORI_LOGIN_CLEARTEXT: return "Cleartext HTTP was refused; use https://"
        case NORI_LOGIN_METERED: return "This server is set to Wi-Fi only."
        case NORI_LOGIN_PROXY: return "The proxy is host:port, SOCKS5 only. Its login goes in its user and password fields."
        case NORI_LOGIN_PROXY_UNREACHABLE: return "The proxy is not answering. Check its address, and that it is running."
        case NORI_LOGIN_PROXY_LOGIN: return "The proxy did not accept the login. Check its user and password."
        case NORI_LOGIN_PROXY_NO_ROUTE: return "The proxy could not reach the server. Check the server's address."
        default:
            if let detail, !detail.isEmpty { return detail }
            return "The request could not be completed."
        }
    }

    /// Setting names this client shows, in its order, with their labels.
    static let settings: [(section: String, rows: [(name: String, label: String)])] = [
        ("Playback", [
            ("crossfadeSec", "Crossfade (seconds)"),
            ("autoMix", "AutoMix"),
            ("crossfadeKeepAlbums", "Keep albums gapless"),
        ]),
        ("Queue", [
            ("skipExplicit", "Skip explicit songs"),
            ("autoFill", "When the queue ends"),
            ("autoFillBasis", "Chosen by"),
            ("autoFillRemote", "Include remote songs"),
        ]),
        ("When something goes wrong", [
            ("bridgeOffline", "Play downloads when offline"),
        ]),
        ("Sound", [
            ("replayGain", "Volume leveling"),
            ("loudnessLevel", "Level"),
            ("headphoneSound", "Headphone sound"),
            ("mono", "Mono"),
            ("limiter", "Limiter"),
            ("compressor", "Compressor"),
            ("profilePerOutput", "Sound profile per output"),
        ]),
        ("Lyrics", [
            ("lyricsTranslation", "Show translations"),
            ("lyricsPreferWords", "Prefer word-timed lyrics"),
        ]),
        ("Song rows", [
            ("swipeRight", "Swipe right"),
            ("swipeLeft", "Swipe left"),
        ]),
        ("Remote control", [
            ("remoteControl", "Remote control and jams"),
        ]),
        ("Server", [
            ("thirdPartyLookups", "Look up artist info and lyrics online"),
        ]),
    ]

    // Screens. Android's strings.xml where it has the phrase; the rest are this client's own (servers,
    // the offline index, the downloads line).
    static let home = "Home"
    static let library = "Library"
    static let search = "Search"
    static let settingsTitle = "Settings"
    static let playlists = "Playlists"
    static let artists = "Artists"
    static let albumsTitle = "Albums"
    static let songsTitle = "Songs"
    static let genres = "Genres"
    static let favorites = "Favorites"
    static let smartPlaylists = "Smart playlists"
    static let downloaded = "Downloaded"
    static let downloads = "Downloads"
    static let saveAsPlaylist = "Save as playlist"
    static let newMix = "New mix"
    static let downloadEverything = "Download everything"
    /// A page's download glyph by its act: all, the missing ones, or removal.
    static func downloadEntry(_ act: Int, _ n: Int) -> String {
        switch act {
        case 1: return downloadOther(n)
        case 2: return removeDownloads
        default: return download
        }
    }
    static let continueLabel = "Continue"
    static let resume = "Resume"
    /// The offered queue's line: "Artist · 3 of 12".
    static func offerPlace(_ artist: String, _ at: Int, _ of: Int) -> String { "\(artist) · \(at) of \(of)" }
    static let downloadsRun = "Downloads run while nori is open or playing."
    static let searchHint = "Songs, albums, artists"
    /// The search's first chip: every kind.
    static let searchAll = "All"
    static let nothingPlaying = "Nothing playing"
    static let lookingForLyrics = "Looking for lyrics…"
    static let noLyrics = "No lyrics for this song"
    static let lyricsFailed = "Could not look up lyrics"
    static let noServer = "No profile yet"
    static let noServerDetail = "Add one in Settings → Profiles."
    static let couldNotLoad = "Could not load this page"
    static let offline = "You're offline"
    static let offlineDetail = "Connect to the internet to see this page. Downloaded songs still play."

    /// What an empty page says for a failed read: the network being gone is not a page that is broken.
    static func pageFailure(_ code: Int32, _ detail: String?) -> (title: String, detail: String) {
        switch code {
        case NORI_LOGIN_NOT_FOUND, NORI_LOGIN_UNREACHABLE, NORI_LOGIN_TIMEOUT: return (offline, offlineDetail)
        default: return (couldNotLoad, failure(code, detail))
        }
    }
    static let nothingHere = "Nothing here yet"
    static let playNext = "Play next"
    static let addToQueue = "Add to queue"
    static let favorite = "Favorite"
    static let unfavorite = "Unfavorite"
    static let download = "Download"
    static func downloadOther(_ n: Int) -> String { "Download the other \(n)" }
    static let removeDownloads = "Remove downloads"
    static func removeDownloaded(_ n: Int) -> String { n == 1 ? "Remove the 1 downloaded" : "Remove the \(n) downloaded" }
    static func removeDownloadsTitle(_ n: Int) -> String { n == 1 ? "Remove the download?" : "Remove \(n) downloads?" }
    static func removeDownloadsNote(_ n: Int) -> String { n == 1 ? "It no longer plays offline." : "They no longer play offline." }
    static func downloadsRemoved(_ n: Int) -> String { n == 1 ? "Removed 1 download" : "Removed \(n) downloads" }
    static let addToFavorites = "Add to favorites"
    static let removeFromFavorites = "Remove from favorites"
    static let play = "Play"
    static let shuffle = "Shuffle"
    static let servers = "Profiles"
    static let thisProfile = "This profile"
    static let none = "None"
    static let addServer = "Add profile"
    static let profileIcon = "Icon"
    /// What `icon` is called on the picker: the letter, the provider's (`provider`), or the face.
    static func profileIconName(_ icon: ProfileIcon, provider: String) -> String {
        switch icon {
        case .letter: return "Letter"
        case .provider: return provider
        case .sing: return "Singing"
        case .surprise: return "Surprised"
        case .talking: return "Talking"
        case .lookUp: return "Looking up"
        case .satisfied: return "Smiling"
        case .think: return "Thinking"
        }
    }
    static let profileWaitsNoPlugins = "Plays from a plugin, which can’t run here"
    static func forgetServer(_ name: String) -> String { "Forget \(name)?" }
    static let forgetServerNote = "Its downloads stay on this iPod until you add it again."
    static let forget = "Forget"
    static let rename = "Rename"
    static let renameServer = "Rename server"
    static let scrobbling = "Scrobbling"
    static let scrobblingNote = "Plays go to each one that’s on, whatever this profile plays from."
    static func scrobbler(_ kind: String) -> String {
        ["listenbrainz": "ListenBrainz", "librefm": "Libre.fm", "lastfm": "Last.fm"][kind] ?? kind
    }
    static func addScrobbler(_ kind: String) -> String { "Add \(scrobbler(kind))" }
    static func scrobblerHint(_ kind: String) -> String {
        [
            "listenbrainz": "Address: empty for ListenBrainz; Maloja, Koito: their ListenBrainz API address.",
            "librefm": "The password signs in once; only the session is kept. Address: empty for Libre.fm; another GNU FM server: its API address.",
            "lastfm": "The key and secret are from last.fm/api/account/create. Then you allow nori on Last.fm.",
        ][kind] ?? ""
    }
    static let addScrobblerTitle = "Add a scrobbler"
    /// The profile's own server, first among where its plays go.
    static let scrobblerServer = "OpenSubsonic"
    static let scrobblerBuiltIn = "Built in"
    /// What an account costs, where it does.
    static func scrobblerCost(_ kind: String) -> String? { kind == "lastfm" ? "Needs Last.fm Pro" : nil }
    static func scrobblerHelp(_ kind: String) -> String { kind == "lastfm" ? "Get an API key" : "Get your token" }
    static func scrobblerContinue(_ kind: String) -> String { "Continue on \(scrobbler(kind))" }
    static func scrobblerAllow(_ kind: String) -> String { "Allow nori on \(scrobbler(kind)) in Safari, then come back and tap Done." }
    /// What a field adding a scrobbling account asks.
    static func scrobblerField(_ id: String) -> String {
        ["token": "User token", "apiKey": "API key", "secret": "Shared secret", "user": user, "password": password, "address": "Address (optional)"][id] ?? id
    }
    static let add = "Add"
    static let done = "Done"
    static let save = "Save"
    static let user = "User"
    static let password = "Password"
    static let connect = "Connect"
    static let connecting = "Connecting…"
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
        case "subsonic":
            return ProviderWords(name: "OpenSubsonic", about: "Navidrome and other servers", note: "Navidrome, octo-fiesta or any Subsonic server", add: connect)
        case "local":
            return ProviderWords(name: "Local files", about: "Songs copied to nori", note: "Copy songs to nori in Finder or iTunes: they show up here.", add: "Add")
        default:
            // A plugin's kind, which the iPod never offers.
            return ProviderWords(name: "Plugin", about: "", note: "", add: connect)
        }
    }
    // The first run: the welcome, then the questions once its first profile is in (nori-settings setup.rs).
    static let welcomeTitle = "Welcome to nori"
    static let welcomeWhere = "Where's your music?"
    static let setupBack = "Back"
    static let setupSkip = "Skip"
    static let setupStart = "Start listening"
    /// A first-run question's title, by its name in the core. The iPod is never asked about mobile data.
    static func setupStep(_ step: String) -> String { step == "Listening" ? "Between songs" : "Make it yours" }
    /// A first-run answer's name and the line under it, by its name in the core.
    static func setupAnswer(_ answer: String) -> (name: String, line: String) {
        switch answer {
        case "NoMixing": return ("No mixing", "Songs play whole, one after another")
        case "AutoMix": return ("AutoMix", "Blends each song into the next, on the beat")
        default: return ("DJ", "Loops, tempo bends and drops, like a DJ")
        }
    }
    static let serverUrl = "Server URL"
    static let advanced = "Advanced"
    static let hideAdvanced = "Hide advanced"
    static let name = "Name"
    static let optional = "Optional"
    static let secondAddress = "Second address"
    static let secondAddressHint = "Used when the first one does not answer, for example away from home."
    static let secondAddressPlaceholder = "Public URL"
    static let apiKey = "API key"
    static let apiKeyHint = "Instead of a password (OpenSubsonic)."
    static let proxy = "Proxy"
    static let proxyNone = "None"
    static let proxyAddress = "SOCKS5 address (host:port)"
    static let proxyUser = "User (optional)"
    static let proxyRemove = "Remove proxy"
    static let extraHeaders = "Extra HTTP headers"
    static let extraHeadersHint = "One per line, Name: value. For reverse proxies, basic auth, Cloudflare Access."
    static let headerPlaceholder = "Name: value"
    /// How many extra headers are set.
    static func headers(_ n: Int) -> String { n == 0 ? proxyNone : n == 1 ? "1 header" : "\(n) headers" }
    static let legacyAuth = "Legacy authentication"
    static let legacyAuthHint = "For old servers without token auth. Detected automatically when the server says so."
    static let selfSigned = "Accept self-signed certificate"
    static let selfSignedHint = "Only for your own server."
    static let clientCert = "Client certificate"
    static let clientCertImported = "Imported"
    static let clientCertPassword = "Its password"
    static let clientCertReplace = "Replace certificate"
    static let clientCertRemove = "Remove certificate"
    /// Why a client certificate was not taken (a NORI_CERT_ code).
    static func certError(_ code: Int32) -> String {
        switch code {
        case NORI_CERT_FILE: return "The file can’t be read."
        case NORI_CERT_WRITE_FILE: return "The client certificate could not be saved."
        case NORI_CERT_PASSWORD: return "The password doesn’t open this certificate."
        case NORI_CERT_UNSUPPORTED: return "This certificate is encrypted in a way nori doesn’t read."
        default: return "This isn’t a .p12 certificate with its key."
        }
    }
    /// Why the proxy's sheet's fields are not a proxy (a NORI_PROXY_ code).
    static func proxyError(_ code: Int32) -> String {
        switch code {
        case NORI_PROXY_NOT_SOCKS5: return "Only SOCKS5 proxies work here."
        case NORI_PROXY_PORT: return "The proxy’s port is a number from 1 to 65535."
        case NORI_PROXY_LOGIN: return "The proxy’s login goes in its user and password fields, and a password needs a user."
        default: return "The proxy needs a host: a name or an IP address."
        }
    }
    static let equalizer = "Equalizer"
    static let presets = "Presets"
    static let graphic = "Graphic"
    static let parametric = "Parametric"
    static let band = "Band"
    static let removeBand = "Remove the band"
    static let narrower = "Narrower"
    static let wider = "Wider"
    static let eqHintGraphic = "Drag a point up or down."
    static let eqHintParametric = "Drag a band to move it, or touch the curve to add one."
    /// A parametric band's kind by its `EqKind` ordinal.
    static func bandKind(_ k: Int) -> String {
        ["Peak", "Low shelf", "High shelf", "Low pass", "High pass", "Band pass", "Notch", "All pass",
         "Low shelf (slope)", "High shelf (slope)"][safe: k] ?? ""
    }
    /// Which side a band is heard on, by its `BandChannel` ordinal.
    static func bandSide(_ c: Int) -> String { ["Both sides", "Left only", "Right only"][safe: c] ?? "" }
    /// The chosen band in a line: "125  +11.0 dB", a parametric one with its kind, width and side.
    static func eqBand(_ label: String, _ value: String, kind: Int?, width: String, side: Int, usesGain: Bool) -> String {
        guard let kind = kind else { return "\(label)  \(value) dB" }
        let gain = usesGain ? "  \(value) dB" : ""
        let w = kind >= 8 ? "slope" : "Q"
        return "\(label)\(gain)  ·  \(bandKind(kind))  ·  \(w) \(width)  ·  \(bandSide(side).lowercased())"
    }
    static let on = "On"
    static let off = "Off"
    static let refreshIndex = "Refresh the offline index"
    static let about = "About"
    static let version = "Version"
    static let streamed = "Streamed music"
    static let appearance = "Appearance"
    static let season = "Season"
    static let homeRows = "Home rows"
    static let holdToMove = "Hold a row to move it"
    /// A Home row by the name the core gives it.
    static func homeRow(_ name: String) -> String {
        switch name {
        case "Pinned": return "Favorite playlists"
        case "Playlists": return "Playlists"
        case "Recent": return "Recently played"
        case "Newest": return "Recently added"
        case "Frequent": return "Most played albums"
        case "TopSongs": return "Most played songs"
        case "Random": return "Random"
        default: return "Favorite albums"
        }
    }
    static let followSeasons = "Follow the calendar"
    /// A mode of the `theme` setting.
    static func mode(_ value: String) -> String {
        switch value {
        case "LIGHT": return "Day"
        case "DARK": return "Night"
        case "MIDNIGHT": return "Midnight"
        default: return "System"
        }
    }

    // The settings' groups, from Android's strings.xml (settings_group_*).
    static let groupPlaying = "Playback"
    static let groupPlayingSummary = "Crossfade, AutoMix, queue"
    static let groupSoundSummary = "Equalizer, volume, output"
    static let lookSummary = "Theme, colors, size"
    static let groupLyricsSummary = "Display and sources"
    static let groupLibrarySummary = "Lists, search, history"
    static let groupAboutSummary = "Version, updates, licenses"
    /// A season by the core's number (0 spring to 3 winter).
    static let seasons = [("Spring", "春"), ("Summer", "夏"), ("Autumn", "秋"), ("Winter", "冬")]
    private static let months = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"]
    /// "Winter comes in on 7 November".
    static func seasonNow(_ now: NoriSeasonNow) -> String {
        "\(seasons[Int(now.next)].0) comes in on \(now.next_day) \(months[Int(now.next_month) - 1])"
    }

    // What controls drawn as glyphs say to VoiceOver, from Android's strings.xml.
    static let pause = "Pause"
    static let next = "Next"
    static let previous = "Previous"
    static let close = "Close"
    static let more = "More"
    static let less = "Less"
    /// A page an artist's about part links to, by its own name (the core's `lastFm`, `musicBrainz`).
    static func link(_ page: String) -> String { page == "lastFm" ? "last.fm" : "MusicBrainz" }
    static let lyrics = "Lyrics"
    static let repeatMode = "Repeat"
    static let sort = "Sort"
    static let output = "Output"

    // History and the listening stats, from Android's strings.
    static let listeningStats = "Listening stats"
    static let clearHistory = "Clear history"
    static let listening = "Listening"
    static let whenYouListen = "When you listen"
    static let topSongs = "Top songs"
    static let topArtists = "Top artists"
    static let topAlbums = "Top albums"
    static let topGenres = "Top genres"
    /// A listening stats choice, by the core's name (`StatsPeriod`, `StatsSource`).
    static func statsChoice(_ name: String) -> String {
        ["Week": "Week", "Month": "Month", "Year": "Year", "AllTime": "All time", "Device": "This device", "ServerAccount": "All devices"][name] ?? name
    }
    /// Under the play count: the time listened; the server knows none.
    static func statsHeadline(server: Bool, ms: Int) -> String { server ? "plays on your server account" : "plays · \(Fmt.clock(ms: ms)) listened" }
    /// What the server account's figures are, or why they are missing or old (the core's `ServerHistory`).
    static func statsServerNote(_ h: String?) -> String {
        switch h {
        case "Unreached": return "Your server didn’t answer. Showing the plays fetched before."
        case "Unavailable": return "Your server doesn’t share listening history. It needs Navidrome 0.59 or later and a password login."
        default: return "Navidrome counts plays from when it was updated to 0.59, without skips or time listened."
        }
    }
    /// "Most around 21:00, mostly on Fridays".
    static func statsHabit(hour: Int, weekday: Int?) -> String {
        let days = ["Mondays", "Tuesdays", "Wednesdays", "Thursdays", "Fridays", "Saturdays", "Sundays"]
        guard let d = weekday, days.indices.contains(d) else { return "Most around \(hour):00" }
        return "Most around \(hour):00, mostly on \(days[d])"
    }
    /// What a number of the listening stats counts, by the core's `StatKind`.
    static func statKind(_ kind: String) -> String {
        ["Songs": "songs", "Artists": "artists", "Albums": "albums", "Skips": "skips", "ActiveDays": "active days", "DayStreak": "day streak"][kind] ?? kind
    }

    // The queue, from Android's strings.xml.
    static let queue = "Queue"
    static let history = "History"
    static let upNext = "Playing next"
    static func queueFrom(_ album: String) -> String { "From \(album)" }
    static let clear = "Clear"
    static let remove = "Remove"
    static let undo = "Undo"
    static func queueRemoved(_ title: String) -> String { "Removed “\(title)”" }
    static func queueCleared(_ count: Int) -> String { count == 1 ? "Cleared 1 song" : "Cleared \(count) songs" }

    // About, from Android's strings.xml.
    static let licences = "Licenses"
    static let supportTitle = "Support nori"
    static let supportLine = "nori is and always will be free."
    static let supportAmount = "Amount"
    static let supportOther = "Other"
    static let supportEveryMonth = "Every month"
    static let supportCurrency = "Currency"
    static let supportChoose = "Choose an amount"
    static func supportGive(_ amount: String, monthly: Bool) -> String { monthly ? "Give \(amount) a month" : "Give \(amount)" }
    static func supportLeast(_ amount: String) -> String { "At least \(amount)" }
    static func supportMost(_ amount: String) -> String { "At most \(amount)" }
    static let supportMonthly = "Monthly support"
    static let supportMonthlyOn = "On"
    static func supportEnds(_ day: String) -> String { "Ends \(day)" }
    static let supportCard = "Card and receipts"
    static let supportStop = "Stop"
    static let supportKeep = "Keep going"
    static func supportThanksMonths(_ n: Int) -> String { n == 1 ? "Thank you for a month of support." : "Thank you for \(n) months of support." }
    static let supportThanks = "Thank you"
    static let supportInSafari = "Finish in Safari, or scan to pay on your phone"
    static let supportOtherCurrency = "Your monthly support is in another currency"
    static let supportFailed = "The support service didn't answer"
    static let freeSoftware = "nori is free software"
    static let rustCore = "Rust core"
    static let fontsAndData = "Fonts and data"
    static let noLicenceText = "No license text to reproduce."
    static let licenceUnreadable = "The license text could not be read."

    // The song menu, from Android's strings.xml (menu_*, said_*, sleep_choice_*).
    static let addToPlaylist = "Add to playlist"
    static let newPlaylist = "New playlist"
    static let create = "Create"
    static let cancel = "Cancel"
    static let sortBy = "Sort by"
    static let sleepTimer = "Sleep timer"
    static let detailsTitle = "Details"
    static let excludedFromMixes = "Excluded from mixes"
    static let backInMixes = "Back in mixes"
    static let serverDownloading = "The server is downloading it into your library"
    static let removeFromPlaylist = "Remove from playlist"
    static let moveUp = "Move up"
    static let moveDown = "Move down"
    static func addedToPlaylist(_ name: String) -> String { "Added to \(name)" }
    /// A playlist of one source, `on`, which takes only that source's songs.
    static func takesOnlyItsSongs(_ name: String, on: String) -> String { "\(name) is on \(on), so it takes only songs from there" }
    static func playlistCreated(_ name: String) -> String { "Created \(name)" }
    static func deleteNamed(_ name: String) -> String { "Delete \(name)" }

    /// A song menu line by its code (`nori_ios_song_menu`'s `a`), with the fields it carries.
    static func songAction(_ code: Int, _ item: [String: Any]) -> String {
        switch code {
        case 0: return item["on"] as? Bool ?? true ? "Add to favorites" : "Remove from favorites"
        case 1: return "Play next"
        case 2: return "Add to queue"
        case 3: return addToPlaylist
        case 4: return "Remove download"
        case 5: return "Stop download"
        case 6: return "Download"
        case 7: return "Go to album"
        case 8:
            guard item["named"] as? Bool == true, let name = item["name"] as? String else { return "Go to artist" }
            return "Go to \(name)"
        case 9: return "Add to library"
        case 10: return "Sleep timer"
        case 11: return "Radio"
        case 13: return item["on"] as? Bool ?? true ? "Exclude from mixes" : "Include in mixes"
        case 14: return "Share link"
        default: return detailsTitle
        }
    }

    /// "30 minutes", "End of track", "After 3 songs", or "Off" (all zeros).
    static func sleepChoice(minutes: Int, end: Bool, songs: Int) -> String {
        if end { return "End of track" }
        if songs > 0 { return "After \(songs) songs" }
        if minutes > 0 { return "\(minutes) minutes" }
        return "Off"
    }

    /// The details sheet's rows as "Label: value", each only when known (Android's `Say.trackInfo`).
    static func details(_ d: [String: Any]) -> String {
        let text = { (k: String) -> String? in (d[k] as? String).flatMap { $0.trimmingCharacters(in: .whitespaces).isEmpty ? nil : $0 } }
        let number = { (k: String) -> Int? in (d[k] as? Int).flatMap { $0 > 0 ? $0 : nil } }
        let fixed = { (k: String, places: Int, sign: Bool) -> String? in
            (d[k] as? Double).map { String(format: sign ? "%+.\(places)f" : "%.\(places)f", $0) }
        }
        let artists = (d["artists"] as? [String] ?? []).joined(separator: ", ")
        let track = [number("disc").map { "disc \($0)" }, number("track").map { "track \($0)" }].compactMap { $0 }.joined(separator: ", ")
        let format = [text("suffix")?.uppercased(), text("type")].compactMap { $0 }.joined(separator: " · ")
        let quality = Fmt.quality(suffix: "", kbps: number("kbps") ?? 0, hz: number("hz") ?? 0, bits: number("bits") ?? 0)
        let gain = [fixed("trackGain", 2, true).map { "track \($0) dB" }, fixed("albumGain", 2, true).map { "album \($0) dB" },
                    fixed("peak", 3, false).map { "peak \($0)" }].compactMap { $0 }.joined(separator: " · ")
        let rows: [(String, String?)] = [
            ("Title", text("title")),
            ("Artist", artists.isEmpty ? text("artist") : artists),
            ("Album", text("album")),
            ("Track", track),
            ("Year", number("year").map(String.init)),
            ("Genre", text("genre")),
            ("Duration", number("seconds").map { Fmt.clock(ms: $0 * 1000) }),
            ("Format", format),
            ("Quality", quality),
            ("Size", number("bytes").map(Fmt.bytes)),
            ("ReplayGain", gain),
            ("BPM", number("bpm").map(String.init)),
            ("Plays (server)", number("plays").map(String.init)),
            ("Last played", text("played").map { String($0.prefix(16)).replacingOccurrences(of: "T", with: " ") }),
            ("Added", text("added").map { String($0.prefix(10)) }),
            ("Path", text("path")),
            ("MusicBrainz", text("mbid")),
            ("Comment", text("comment")),
            ("Id", text("id")),
        ]
        return rows.compactMap { label, v in v.flatMap { $0.isEmpty ? nil : "\(label): \($0)" } }.joined(separator: "\n")
    }

    // Remote control, from Android's strings_ui.xml (devices_*).
    static let playOn = "Play on"
    static let thisIPod = "This iPod"
    static let volume = "Volume"
    static let deviceIdle = "Idle"
    static func playingOn(_ device: String) -> String { "Playing on \(device)" }

    // Jams, from the desktop's words.rs (jam_*).
    static let jamGuest = "Jam"
    static let joinJam = "Join a Jam"
    static let joinJamHow = "Paste the invite link the host sent you."
    static let inviteLink = "Invite link"
    static let join = "Join"
    static let joining = "Joining…"
    static let notAnInvite = "That is not a jam invite. Paste the whole link the host sent you."
    static let ownJam = "That's your own jam"
    static let jamInviteEnded = "This jam has ended"
    static func jamJoinFailed(_ kind: Int32, code: Int32, detail: String) -> String {
        switch kind {
        case NORI_JAM_OWN: return ownJam
        case NORI_JAM_INVALID_INVITE: return notAnInvite
        case NORI_JAM_UNSUPPORTED_RELAY: return "This server does not support the nori jam relay."
        case NORI_JAM_BROWSER_LAN: return "Local network jams require the nori app."
        case NORI_JAM_INVALID_REPLY: return "The jam host returned an invalid reply."
        case NORI_JAM_LOCAL: return "Could not set up the local jam connection."
        default: return failure(code, detail, during: "Could not join the jam")
        }
    }
    static let leaveJam = "Leave"
    static let jamLeft = "You left the jam"
    static let curveOffered = "Tune the sound for these headphones?"
    static let curveApplied = "Sound tuned for these headphones"
    static let curveApply = "Apply"
    static let curveNotNow = "Not Now"
    static let curveUndo = "Undo"
    static let curveKeep = "Keep"
    static func analysisOfferTitle(_ n: Int) -> String { n == 1 ? "Analyze 1 downloaded song?" : "Analyze \(n) downloaded songs?" }
    /// Why, then the time (the core rounds it) and the battery it takes.
    static func analysisOfferText(minutes: Int, changed: Bool) -> String {
        let why = changed ? "AutoMix's analysis changed in this update." : "AutoMix mixes songs best once they're analyzed."
        let time = minutes == 0 ? "under a minute" : minutes < 60 ? "about \(minutes) min" : minutes % 60 == 0 ? "about \(minutes / 60) h" : "about \(minutes / 60) h \(minutes % 60) min"
        return "\(why) It takes \(time) and uses a lot of battery, so it's best while charging. Otherwise each is analyzed when it plays."
    }
    static let analysisOfferYes = "Analyze"
    static let analysisOfferNo = "Not Now"
    static func jamEnded(_ host: String) -> String { host.isEmpty ? "The jam ended" : "\(host) ended the jam" }
    static let listenHere = "Listen Here"
    static let playingHere = "Playing Here"
    static let youAskedFor = "You Asked For"
    static let asked = "Asked"
    static func jamOf(_ host: String) -> String { "\(host)’s Jam" }
    static func listening(_ n: Int) -> String { n == 0 ? "no one yet" : "\(n) listening" }
    /// The jam on the player: "Jam · Desk · 2 listening".
    static func jamStrip(_ host: String, _ n: Int) -> String { "Jam · \(host) · \(listening(n))" }
    /// A jam guest paused its own listening; play joins the jam again.
    static let jamPausedHere = "Paused here · Jam still playing"
    static func waitingFor(_ host: String) -> String { "Waiting for \(host)" }
    /// Why a guest who asked to listen along does not, by `nori_ios_jam` listening code.
    static func jamAlong(_ code: Int) -> String? {
        switch code {
        case 2: return "The host doesn't let guests listen along right now. You can still ask for songs."
        case 3: return "This server doesn't let guests listen along. You can still ask for songs."
        case 4: return "The host's songs don't play on this device: it's on another network. You can still ask for songs."
        default: return nil
        }
    }

    /// A device's answer to the last thing asked of it, by `nori_ios_remote_devices` refusal code.
    static func refused(_ code: Int) -> String? {
        switch code {
        case 1: return "The queue changed there. Try again."
        case 2: return "That device said no."
        case 3: return "That is no longer there."
        case 4: return "Too many songs waiting."
        case 5: return "That device plays from another source."
        case 6: return "Its songs are files on one device and play only there."
        default: return nil
        }
    }

    // The Sound page, from Android's strings.xml (devices, output_*, device_*, autoeq_*).
    static let sound = "Sound"
    static let devices = "Devices"
    static let playingNow = "Playing now"
    static let automatic = "Automatic"
    static let flat = "Flat"
    static let noProcessing = "No processing"
    static let leaveAsIs = "Leave as is"
    static let savedProfile = "Saved profile"
    static let forgetDevice = "Forget this device"
    static let headphonePresets = "Headphone presets"
    static let autoeqCurves = "AutoEQ curves"
    static let autoeqAbout = "AutoEQ measures headphones and publishes a correction curve for each: 850 kB from github.com, then searched on this iPod."
    static let downloadTheList = "Download the list"
    static let refreshList = "Refresh list"
    static let autoeqNoCurve = "AutoEQ has no curve for that one, so it's left out of the list from now on."
    static let nothingMatches = "Nothing matches"
    static let failed = "Failed"

    static func autoeqSearch(_ n: Int) -> String { "Search \(n) headphones" }
    static func autoeqApplied(_ name: String) -> String { "Applied \(name). The equalizer screen now holds that curve." }
    /// Who measured it, the form and the target, whichever are known.
    static func autoeqCaption(_ c: Curve) -> String { [c.source, c.form, c.target].filter { !$0.isEmpty }.joined(separator: " · ") }
    static func autoeqShort(_ c: Curve) -> String { "\(c.source) · \(c.form)" }

    /// Where a device is plugged in, when worth saying, by `nori_ios_devices` port code.
    static func outputKind(port: Int) -> String? {
        switch port {
        case 2: return "USB"
        case 3: return "Bluetooth"
        default: return nil
        }
    }

    /// What the output button says to VoiceOver: "Output: Wired headphones".
    static func outputDescription(port: Int, name: String?) -> String { "Output: " + outputLabel(port: port, name: name) }

    /// A device's name: its own, or the app's for one without. The iPod has no phone speaker.
    static func outputName(port: Int, name: String?) -> String {
        switch port {
        case 0: return "Speaker"
        case 1: return "Wired headphones"
        case 2: return name ?? "DAC"
        case 3: return name ?? "device"
        default: return name ?? "Other output"
        }
    }

    /// "Bluetooth: Buds", "Wired headphones".
    static func outputLabel(port: Int, name: String?) -> String {
        let named = outputName(port: port, name: name)
        return outputKind(port: port).map { "\($0): \(named)" } ?? named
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
    static func choiceDetail(code: Int, autoApply: Bool) -> String {
        switch code {
        case 0: return autoApply ? "Uses a matching AutoEQ curve when one is known" : "Offers a matching AutoEQ curve when one is known"
        case 1: return "Nothing switches and nothing is offered"
        case 2: return "The equalizer off on this device"
        default: return "No equalizer or effects on this device"
        }
    }

    static func deviceIntro(kind: String?) -> String {
        "What music played through \(kind.map { "this \($0) device" } ?? "this") sounds like. It switches by itself whenever the device connects."
    }

    /// Rows shown only while the setting they refine is on, as on Android: how autofill chooses, only
    /// while it adds something.
    static let shownWhen: [String: String] = [
        "autoFillBasis": "autoFill", "autoFillRemote": "autoFill",
    ]

    /// A setting's value in words; the few whose names say too little have their own.
    static func choice(_ name: String, _ value: String) -> String {
        switch (name, value) {
        case ("autoFill", "OFF"): return "Stop"
        case ("autoFill", "SONGS"): return "Add songs"
        case ("autoFill", "ALBUMS"): return "Add albums"
        case ("replayGain", "TRACK"): return "Song"
        case ("autoFillBasis", "SIMILAR"): return "Similar music"
        case ("autoFillBasis", "ARTIST"): return "The same artist"
        case ("autoFillBasis", "GENRE"): return "The same genre"
        case ("autoFillBasis", "ERA"): return "The same era"
        case ("autoMix", "DJ"), ("autoMix", "Dj"): return "DJ"
        case ("swipeRight", "NONE"), ("swipeLeft", "NONE"): return "Nothing"
        case ("swipeRight", "QUEUE"), ("swipeLeft", "QUEUE"): return addToQueue
        case ("swipeRight", "PLAY_NEXT"), ("swipeLeft", "PLAY_NEXT"): return playNext
        case ("swipeRight", "FAVOURITE"), ("swipeLeft", "FAVOURITE"): return favorite
        case ("swipeRight", "DOWNLOAD"), ("swipeLeft", "DOWNLOAD"): return download
        default: return choice(value)
        }
    }

    static func choice(_ value: String) -> String {
        switch value {
        case "true": return "On"
        case "false": return "Off"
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
            return out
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
        return h > 0 ? String(format: "%d:%02d:%02d", h, m, sec) : String(format: "%d:%02d", m, sec)
    }

    /// "42 min", "1 hr 5 min".
    static func length(seconds: Int) -> String {
        let m = (seconds + 30) / 60
        if m < 60 { return "\(m) min" }
        let (h, rest) = (m / 60, m % 60)
        return rest == 0 ? "\(h) hr" : "\(h) hr \(rest) min"
    }

    static func bytes(_ n: Int) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(n), countStyle: .file)
    }

    /// "FLAC · 24-bit · 96 kHz", "MP3 · 320 kbps".
    static func quality(suffix: String, kbps: Int, hz: Int, bits: Int) -> String {
        var parts: [String] = []
        if !suffix.isEmpty { parts.append(suffix.uppercased()) }
        if bits > 0 { parts.append("\(bits)-bit") }
        if hz > 0 {
            let k = Double(hz) / 1000
            parts.append(k == k.rounded() ? "\(Int(k)) kHz" : String(format: "%.1f kHz", k))
        }
        if bits == 0 && kbps > 0 { parts.append("\(kbps) kbps") }
        return parts.joined(separator: " · ")
    }
}
