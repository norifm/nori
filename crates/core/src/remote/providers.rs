//! Whether the profile's server is octo-fiesta, whose providers' songs a jam's guests may ask for
//! ("Allow remote songs"). Learned once per session, when a screen first offers the choice.

use crate::client::Client;

/// How long the server is asked before it counts as not octo-fiesta.
const ASK_MS: u32 = 5_000;

/// What the remote knows of its server's providers.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Providers {
    #[default]
    Unasked,
    Asking,
    Known(bool),
}

impl Client {
    /// Whether the profile's server is octo-fiesta: asked at the server's root, which octo-fiesta answers
    /// with its own health check and Navidrome with its web app.
    pub(super) async fn runs_octo_fiesta(&self) -> bool {
        if self.core.lan_only() {
            return false;
        }
        let base = self.core.server.read().base.clone();
        if base.is_empty() {
            return false;
        }
        let answer = self.transport.get(format!("{base}/"), ASK_MS).await.ok();
        answer.is_some_and(|r| octo_fiesta_root(r.status, &r.body))
    }
}

/// octo-fiesta's root answers `{"status":"ok"}` and nothing more (its health check for clients).
fn octo_fiesta_root(status: u16, body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Health {
        status: String,
    }
    status == 200 && serde_json::from_slice::<Health>(body).is_ok_and(|h| h.status == "ok")
}

#[cfg(test)]
mod tests {
    use super::octo_fiesta_root;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;

    #[test]
    fn only_octo_fiestas_root_says_it_is() {
        for (status, body, octo) in [
            (200, r#"{"status":"ok"}"#, true),
            (200, r#"{ "status" : "ok" }"#, true),
            (200, "<!doctype html><html><title>Navidrome</title></html>", false),
            (200, r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome"}}"#, false),
            (200, r#"{"status":"ok","version":"1"}"#, false),
            (200, r#"{"status":"failed"}"#, false),
            (404, r#"{"status":"ok"}"#, false),
            (302, "", false),
        ] {
            assert_eq!(octo_fiesta_root(status, body.as_bytes()), octo, "{status} {body}");
        }
    }

    #[test]
    fn asks_the_servers_root() {
        let (c, fake) = client(NetProfile { url: "http://music.example/nd/".into(), ..Default::default() });
        fake.answer(r#"{"status":"ok"}"#);
        assert!(block(c.runs_octo_fiesta()));
        fake.answer("<html>Navidrome</html>");
        assert!(!block(c.runs_octo_fiesta()));
        assert!(!block(c.runs_octo_fiesta()), "unreached");
        assert_eq!(fake.asked(), ["http://music.example/nd/"; 3]);
    }
}
