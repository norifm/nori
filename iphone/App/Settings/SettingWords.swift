import Foundation

/// What the shared settings pages say (crates/settings/src/settings_pages.rs), as Android words them.
enum SettingWords {
    static func title(_ name: String) -> String {
        switch name {
        case "crossfadeSec": return L("Crossfade")
        case "autoMix": return L("AutoMix")
        case "crossfadeKeepAlbums": return L("Keep albums gapless")
        case "skipExplicit": return L("Skip explicit songs")
        case "autoFill": return L("When the queue ends")
        case "autoFillBasis": return L("Choose by")
        case "autoFillRemote": return L("Include remote songs")
        case "autoFillLive": return L("Include live songs")
        case "similarListenBrainz": return L("Similar music from ListenBrainz")
        case "offlineMode": return L("Offline mode")
        case "bridgeOffline": return L("Play downloads when offline")
        case "autoEqEnabled": return L("AutoEQ for headphones")
        case "profilePerOutput": return L("Separate settings for each device")
        case "soundBypass": return L("Bypass EQ and effects")
        case "headphoneSound": return L("Headphone sound")
        case "compressor": return L("Compressor")
        case "replayGain": return L("Volume leveling")
        case "loudnessLevel": return L("Target loudness")
        case "volumeBoostDb": return L("Volume boost")
        case "hiRes": return L("High-precision audio")
        case "maxRate": return L("Sample rate limit")
        case "season": return L("Season")
        case "theme": return L("Appearance")
        case "language": return L("Language")
        case "hideStatusBar": return L("Hide the status bar")
        case "keepAwake": return L("Keep the screen on")
        case "burnInProtection": return L("Burn-in protection")
        case "liveActivity": return L("Live Activity")
        case "dimWhenIdle": return L("Dim when untouched")
        case "dimLevel": return L("Dimming")
        case "motion": return L("Motion")
        case "lyricsSweep": return L("Fill in words as they're sung")
        case "lyricsSize": return L("Text size")
        case "lyricsTranslation": return L("Show translations")
        case "lyricsKeepScreenOn": return L("Keep the screen on")
        case "lyricsOnline": return L("Find missing lyrics online")
        case "lyricsPreferWords": return L("Prefer word-by-word lyrics")
        case "tapAction": return L("Choosing a song")
        case "swipeRight": return L("Swipe right")
        case "swipeLeft": return L("Swipe left")
        case "playlistNotes": return L("Playlist descriptions")
        case "tasteModel": return L("Keep listening history")
        case "queueOffer": return L("Continue from other devices")
        case "thirdPartyLookups": return L("Look things up online")
        case "updateImports": return L("Sync imported playlists")
        case "remoteControl": return L("Remote control and Jams")
        case "castDevices": return L("Cast to speakers and TVs")
        case "castOriginal": return L("Cast the original file")
        case "sync": return L("Use a sync server")
        case "syncServer": return L("Sync server address")
        case "castVolumeStep": return L("Volume key step")
        case "wifi": return L("Quality on Wi-Fi")
        case "mobile": return L("Quality on mobile data")
        case "download": return L("Quality for downloads")
        case "songsAheadWifi": return L("Prepare songs ahead on Wi-Fi")
        case "songsAheadMobile": return L("Prepare ahead on mobile")
        case "cacheMb": return L("Space for streamed music")
        case "altMaxBitRate": return L("Bitrate limit on the second address")
        case "updateCheck": return L("Check automatically")
        case "updateBeta": return L("Beta updates")
        default: return name
        }
    }

