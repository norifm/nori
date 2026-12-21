// Ported from nori-dlna (https://github.com/Askamov/nori-dlna). Copyright (C) 2026 Askamov.
// Licensed under the MIT License; see LICENSE-nori-dlna beside this file.

//! UPnP's wire formats, with no I/O: the SSDP search and its answers, a device's description, SOAP
//! calls and their answers.

use crate::casters::{SoundFormat, SOUND_CHANNELS, SOUND_RATE};
use crate::sink::Encoding;

/// Where SSDP searches go.
pub(crate) const GROUP: &str = "239.255.255.250";
pub(crate) const PORT: u16 = 1900;

/// A renderer found on the network.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Renderer {
    /// Its UDN.
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) transport: Service,
    /// RenderingControl, if it has one: its volume.
    pub(crate) rendering: Option<Service>,
    /// ConnectionManager, if it has one: what it plays (GetProtocolInfo).
    pub(crate) connection: Option<Service>,
}

/// A service of a renderer's: where it is called, and its type with the version the renderer has, which
/// some want to be called by.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Service {
    pub(crate) control: String,
    pub(crate) kind: String,
}

/// The search every media renderer answers within a second.
pub(crate) fn search() -> String {
    format!("M-SEARCH * HTTP/1.1\r\nHOST: {GROUP}:{PORT}\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n")
}

/// The URL of the device's description, in its answer to the search.
pub(crate) fn location(answer: &str) -> Option<&str> {
    answer
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("location"))
        .map(|(_, url)| url.trim())
        .filter(|url| !url.is_empty())
}

/// What is in the first element `tag`, as written (entities and all). Some renderers write it with a
/// prefix or attributes (`<CurrentVolume dt:dt="ui2">`).
pub(crate) fn text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let mut at = 0;
    loop {
        let open = at + xml[at..].find('<')? + 1;
        let end = open + xml[open..].find('>')?;
        let name = xml[open..end].split([' ', '\t', '\r', '\n', '/']).next().unwrap_or_default();
        at = end + 1;
        if name.rsplit(':').next() == Some(tag) {
            if xml[..end].ends_with('/') {
                return Some("");
            }
            let to = at + xml[at..].find(&format!("</{name}"))?;
            return Some(xml[at..to].trim());
        }
    }
}

/// The renderer a description fetched from `location` describes; none if it has no AVTransport.
pub(crate) fn renderer(description: &str, location: &str) -> Option<Renderer> {
    let base = text(description, "URLBase").filter(|b| !b.is_empty()).unwrap_or(location);
    let control = |service: &str| {
        let wanted = format!(":service:{service}:");
        description.split("<service>").skip(1).find_map(|rest| {
            let service = rest.split("</service>").next()?;
            let kind = text(service, "serviceType").filter(|kind| kind.contains(&wanted))?;
            text(service, "controlURL").map(|path| Service { control: resolve(base, &unescape(path)), kind: kind.to_string() })
        })
    };
    Some(Renderer {
        id: text(description, "UDN")?.to_string(),
        name: unescape(text(description, "friendlyName")?),
        transport: control("AVTransport")?,
        rendering: control("RenderingControl"),
        connection: control("ConnectionManager"),
    })
}

/// `path` of a description at `base`, as a whole URL.
fn resolve(base: &str, path: &str) -> String {
    if path.contains("://") {
        return path.to_string();
    }
    let host = base.find("://").map_or(0, |at| at + 3);
    let origin = base[host..].find('/').map_or(base, |slash| &base[..host + slash]);
    if path.starts_with('/') {
        return format!("{origin}{path}");
    }
    let folder = base.rfind('/').filter(|&at| at >= host).map_or(origin, |at| &base[..at]);
    format!("{folder}/{path}")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub(crate) fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// The SOAPACTION header of `action` of the service of type `kind`.
pub(crate) fn soap_action(kind: &str, action: &str) -> String {
    format!("\"{kind}#{action}\"")
}

/// The body that calls `action` with `args`, in their order.
pub(crate) fn envelope(kind: &str, action: &str, args: &[(&str, &str)]) -> String {
    let args: String = args.iter().map(|(name, value)| format!("<{name}>{}</{name}>", escape(value))).collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{kind}\">{args}</u:{action}></s:Body></s:Envelope>"
    )
}

