//! What a report of a problem says (English, tooling): the profile in use, what it plays from and what
//! its server says it is, never its address, user or name; and a crash's report, a new issue on GitHub
//! with its form filled in, offered once after the crash.

use crate::remote::RelaySupport;
use crate::settings::ServerKind;
use crate::Core;

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// The profile's source as a report of a problem lists it: one line, and a group's members under it.
    pub fn source_report(&self) -> String {
        let mut out = String::new();
        if let Some(kind) = self.lan_jam.read().as_ref().map(|_| self.kind()) {
            out.push_str(&format!("jam guest of a nearby device, its {}\n", kind.id()));
        } else if self.is_group() {
            let members = self.others();
            out.push_str(&format!("group of {} profiles\n", members.len()));
            for (_, member) in members {
                out.push_str(&format!("  {}\n", member.core.source_line()));
            }
        } else {
            out.push_str(&format!("{}\n", self.source_line()));
        }
        out
    }
}

impl Core {
    /// What this core plays from, on one line: a server as it named itself in its last answer.
    fn source_line(&self) -> String {
        match self.kind() {
            ServerKind::Subsonic => {
                let said = self.server_said.lock().clone();
                if said.server_type.is_empty() {
                    return "subsonic, no answer yet".into();
                }
                let mut line = format!("subsonic: {}", said.server_type);
                if !said.server_version.is_empty() {
                    line.push_str(&format!(" {}", said.server_version));
                }
                line.push_str(&format!(", API {}", said.version));
                if said.open_subsonic {
                    line.push_str(", OpenSubsonic");
                }
                match self.remote.lock().upgrade().map(|r| r.relay()) {
                    Some(RelaySupport::Supported) => line.push_str(", relays remote control (octo-fiesta)"),
                    Some(RelaySupport::Unsupported) => line.push_str(", no relay"),
                    Some(RelaySupport::Unknown) | None => {}
                }
                line
            }
            ServerKind::Plugin { id } => format!("plugin {id}"),
            ServerKind::Local => "local files".into(),
            ServerKind::Group => "group".into(),
        }
    }
}

/// A new issue from nori's bug report form (.github/ISSUE_TEMPLATE/bug-report.yml), its fields filled by
/// their ids.
const NEW_ISSUE: &str = "https://github.com/norifm/nori/issues/new?template=bug-report.yml";
/// The longest link browsers and GitHub take whole.
const LINK_BYTES: usize = 7000;
/// A crash's line is cut to this many characters: a whole one of them never crowds out the rest.
const LINE_CHARS: usize = 300;

/// The address of a new bug report about a crash, its form filled in: nori's `version`, the `platform`
/// it ran on, the profile's `source` ([`Core::source_report`]) and the `crash` as the platform told it,
/// what happened on its first line. The crash's last lines are left out where the link would grow too
/// long.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn crash_issue_link(version: String, platform: String, source: String, crash: String) -> String {
    let cut = |line: &str| line.chars().take(LINE_CHARS).collect::<String>();
    let mut lines: Vec<String> = crash.lines().map(|l| cut(l.trim_end())).collect();
    let headline = lines.iter().map(|l| l.trim()).find(|l| !l.is_empty()).unwrap_or("nori closed unexpectedly");
    let title = format!("Crash: {}", headline.chars().take(100).collect::<String>());
    let source = source.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("; ");
    loop {
        let fields = [("title", title.as_str()), ("version", &version), ("platform", &platform), ("source", &source), ("diagnostics", &lines.join("\n"))];
        let mut link = NEW_ISSUE.to_string();
        for (id, value) in fields.into_iter().filter(|(_, v)| !v.is_empty()) {
            link.push_str(&format!("&{id}="));
            crate::api::encode(&mut link, value);
        }
        if link.len() <= LINK_BYTES || lines.pop().is_none() {
            return link;
        }
    }
}

/// Whether the crash at `at_ms` (ms since 1970) is still to be offered for a report; noted in file
/// `kept` as offered. A client offers each crash once, however often it starts after it.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn crash_first_offer(kept: String, at_ms: i64) -> bool {
    let offered = std::fs::read_to_string(&kept).ok().and_then(|s| s.trim().parse::<i64>().ok());
    if offered.is_some_and(|o| o >= at_ms) {
        return false;
    }
    let _ = std::fs::write(&kept, at_ms.to_string());
    true
}

#[cfg(test)]
mod tests {
    use crate::settings::{SavedServer, ServerKind};
    use crate::sources::tests::saved_group;

    const NAVIDROME: &str = r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome","serverVersion":"0.55.2","openSubsonic":true}}"#;