    /// What the settings' search also finds a setting by.
    @MainActor static func hint(_ name: String) -> String {
        switch name {
        case "crossfadeSec": return L("One song fades into the next")
        case "autoMix": return L("Blends songs matching the beat: smooth, or DJ mixes with loops, tempo bends, risers and double drops")
        case "crossfadeKeepAlbums": return L("No mixing between songs of the same album")
        case "skipExplicit": return L("Songs your server marks explicit")
        case "autoFill": return L("Keep playing, autofill, songs, albums, more music")
        case "autoFillBasis": return L("Similar music, the same artist, genre or era")
        case "autoFillRemote": return L("Let autoplay pick songs not in your library yet")
        case "autoFillLive": return L("Let autoplay pick live recordings")
        case "similarListenBrainz": return L("Asks ListenBrainz for instant mixes and autoplay. Sends the artist and song name")
        case "bridgeOffline": return L("If the server drops, keep playing from downloads")
        case "autoEqEnabled": return detail(name)
        case "profilePerOutput": return L("Each device keeps its own equalizer settings")
        case "soundBypass": return detail(name)
        case "headphoneSound": return L("Crossfeed, bs2b, virtualizer, spatial, surround, out of your head")
        case "compressor": return L("Evens out quiet and loud parts")
        case "replayGain": return L("ReplayGain, normalization, loudness. Quiet and loud songs play at the same level")
        case "loudnessLevel": return L("LUFS, loudness target, −23, −18, −14")
        case "volumeBoostDb": return L("Louder, gain, amplify, limiter")
        case "hiRes": return L("Plays 24-bit files in full, effects in floating point")
        case "maxRate": return L("Songs above the limit play at a lower sample rate.")
        case "season": return L("Theme colors: spring, summer, autumn, winter")
        case "hideStatusBar": return L("Full screen. Hides the clock and battery bar at the top")
        case "keepAwake": return L("Screen timeout. Stay awake while sideways or charging")
        case "burnInProtection": return L("OLED, dock, stand, charger. Moves pixels so nothing burns in")
        case "liveActivity": return L("The song on the Lock Screen and in the Dynamic Island")
        case "dimWhenIdle": return L("Dock, stand. Darken an untouched screen")
        case "motion": return L("Animations, less movement, reduce motion, e-ink screen, still player")
        case "lyricsSweep": return L("For lyrics timed word by word")
        case "lyricsTranslation": return L("When your server has them")
        case "lyricsKeepScreenOn": return L("While lyrics are shown and music plays")
        case "lyricsOnline": return L("Asks the lyrics sources. Sends the artist, song and album name")
        case "lyricsPreferWords": return L("Keeps looking past lyrics timed line by line")
        case "tapAction": return L("What opening a song in a list does")
        case "playlistNotes": return L("Playlist notes below the title")
        case "tasteModel": return L("Stored on this device. Powers mixes and stats")
        case "thirdPartyLookups": return L("Missing lyrics and the AutoEQ headphone list. Third-party lookups")
        case "updateImports": return L("Once a day, while nori is open")
        case "remoteControl": return L("Remote control, play on another device, Jam, group session, listen together")
        case "castDevices": return L("DLNA and Chromecast devices on your network")
        case "castOriginal": return L("No equalizer or AutoMix. The device must reach your server")
        case "sync": return L("Pairing, profile sync between your devices")
        case "syncServer": return L("Self-hosted sync server, custom server, auth key")
        case "castVolumeStep": return L("How far a volume key moves the volume while casting")
        case "songsAheadWifi": return L("Preload, prefetch, buffer and cache upcoming songs and lyrics")
        case "cacheMb": return L("How much streamed music to keep on this device")
        case "updateCheck": return L("At most once a day, from GitHub")
        case "LyricsSources": return L("Which lyrics services are asked, and in what order")
        case "YourDevices": return L("Pair or unpair a device, sync profiles")
        case "SyncLibrary": return L("Song names kept on this device so search works without a connection")
        case "ClearStream": return L("Clear the streamed music. Downloads stay")
        case "ClearCovers": return L("Clear the covers. They are fetched again when needed")
        case "ClearLyrics": return L("Clear the lyrics cache. Lyrics found online are looked up again")
        case "CheckUpdate": return L("A newer version of nori from its GitHub releases")
        case "MakeBackup", "RestoreBackup": return L("backup export import restore save file password move phone")
        case "stored": return L("Streamed music, covers, downloads and the library")
        case "Licences": return L("Open source libraries, fonts and data, and their terms")
        case "BINILYRICS", "BETTER_LYRICS", "PAXSENIX": return L("Lyrics service. Apple Music's lyrics, syllable by syllable")
        case "LYRICS_PLUS": return L("Lyrics service. YouLy+, syllable by syllable")
        case "PAXSENIX_MUSIXMATCH": return L("Lyrics service. Word by word, with a key")
        case "UNISON": return L("Lyrics service. Open, written and timed by listeners, word by word")
        case "NETEASE": return L("Lyrics service. Word by word, strong on Chinese music")
        case "KUGOU": return L("Lyrics service. Word by word, Chinese, Japanese and Korean music")
        case "LRCLIB": return L("Lyrics service. Open, run by volunteers")
        case "PAXSENIX_SPOTIFY": return L("Lyrics service. Spotify's lyrics, with a key")
        case "YOUTUBE_MUSIC": return L("Lyrics service. Not timed")
        case "updateBeta": return L("Test versions of the next release. They may have bugs")
        default: return ""
        }
    }