/// How nori's sound is sent to a renderer whose ConnectionManager plays `sink` (GetProtocolInfo's
/// `Sink`: protocolInfo entries, comma-separated): the encoding, and the type as the renderer names it,
/// for the DIDL. WAV first, then L16, then FLAC, as LMS-uPnP picks from the same list; WAV when the
/// renderer names none of them (or nothing at all).
pub(super) fn sound_format(sink: &str) -> SoundFormat {
    let mut pcm = None;
    let mut flac = None;
    for entry in sink.split(',') {
        let mut fields = entry.trim().split(':');
        if !fields.next().is_some_and(|s| s.eq_ignore_ascii_case("http-get")) {
            continue;
        }
        let Some(mime) = fields.nth(1) else { continue };
        let mut parts = mime.split(';');
        let kind = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
        match kind.as_str() {
            "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => return SoundFormat { encoding: Encoding::Wav, rate: SOUND_RATE, mime: kind },
            "audio/l16" => {
                let (mut rate, mut channels) = (SOUND_RATE, SOUND_CHANNELS);
                for (key, value) in parts.filter_map(|part| part.split_once('=')) {
                    if key.trim().eq_ignore_ascii_case("rate") {
                        rate = value.trim().parse().unwrap_or(0);
                    } else if key.trim().eq_ignore_ascii_case("channels") {
                        channels = value.trim().parse().unwrap_or(0);
                    }
                }
                if channels == SOUND_CHANNELS && (rate == SOUND_RATE || (rate == 48_000 && pcm.is_none())) {
                    pcm = Some(rate);
                }
            }
            "audio/flac" | "audio/x-flac" => flac = Some(kind),
            _ => {}
        }
    }
    if let Some(rate) = pcm {
        SoundFormat { encoding: Encoding::Pcm16, rate, mime: Encoding::Pcm16.content_type(rate, SOUND_CHANNELS) }
    } else if let Some(mime) = flac {
        SoundFormat { encoding: Encoding::Flac, rate: SOUND_RATE, mime }
    } else {
        SoundFormat::wav()
    }
}

/// The names one audio format goes by.
const SAME: [&[&str]; 6] = [
    &["audio/flac", "audio/x-flac"],
    &["audio/mpeg", "audio/mp3", "audio/x-mp3", "audio/mpeg3", "audio/x-mpeg"],
    &["audio/wav", "audio/x-wav", "audio/wave", "audio/vnd.wave"],
    &["audio/mp4", "audio/x-m4a", "audio/m4a"],
    &["audio/ogg", "application/ogg", "audio/x-ogg"],
    &["audio/aiff", "audio/x-aiff"],
];

/// The name `sink` (GetProtocolInfo's) has for the format `mime`, when it lists it only by another: a
/// renderer may refuse a type it doesn't list. None when `mime` will do.
pub(crate) fn other_name(sink: &str, mime: &str) -> Option<&'static str> {
    let lists = |name: &str| {
        sink.split(',').any(|entry| {
            let mut fields = entry.trim().split(':');
            fields.next().is_some_and(|s| s.eq_ignore_ascii_case("http-get")) && fields.nth(1).is_some_and(|m| m.split(';').next().unwrap_or_default().trim().eq_ignore_ascii_case(name))
        })
    };
    let names = SAME.iter().find(|names| names.iter().any(|n| n.eq_ignore_ascii_case(mime)))?;
    if lists(mime) {
        return None;
    }
    names.iter().copied().find(|name| lists(name))
}