    /// The report of profile `kind` (signed in with `api_key`) once its server gave `answers`.
    fn reported(kind: ServerKind, api_key: &str, answers: &[&str]) -> String {
        let (c, _) = crate::client::tests::client(Default::default());
        let profile = SavedServer { id: "p".into(), url: "http://private.example".into(), user: "owner".into(), api_key: api_key.into(), kind, ..Default::default() };
        c.set_profile(crate::net_profile(&profile));
        c.core.configure_profile(profile).unwrap();
        for a in answers {
            c.core.parse_status(a.as_bytes().to_vec()).unwrap();
        }
        c.core.source_report()
    }

    #[test]
    fn a_report_names_the_source_and_what_its_server_said() {
        let unnamed = r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"#;
        let cases: [(ServerKind, &str, &[&str], &str); 4] = [
            (ServerKind::Subsonic, "", &[], "subsonic, no answer yet\n"),
            (ServerKind::Subsonic, "", &[NAVIDROME], "subsonic: navidrome 0.55.2, API 1.16.1, OpenSubsonic\n"),
            (ServerKind::Subsonic, "", &[NAVIDROME, unnamed], "subsonic: navidrome 0.55.2, API 1.16.1, OpenSubsonic\n"),
            (ServerKind::Subsonic, "nori-jam-lan-s", &[], "jam guest of a nearby device, its subsonic\n"),
        ];
        for (kind, key, answers, want) in cases {
            let got = reported(kind, key, answers);
            assert_eq!(got, want);
            assert!(!got.contains("private.example") && !got.contains("owner"), "no address or user: {got}");
        }
    }

    #[test]
    fn a_groups_report_lists_each_member() {
        let (_dir, g, _a, _b) = saved_group();
        let gonic = r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"gonic","serverVersion":"0.16.4"}}"#;
        g.core.source("a").unwrap().core.parse_status(gonic.as_bytes().to_vec()).unwrap();
        assert_eq!(g.core.source_report(), "group of 2 profiles\n  subsonic: gonic 0.16.4, API 1.16.1\n  subsonic, no answer yet\n");
    }

    /// The form's fields by their ids, read back from a crash's link.
    fn fields(link: &str) -> Vec<(String, String)> {
        let query = link.strip_prefix("https://github.com/norifm/nori/issues/new?").expect("the bug report form");
        query.split('&').map(|p| {
            let (k, v) = p.split_once('=').unwrap();
            let bytes = v.as_bytes();
            let mut out = Vec::new();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'%' {
                    out.push(u8::from_str_radix(&v[i + 1..i + 3], 16).unwrap());
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            (k.to_string(), String::from_utf8(out).unwrap())
        }).collect()
    }

    #[test]
    fn a_crash_link_fills_the_bug_report_form() {
        let crash = "java.lang.IllegalStateException: no queue\n\tat dev.nori.music.Player.play(Player.kt:12)";
        let link = super::crash_issue_link("1.3.2 (release)".into(), "Android 15 (SDK 35), Pixel 8".into(), "group of 2 profiles\n  subsonic: navidrome 0.55.2\n".into(), crash.into());
        let got = fields(&link);
        let want = [
            ("template", "bug-report.yml"),
            ("title", "Crash: java.lang.IllegalStateException: no queue"),
            ("version", "1.3.2 (release)"),
            ("platform", "Android 15 (SDK 35), Pixel 8"),
            ("source", "group of 2 profiles; subsonic: navidrome 0.55.2"),
            ("diagnostics", crash),
        ];
        assert_eq!(got, want.map(|(k, v)| (k.to_string(), v.to_string())));
    }

    #[test]
    fn a_long_crash_keeps_its_first_lines_within_the_links_room() {
        let crash: Vec<String> = (0..400).map(|i| format!("frame {i} {}", "x".repeat(500))).collect();
        let link = super::crash_issue_link("1".into(), "Desktop".into(), String::new(), crash.join("\n"));
        assert!(link.len() <= super::LINK_BYTES, "{} bytes", link.len());
        let diagnostics = fields(&link).into_iter().find(|(k, _)| k == "diagnostics").unwrap().1;
        let kept: Vec<&str> = diagnostics.lines().collect();
        assert!(kept.len() > 5, "{} lines kept", kept.len());
        assert!(kept.iter().enumerate().all(|(i, l)| l.starts_with(&format!("frame {i} ")) && l.chars().count() == super::LINE_CHARS));
    }

    #[test]
    fn each_crash_is_offered_once() {
        let dir = nori_testdir::TempDir::new("report-crash-offer");
        let kept = dir.join("crash-offered").display().to_string();
        let offers: Vec<bool> = [100, 100, 50, 200].into_iter().map(|at| super::crash_first_offer(kept.clone(), at)).collect();
        assert_eq!(offers, [true, false, false, true]);
    }
}