    /// The names of a setting's values, in the options' order; nil for one worded by its number.
    private static func names(_ name: String) -> [String]? {
        switch name {
        case "autoFill": return [L("Stop"), L("Add songs"), L("Add albums")]
        case "autoMix": return [L("Off"), L("Smooth"), L("DJ")]
        case "autoFillBasis": return [L("Similar music"), L("The same artist"), L("The same genre"), L("The same era")]
        case "headphoneSound": return [L("Off"), L("Natural"), L("Wide")]
        case "compressor": return [L("Off"), L("Light"), L("Car"), L("Night")]
        case "replayGain": return [L("Off"), L("Song"), L("Album"), L("Auto")]
        case "loudnessLevel": return [L("Quiet"), L("Normal"), L("Loud")]
        case "maxRate": return [L("No limit"), L("48 kHz"), L("96 kHz"), L("192 kHz")]
        case "season": return [L("Follow the seasons"), L("Spring"), L("Summer"), L("Autumn"), L("Winter")]
        case "theme": return [L("System"), L("Day"), L("Night"), L("Midnight")]
        case "language": return [L("System"), "English", "Español", "Polski", "简体中文", "繁體中文"]
        case "motion": return [L("Full"), L("Reduced"), L("E-ink")]
        case "hideStatusBar": return [L("Sideways"), L("Upright"), L("Burn-in protection")]
        case "keepAwake": return [L("Sideways"), L("Upright"), L("Charging")]
        case "dimWhenIdle": return [L("Never"), L("30 s"), L("1 min"), L("5 min")]
        case "dimLevel": return [L("Light"), L("Medium"), L("Strong")]
        case "tapAction": return [L("Plays the list from there"), L("Plays only that song"), L("Adds it to the queue"), L("Plays it next")]
        case "swipeRight": return [L("Nothing"), L("Add to queue"), L("Play next"), L("Favorite"), L("Download")]
        case "swipeLeft": return [L("Nothing"), L("Add to queue"), L("Play next"), L("Favorite"), L("Download")]
        default: return nil
        }
    }

    static func section(_ id: String) -> String {
        switch id {
        case "Accounts": return L("Profiles")
        case "MusicFolders", "ThisServer": return L("This profile")
        case "Between": return L("Between songs")
        case "Autoplay": return L("Autoplay")
        case "Queue": return L("Queue")
        case "Equalizer": return L("Equalizer")
        case "Effects": return L("Effects")
        case "Volume": return L("Volume")
        case "Output": return L("Output")
        case "Theme": return L("Theme")
        case "Home": return L("Layout")
        case "HomeRows": return L("Home rows")
        case "HomeHidden": return L("Not shown")
        case "Screen": return L("Screen")
        case "ScreenProtection": return L("Screen protection")
        case "Motion": return L("Motion")
        case "Display": return L("Display")
        case "Sources": return L("Online lyrics")
        case "AskedOrder": return L("Source order")
        case "Lists": return L("Song actions")
        case "Playlists": return L("Playlists")
        case "Search": return L("Search")
        case "History": return L("Listening history")
        case "Online": return L("Online services")
        case "Devices": return L("Other devices")
        case "Streaming": return L("Streaming")
        case "Buffering": return L("Buffering")
        case "Downloads": return L("Downloads")
        case "Storage": return L("Storage")
        case "Backup": return L("Backup")
        case "Updates": return L("Updates")
        default: return ""
        }
    }