/// What a renderer shows of a song, and how long it is.
#[derive(Default)]
pub(crate) struct About<'a> {
    pub(crate) title: &'a str,
    pub(crate) artist: &'a str,
    pub(crate) album: &'a str,
    pub(crate) cover: Option<&'a str>,
    /// 0 when unknown.
    pub(crate) length_ms: u64,
}

/// What tells a renderer that `url` is music of type `mime`, with DLNA's `features` (`*` when none):
/// some refuse a URL that comes without it.
pub(crate) fn didl(url: &str, mime: &str, features: &str, about: &About) -> String {
    let tag = |name: &str, value: &str| if value.is_empty() { String::new() } else { format!("<{name}>{}</{name}>", escape(value)) };
    let duration = if about.length_ms > 0 { format!(" duration=\"{}.000\"", clock(about.length_ms)) } else { String::new() };
    // DLNA renderers look for a cover by its image profile: some show none without it. JPEG_TN is the
    // one every renderer knows (the DLNA guidelines make it the cover every item should have).
    let cover = match about.cover.filter(|c| !c.is_empty()) {
        Some(url) => format!("<upnp:albumArtURI dlna:profileID=\"JPEG_TN\">{}</upnp:albumArtURI>", escape(url)),
        None => String::new(),
    };
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\" xmlns:dlna=\"urn:schemas-dlna-org:metadata-1-0/\"><item id=\"0\" parentID=\"-1\" restricted=\"1\">{}{}{}{}{}<upnp:class>object.item.audioItem.musicTrack</upnp:class><res protocolInfo=\"http-get:*:{mime}:{features}\"{duration}>{}</res></item></DIDL-Lite>",
        tag("dc:title", about.title),
        tag("dc:creator", about.artist),
        tag("upnp:artist", about.artist),
        tag("upnp:album", about.album),
        cover,
        escape(url)
    )
}

