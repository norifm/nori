//! The outputs a Linux computer has, once each. ALSA lists every way to open a card (direct, converted, each
//! surround layout, S/PDIF, mixed), all under the card's name; the sound server lists what can be heard.

/// An output of the sound server.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sink {
    /// The server's own name for it, unique.
    pub name: String,
    pub description: String,
}

/// What a saved output name stands for.
#[derive(Debug, PartialEq)]
pub(crate) enum Named<'a> {
    SystemDefault,
    Sink(&'a Sink),
}

/// The sound server's description without the double spaces some cards put in it.
fn full(sink: &Sink) -> String {
    sink.description.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A monitor by its own name, which PipeWire adds in brackets; anything else without its profile's words.
fn short(sink: &Sink) -> String {
    let full = full(sink);
    if let Some((_, monitor)) = full.strip_suffix(']').and_then(|d| d.rsplit_once('[')).filter(|(_, m)| !m.is_empty()) {
        return monitor.to_string();
    }
    super::describe_sink(&sink.name, &full).name
}

/// Each sink with the name it is listed and saved under, in the server's order. A name taken by an earlier
/// sink makes way for the full description, then for the server's own name.
pub(crate) fn labeled(sinks: &[Sink]) -> Vec<(String, &Sink)> {
    let mut out: Vec<(String, &Sink)> = Vec::with_capacity(sinks.len());
    for sink in sinks {
        let label = [short(sink), full(sink)].into_iter().find(|l| !l.is_empty() && out.iter().all(|(taken, _)| taken != l));
        out.push((label.unwrap_or_else(|| sink.name.clone()), sink));
    }
    out
}

/// What `saved` stands for among `sinks`. Older versions saved ALSA's name: "Card, Device" for every
/// way to open a card, or a description of the system's default.
pub(crate) fn named<'a>(saved: &str, sinks: &'a [Sink]) -> Option<Named<'a>> {
    if let Some((_, sink)) = labeled(sinks).into_iter().find(|(label, _)| label == saved) {
        return Some(Named::Sink(sink));
    }
    if let Some(sink) = sinks.iter().find(|s| full(s) == saved || short(s) == saved) {
        return Some(Named::Sink(sink));
    }
    if saved.starts_with("Default ALSA Output") || ["Default Audio Device", "PipeWire Sound Server", "PulseAudio Sound Server"].contains(&saved) {
        return Some(Named::SystemDefault);
    }
    let (card, device) = saved.split_once(", ")?;
    // ALSA calls unrelated devices "USB Audio". Only the card name can identify the saved output then.
    let device = (device != "USB Audio").then_some(device);
    device.into_iter().chain([card]).find_map(|part| {
        let mut fits = sinks.iter().filter(|s| !part.is_empty() && full(s).contains(part));
        fits.next().filter(|_| fits.next().is_none()).map(Named::Sink)
    })
}

/// How good a way to open its card the ALSA device `pcm` is, best first; None for one not to list. Without a
/// sound server, a card's own default mixes and converts; the direct ones refuse most songs.
pub(crate) fn alsa_rank(pcm: &str) -> Option<u8> {
    let (way, card) = pcm.split_once(':')?;
    if !card.starts_with("CARD=") {
        return None;
    }
    ["sysdefault", "hdmi", "iec958", "plughw"].iter().position(|w| *w == way).map(|at| at as u8)
}