    /// A settings page's name and the line under it.
    static func page(_ id: String) -> (name: String, line: String) {
        switch id {
        case "Servers": return (L("Profiles"), L("Accounts and music folders"))
        case "Playing": return (L("Playback"), L("Transitions, queue and autoplay"))
        case "Sound": return (L("Sound"), L("Equalizer, effects and output"))
        case "Look": return (L("Appearance"), L("Theme, layout and screen"))
        case "Lyrics": return (L("Lyrics"), L("Display and sources"))
        case "LyricsSources": return (L("Lyrics sources"), "")
        case "SetupOnline": return (L("Online extras"), "")
        case "Library": return (L("Library"), L("Lists, search, history"))
        case "Devices": return (L("Devices"), L("Remote control and Jams"))
        case "Data": return (L("Downloads and storage"), L("Quality, downloads and space"))
        case "About": return (L("About"), L("Version, updates, licenses"))
        case "HomeRows": return (L("Home rows"), "")
        default: return (id, "")
        }
    }

    /// A lyrics service's name and what it is good at.
    static func service(_ id: String) -> (name: String, about: String) {
        switch id {
        case "BINILYRICS": return (L("BiniLyrics"), L("Apple Music's lyrics, syllable by syllable, from a volunteer's copy. Unofficial."))
        case "BETTER_LYRICS": return (L("BetterLyrics"), L("Apple Music's lyrics, syllable by syllable. Finds more with a key. Unofficial."))
        case "PAXSENIX": return ("PaxSenix", L("Apple Music's lyrics, syllable by syllable, looked up another way. Unofficial."))
        case "LYRICS_PLUS": return (L("LyricsPlus"), L("Apple Music's lyrics and others', syllable by syllable, from volunteers. Unofficial."))
        case "PAXSENIX_MUSIXMATCH": return (L("PaxSenix: Musixmatch"), L("Musixmatch's lyrics, often word by word. Needs a PaxSenix key."))
        case "UNISON": return (L("Unison"), L("Open, written and timed by listeners. Many songs word by word."))
        case "NETEASE": return (L("NetEase Cloud Music"), L("The Chinese streaming service's own lyrics, often word by word. Unofficial."))
        case "KUGOU": return (L("KuGou"), L("Strong on Chinese, Japanese and Korean music, often word by word. Unofficial."))
        case "LRCLIB": return (L("LRCLIB"), L("Open and run by volunteers. Timed line by line, some songs word by word."))
        case "PAXSENIX_SPOTIFY": return (L("PaxSenix: Spotify"), L("Spotify's lyrics, timed line by line. Needs a PaxSenix key."))
        case "YOUTUBE_MUSIC": return (L("YouTube Music"), L("The words YouTube Music shows for the song. Not timed. Unofficial."))
        default: return (id, "")
        }
    }

    /// An option in words.
    static func option(_ name: String, _ value: String, in options: [String]? = nil) -> String {
        if let names = names(name) {
            let all = options ?? specs[name] ?? []
            return all.firstIndex(of: value).flatMap { names[safe: $0] } ?? value
        }
        switch name {
        case "crossfadeSec": return value == "0" ? L("Off") : LF("%@ s", value)
        case "castVolumeStep": return "\(value)%"
        case "lyricsSize": return [L("Small"), L("Medium"), L("Large")][safe: Int(value) ?? 9] ?? value
        case "wifi", "mobile", "download":
            let parts = value.split(separator: ":", maxSplits: 1).map(String.init), rate = Int(parts.first ?? "") ?? 0
            switch parts.count > 1 ? parts[1] : "" {
            case "": return L("Original")
            case "mp3": return "MP3 \(rate)"
            case "opus": return "Opus \(rate)"
            default: return value
            }
        case "cacheMb":
            let mb = Int(value) ?? 0
            return mb >= 1024 && mb % 1024 == 0 ? "\(mb / 1024) GB" : "\(mb) MB"
        case "songsAheadWifi", "songsAheadMobile": return value == "1" ? L("Next song") : Say.songs(Int(value) ?? 0)
        case "altMaxBitRate": return value == "0" ? L("No limit") : "\(value) kbps"
        default: return value
        }
    }

