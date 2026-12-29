//! A code only lives while its dialog does. Authorize a draft in memory so canceling a
//! sign-in doesn't switch profiles or leave an empty library in settings.

use std::sync::Arc;

use futures_channel::mpsc;
use futures_util::future::{AbortHandle, Abortable};
use futures_util::StreamExt;
use nori_core::providers::{code::CodeHeard, flow::SignInEvent, log_in, SignInResult};
use nori_core::settings::{new_server_id, SavedServer, ServerKind, SignIn};
use serde_json::json;
use wasm_bindgen::prelude::*;

use crate::{error, net_error, Fetch, Nori, Settings};

struct Heard(mpsc::UnboundedSender<SignInEvent>);

impl CodeHeard for Heard {
    fn heard(&self, event: SignInEvent) {
        let _ = self.0.unbounded_send(event);
    }
}

#[wasm_bindgen]
impl Nori {
    pub fn code_cancel(&self) {
        if let Some(stop) = self.checking.take() {
            stop.abort();
        }
    }

    /// Show a new code, then resolve when it is approved or expires.
    pub async fn code_showing(&self, url: String, edit: Option<String>, shown: js_sys::Function) -> Result<String, JsValue> {
        self.code_cancel();
        let (stop, canceled) = AbortHandle::new_pair();
        self.checking.replace(Some(stop));
        Abortable::new(self.authorize(url, edit, shown), canceled).await.unwrap_or_else(|_| Ok("null".into()))
    }
}

impl Nori {
    async fn authorize(&self, url: String, edit: Option<String>, shown: js_sys::Function) -> Result<String, JsValue> {
        let draft = match &edit {
            Some(id) => {
                self.may_change()?;
                let profile = self.saved(id)?;
                if profile.kind != ServerKind::Jellyfin || profile.url != url {
                    return Err(error("save the server address first"));
                }
                SavedServer { user: String::new(), api_key: String::new(), password: String::new(), ..profile }
            }
            None => SavedServer { id: new_server_id(), kind: ServerKind::Jellyfin, url, ..Default::default() },
        };
        let settings = Settings::new();
        settings.open("").map_err(error)?;
        let kinds = self.kinds();
        let http = Arc::new(Fetch(()));
        let profile = log_in(&kinds, http.clone(), &settings, draft, SignIn::Added).await.map_err(net_error)?;
        let app = Arc::new(nori_core::queue::Session::new(settings.clone()));
        let core = nori_core::Core::new(String::new(), profile.id.clone(), app).map_err(error)?;
        core.use_kinds(kinds.clone());
        core.configure_profile(profile.clone()).map_err(error)?;
        let client = nori_core::client::Client::new(core, http.clone(), Default::default());
        client.set_profile(nori_core::net_profile(&profile));

        let (send, mut events) = mpsc::unbounded();
        let _code = client.clone().sign_in_with_code(Arc::new(Heard(send)));
        while let Some(event) = events.next().await {
            match event {
                SignInEvent::CodeShown { code } => {
                    let part = json!({ "code": code.code, "url": code.url });
                    shown.call1(&JsValue::NULL, &part.to_string().into())?;
                }
                SignInEvent::CodeExpired => return Ok(json!({ "expired": true }).to_string()),
                SignInEvent::Answered { result: SignInResult::SignedIn { name } } => {
                    let form = settings.prefs(|p| p.active_server().cloned()).ok_or_else(|| error("no signed-in profile"))?;
                    let how = if let Some(id) = edit {
                        if self.saved(&id)?.url != form.url {
                            return Err(error("server address changed"));
                        }
                        if let nori_core::sync::SignInCheck::OtherAccount { .. } = client.synced_sign_in(self.sync.clone(), id, name).await {
                            return Err(error("wrong account"));
                        }
                        SignIn::Edited
                    } else {
                        SignIn::Added
                    };
                    let saved = log_in(&kinds, http, &self.app.settings, form, how.clone()).await.map_err(net_error)?;
                    if how == SignIn::Edited {
                        self.profile_saved(&saved.id)?;
                    } else {
                        self.enter(saved)?;
                    }
                    return Ok(json!({ "signedIn": true }).to_string());
                }
                _ => break,
            }
        }
        Err(error("sign-in failed"))
    }
}