/// Of ALSA's `devices` (its name for each, and the name shown), the one to open for each name shown.
pub(crate) fn alsa_outputs<T>(devices: impl IntoIterator<Item = (String, String, T)>) -> Vec<(String, T)> {
    let mut best: Vec<(String, u8, T)> = Vec::new();
    for (pcm, shown, device) in devices {
        let Some(rank) = alsa_rank(&pcm) else { continue };
        match best.iter_mut().find(|(name, ..)| *name == shown) {
            Some(kept) if rank < kept.1 => *kept = (shown, rank, device),
            Some(_) => {}
            None => best.push((shown, rank, device)),
        }
    }
    best.into_iter().map(|(shown, _, device)| (shown, device)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(name: &str, description: &str) -> Sink {
        Sink { name: name.into(), description: description.into() }
    }

    /// What PipeWire says on a computer whose ALSA lists fifty.
    fn desk() -> Vec<Sink> {
        vec![
            sink("alsa_output.usb-Realtek_HECATE_G30_S-00.analog-stereo", "HECATE G30 S  Analog Stereo"),
            sink("alsa_output.pci-0000_07_00.1.hdmi-stereo", "GM206 High Definition Audio Controller Digital Stereo (HDMI) [VG240Y]"),
        ]
    }

    fn labels(sinks: &[Sink]) -> Vec<String> {
        labeled(sinks).into_iter().map(|(l, _)| l).collect()
    }

    #[test]
    fn each_output_is_listed_once_by_a_name_of_its_own() {
        assert_eq!(labels(&desk()), ["HECATE G30 S", "VG240Y"]);
        let sinks = [
            sink("a", "DAC Analog Stereo"),
            sink("b", "DAC Digital Stereo (IEC958)"),
            sink("c", "DAC Analog Stereo"),
            sink("d", "DAC Analog Stereo"),
        ];
        let expected = ["DAC", "DAC Digital Stereo (IEC958)", "DAC Analog Stereo", "d"];
        assert_eq!(labels(&sinks), expected);
        for (label, sink) in expected.into_iter().zip(&sinks) {
            assert_eq!(named(label, &sinks), Some(Named::Sink(sink)), "{label} opens what it is listed for");
        }
    }

    #[test]
    fn a_name_an_older_version_saved_finds_its_output() {
        let sinks = desk();
        assert_eq!(named("HECATE G30 S, USB Audio", &sinks), Some(Named::Sink(&sinks[0])));
        assert_eq!(named("HDA NVidia, VG240Y", &sinks), Some(Named::Sink(&sinks[1])));
        assert_eq!(named("Default ALSA Output (currently PipeWire Media Server)", &sinks), Some(Named::SystemDefault));
        assert_eq!(named("HD-Audio Generic, ALC892 Analog", &sinks), None, "a card the server does not play on");
        assert_eq!(named("Gone", &sinks), None);
        let two = [sink("a", "HECATE G30 S Analog Stereo"), sink("b", "HECATE G30 S Mono")];
        assert_eq!(named("HECATE G30 S, USB Audio", &two), None, "never a guess between two");
    }

    #[test]
    fn a_saved_usb_headset_does_not_move_to_another_usb_card() {
        let mut sinks = desk();
        sinks.push(sink("speakers", "USB Audio Device Analog Stereo"));
        let saved = "HECATE G30 S, USB Audio";
        assert_eq!(named(saved, &sinks), Some(Named::Sink(&sinks[0])));
        assert_eq!(named(saved, &sinks[1..]), None, "the headset was unplugged");
    }

    #[test]
    fn without_a_sound_server_each_card_is_listed_once() {
        let listed = [
            ("null", "Discard all samples"),
            ("speexrate", "Rate Converter Plugin Using Speex Resampler"),
            ("default", "Default ALSA Output"),
            ("front:CARD=S,DEV=0", "HECATE G30 S, USB Audio"),
            ("plughw:CARD=0,DEV=0", "HECATE G30 S, USB Audio"),
            ("sysdefault:CARD=S", "HECATE G30 S, USB Audio"),
            ("surround71:CARD=S,DEV=0", "HECATE G30 S, USB Audio"),
            ("usbstream:CARD=S", "HECATE G30 S"),
            ("hdmi:CARD=NVidia,DEV=0", "HDA NVidia, VG240Y"),
            ("hw:CARD=1,DEV=3", "HDA NVidia, VG240Y"),
        ];
        let got = alsa_outputs(listed.map(|(pcm, shown)| (pcm.to_string(), shown.to_string(), pcm)));
        assert_eq!(got, [("HECATE G30 S, USB Audio".to_string(), "sysdefault:CARD=S"), ("HDA NVidia, VG240Y".to_string(), "hdmi:CARD=NVidia,DEV=0")]);
    }
}