    /// Every setting's options, by name, from the library.
    private static let specs: [String: [String]] = Dictionary((takenJSON(nori_ios_settings()) as? [[String: Any]] ?? []).compactMap { s in (s["name"] as? String).map { ($0, s["options"] as? [String] ?? []) } }, uniquingKeysWith: { a, _ in a })

    /// The line under a setting: how things stand, or what it costs.
    @MainActor static func detail(_ name: String) -> String {
        switch name {
        case "autoEqEnabled":
            if Setting.value("thirdPartyLookups") == "false" { return L("Turn on online lookups in Library.") }
            return Setting.value("autoEqAuto") == "true" ? L("Apply a preset when headphones connect.") : L("Suggest a preset when headphones connect.")
        case "headphoneSound":
            switch Setting.value(name) {
            case "NATURAL": return L("Blends the left and right channels slightly.")
            case "WIDE": return L("Makes the stereo image wider.")
            default: return ""
            }
        case "hiRes": return L("Use floating point when supported.")
        case "soundBypass": return L("Volume leveling and transitions still apply.")
        case "autoMix": return L("Uses more battery while songs are measured")
        case "similarListenBrainz": return L("Shares artist and song names")
        case "liveActivity": return L("The song on the Lock Screen and in the Dynamic Island")
        case "castOriginal": return L("No equalizer or AutoMix. The device must reach your server")
        default: return ""
        }
    }

    static var equalizer: String { L("Equalizer") }
    static var homeRows: String { L("Home rows") }
    static var lyricsSources: String { L("Lyrics sources") }
    static var lyricsSourcesNone: String { L("None on") }
    static var downloads: String { L("Downloads") }
    static var yourDevices: String { L("Your devices") }
    static var offlineSearch: String { L("Offline search") }
    static var update: String { L("Update") }
    static var updating: String { L("Updating…") }
    static var downloadLibrary: String { L("Download the whole library") }
    static var downloadLibraryDetail: String { L("Every song, at the download quality.") }
    static var streamed: String { L("Streamed music") }
    static var streamedDetail: String { L("Oldest goes first. Downloads stay.") }
    static var covers: String { L("Covers") }
    static var coversDetail: String { L("Fetched again when needed.") }
    static var lyricsCache: String { L("Lyrics") }
    static var clear: String { L("Clear") }
    static var backUp: String { L("Back up") }
    static var backUpDetail: String { L("Settings, sound profiles and plugins, server passwords included, locked with a password.") }
    static var restore: String { L("Restore a backup") }
    static var restoreDetail: String { L("Its settings replace these. Your profiles stay.") }
    static var stored: String { L("Stored on this device") }
    static var storedLibrary: String { L("Library index") }
    static var unsent: String { L("Changes not sent") }
    static var sourcesNote: String { L("Your server's lyrics always come first. Among these, the best match wins; the order breaks ties.") }
    static var sourcesNoteOff: String { L("Off while Find missing lyrics online is off.") }
    static var off: String { L("Off") }
    static var on: String { L("On") }
    static var bypassed: String { L("EQ and effects bypassed") }
    static var follow: String { L("Follow the seasons") }
    static var plugins: String { L("Plugins") }
    static var pluginsLine: String { L("Music sources, sounds and more") }
    static var clearLyricsTitle: String { L("Clear the lyrics cache?") }
    static var boost: String { L("Volume boost") }
}