/// `ms` as UPnP writes a time: `H:MM:SS`.
pub(crate) fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// A UPnP time (`H:MM:SS`, perhaps with a fraction), in ms; none for `NOT_IMPLEMENTED` and the like.
pub(crate) fn ms(clock: &str) -> Option<u64> {
    let mut parts = clock.trim().splitn(3, ':');
    let (h, m, s) = (parts.next()?, parts.next()?, parts.next()?);
    let (s, fraction) = s.split_once('.').unwrap_or((s, ""));
    let whole = h.parse::<u64>().ok()? * 3_600_000 + m.parse::<u64>().ok()? * 60_000 + s.parse::<u64>().ok()? * 1000;
    let fraction = if fraction.is_empty() { 0 } else { format!("{fraction:0<3}")[..3].parse::<u64>().ok()? };
    Some(whole + fraction)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESCRIPTION: &str = "<?xml version=\"1.0\"?><root xmlns=\"urn:schemas-upnp-org:device-1-0\"><device>\
        <friendlyName>Living &amp; Room</friendlyName><UDN>uuid:9ab0c000</UDN><serviceList>\
        <service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><controlURL>/AVTransport/ctrl</controlURL></service>\
        <service><serviceType>urn:schemas-upnp-org:service:RenderingControl:2</serviceType><controlURL>RenderingControl/ctrl</controlURL></service>\
        <service><serviceType>urn:schemas-upnp-org:service:ConnectionManager:1</serviceType><controlURL>/ConnectionManager/ctrl</controlURL></service>\
        </serviceList></device></root>";

    const AVT: &str = "urn:schemas-upnp-org:service:AVTransport:1";

    /// nori's sound goes in what the renderer says it plays: WAV, else L16, else FLAC; WAV when it says
    /// nothing nori sends. The type is the renderer's own name for it.
    #[test]
    fn nori_sound_is_sent_in_a_format_the_renderer_plays() {
        let sony = "http-get:*:audio/mpeg:DLNA.ORG_PN=MP3,http-get:*:audio/x-wav:*,http-get:*:audio/L16;rate=44100;channels=2:DLNA.ORG_PN=LPCM,http-get:*:audio/flac:*";
        assert_eq!(sound_format(sony), SoundFormat { encoding: Encoding::Wav, rate: SOUND_RATE, mime: "audio/x-wav".into() });
        let l16 = "http-get:*:audio/mpeg:*, http-get:*:audio/L16;rate=48000;channels=2:DLNA.ORG_PN=LPCM";
        assert_eq!(sound_format(l16), SoundFormat { encoding: Encoding::Pcm16, rate: 48_000, mime: "audio/L16;rate=48000;channels=2".into() });
        let flac = "rtsp-rtp-udp:*:audio/wav:*,http-get:*:audio/L16;rate=44100;channels=1:*,http-get:*:audio/x-flac:*";
        assert_eq!(sound_format(flac), SoundFormat { encoding: Encoding::Flac, rate: SOUND_RATE, mime: "audio/x-flac".into() });
        assert_eq!(sound_format("http-get:*:audio/mpeg:*"), SoundFormat::wav());
        assert_eq!(sound_format(""), SoundFormat::wav());
    }

    #[test]
    fn an_answer_says_where_its_description_is() {
        let answer = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nLocation: http://192.168.0.20:49154/MediaRenderer/desc.xml\r\nST: x\r\n\r\n";
        assert_eq!(location(answer), Some("http://192.168.0.20:49154/MediaRenderer/desc.xml"));
        assert_eq!(location("HTTP/1.1 200 OK\r\nST: x\r\n\r\n"), None);
        assert_eq!(location("HTTP/1.1 200 OK\r\nLOCATION:\r\n\r\n"), None);
    }

    #[test]
    fn a_description_gives_the_renderer_and_its_control_urls() {
        let r = renderer(DESCRIPTION, "http://192.168.0.20:49154/MediaRenderer/desc.xml").expect("a renderer");
        assert_eq!(
            r,
            Renderer {
                id: "uuid:9ab0c000".into(),
                name: "Living & Room".into(),
                transport: Service { control: "http://192.168.0.20:49154/AVTransport/ctrl".into(), kind: AVT.into() },
                rendering: Some(Service { control: "http://192.168.0.20:49154/MediaRenderer/RenderingControl/ctrl".into(), kind: "urn:schemas-upnp-org:service:RenderingControl:2".into() }),
                connection: Some(Service { control: "http://192.168.0.20:49154/ConnectionManager/ctrl".into(), kind: "urn:schemas-upnp-org:service:ConnectionManager:1".into() }),
            }
        );
    }

    #[test]
    fn a_device_without_avtransport_is_no_renderer() {
        let server = DESCRIPTION.replace("AVTransport", "ContentDirectory");
        assert_eq!(renderer(&server, "http://192.168.1.2/desc.xml"), None);
    }

    #[test]
    fn a_url_base_wins_over_the_location() {
        let based = DESCRIPTION.replace("<device>", "<URLBase>http://10.0.0.5:8080/</URLBase><device>");
        let r = renderer(&based, "http://192.168.0.20:49154/desc.xml").expect("a renderer");
        assert_eq!(r.transport.control, "http://10.0.0.5:8080/AVTransport/ctrl");
        assert_eq!(r.rendering.unwrap().control, "http://10.0.0.5:8080/RenderingControl/ctrl");
    }

    #[test]
    fn paths_resolve_against_the_description() {
        assert_eq!(resolve("http://h:1/a/desc.xml", "/ctrl"), "http://h:1/ctrl");
        assert_eq!(resolve("http://h:1/a/desc.xml", "ctrl"), "http://h:1/a/ctrl");
        assert_eq!(resolve("http://h:1", "ctrl"), "http://h:1/ctrl");
        assert_eq!(resolve("http://h:1/desc.xml", "http://other/ctrl"), "http://other/ctrl");
    }

    #[test]
    fn a_call_escapes_its_arguments() {
        let url = "http://192.168.1.2:4000/a/wav?x=1&y=2";
        let body = envelope(AVT, "SetAVTransportURI", &[("InstanceID", "0"), ("CurrentURI", url), ("CurrentURIMetaData", &didl(url, "audio/wav", "*", &About::default()))]);
        assert!(body.contains("<u:SetAVTransportURI xmlns:u=\"urn:schemas-upnp-org:service:AVTransport:1\"><InstanceID>0</InstanceID><CurrentURI>http://192.168.1.2:4000/a/wav?x=1&amp;y=2</CurrentURI>"));
        // The metadata is XML inside XML: escaped once more, the URL's own `&` twice.
        assert!(body.contains("<CurrentURIMetaData>&lt;DIDL-Lite "));
        assert!(body.contains("protocolInfo=&quot;http-get:*:audio/wav:*&quot;&gt;http://192.168.1.2:4000/a/wav?x=1&amp;amp;y=2&lt;/res&gt;"));
        assert_eq!(soap_action(AVT, "Play"), "\"urn:schemas-upnp-org:service:AVTransport:1#Play\"");
    }

    #[test]
    fn an_answer_is_read_by_its_tag() {
        let answer = "<s:Body><u:GetTransportInfoResponse><CurrentTransportState> PLAYING </CurrentTransportState></u:GetTransportInfoResponse></s:Body>";
        assert_eq!(text(answer, "CurrentTransportState"), Some("PLAYING"));
        assert_eq!(text(answer, "CurrentVolume"), None);
        assert_eq!(text("<a:Volumes/><CurrentVolume dt:dt=\"ui2\">12</CurrentVolume>", "CurrentVolume"), Some("12"));
        assert_eq!(text("<u:Sink>x</u:Sink>", "Sink"), Some("x"));
        assert_eq!(text("<Sink />", "Sink"), Some(""));
        assert_eq!(text("<Sink>cut", "Sink"), None);
    }

    #[test]
    fn a_type_goes_by_the_name_the_renderer_lists() {
        let sink = "http-get:*:audio/mpeg:DLNA.ORG_PN=MP3,http-get:*:audio/x-flac:*,rtsp-rtp-udp:*:audio/x-wav:*";
        assert_eq!(other_name(sink, "audio/flac"), Some("audio/x-flac"));
        assert_eq!(other_name(sink, "audio/mpeg"), None, "as it is");
        assert_eq!(other_name(sink, "audio/wav"), None, "not listed for HTTP: tried as it is");
        assert_eq!(other_name(sink, "audio/opus"), None);
        assert_eq!(other_name("", "audio/flac"), None);
    }

    #[test]
    fn a_song_is_described_by_its_tags_and_length() {
        let about = About { title: "Hey & Ho", artist: "A", album: "", cover: Some("http://h/c?id=1&s=600"), length_ms: 3_725_000 };
        let item = didl("http://h/s", "audio/flac", "*", &about);
        assert!(item.contains("<dc:title>Hey &amp; Ho</dc:title><dc:creator>A</dc:creator><upnp:artist>A</upnp:artist><upnp:albumArtURI dlna:profileID=\"JPEG_TN\">http://h/c?id=1&amp;s=600</upnp:albumArtURI>"));
        assert!(!item.contains("upnp:album>"));
        assert!(item.contains("<res protocolInfo=\"http-get:*:audio/flac:*\" duration=\"1:02:05.000\">http://h/s</res>"));
        assert!(!didl("http://h/s", "audio/wav", "*", &About::default()).contains("duration"));
    }

    #[test]
    fn times_read_and_write_as_upnp_writes_them() {
        assert_eq!(clock(3_725_999), "1:02:05");
        assert_eq!(ms("1:02:05"), Some(3_725_000));
        assert_eq!(ms("0:00:07.5"), Some(7_500));
        assert_eq!(ms("00:03:21.123456"), Some(201_123));
        assert_eq!(ms("NOT_IMPLEMENTED"), None);
        assert_eq!(ms(""), None);
    }
}
