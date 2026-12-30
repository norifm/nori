//! A provider profile's account: how it stands, signing in on the provider's page, by pasting or with a
//! code, and who it acts as.

use std::path::Path;
use std::sync::{Arc, Mutex};

use nori_core::providers::code::{CodeHeard, CodeSignIn};
use nori_core::providers::flow::SignInEvent;
use nori_core::providers::{SignIn, SignInResult};
use nori_host::account::Account;
use serde_json::{json, Value};

use crate::session::with_session;

use super::{open, Answer, Failed, REPORT_SIGN_IN_CODE};

/// On iPhone a tap on an offer must first show the install sheet. Only a running
/// source can be toggled directly in the welcome flow.
pub(super) fn welcome_choices(offered: Vec<String>) -> Value {
    use nori_core::providers::flow::{self, WelcomeService, WelcomeSource};

    let kinds = crate::kinds().providers().into_iter().map(|p| p.kind).collect();
    let choices = flow::welcome_choices(kinds, offered);
    let row = |source: WelcomeSource| match source {
        WelcomeSource::Kind { kind } => json!({ "id": kind.id(), "running": true }),
        WelcomeSource::Offered { plugin } => json!({ "id": plugin, "running": false }),
    };
    let featured: Vec<Value> = choices
        .featured
        .into_iter()
        .map(|pin| {
            let mut item = pin.source.map(row).unwrap_or_else(|| json!({ "id": pin.service.id(), "running": false }));
            item["service"] = match pin.service {
                WelcomeService::YouTubeMusic => "YouTubeMusic",
                WelcomeService::SoundCloud => "SoundCloud",
            }
            .into();
            item
        })
        .collect();
    json!({ "library": choices.library.into_iter().map(row).collect::<Vec<_>>(), "featured": featured, "more": choices.more.into_iter().map(row).collect::<Vec<_>>() })
}

/// The code sign-in under way: the door that starts it returns before it ends.
static CODE: Mutex<Option<Arc<CodeSignIn>>> = Mutex::new(None);

/// The account looked at of a profile the session doesn't have open, by the profile's id.
static APART: Mutex<Option<(String, Account)>> = Mutex::new(None);

/// Saved profile `id`'s account: the open session's own or a member's of its group, else one apart, kept while
/// it is the one looked at.
fn account(dir: &Path, id: &str) -> Result<Account, Failed> {
    if let Ok(Some(account)) = open(|s| s.sign_in_account(id)) {
        return Ok(account);
    }
    let mut kept = APART.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, account)) = kept.as_ref().filter(|(of, _)| of == id) {
        return Ok(account.clone());
    }
    let app = crate::app::app(dir).map_err(|_| Failed::Refused("Database".into(), None))?;
    let profile = app.settings.prefs(|p| p.servers.iter().find(|p| p.id == id).cloned()).ok_or_else(|| Failed::Refused("notOpen".into(), None))?;
    let pictured = || crate::session::report_of(super::REPORT_PICTURED, 0, 0, "", "");
    let made = Account::apart(app, crate::kinds(), nori_http::Http::for_profile(&profile, dir), dir, &profile, Box::new(pictured)).map_err(|e| Failed::Refused("notOpen".into(), Some(e)))?;
    *kept = Some((id.into(), made.clone()));
    Ok(made)
}

/// The account apart is no longer looked at.
pub(super) fn left() -> Value {
    APART.lock().unwrap_or_else(|e| e.into_inner()).take();
    Value::Null
}

/// What choosing `kind` on the first screen leads to: `Form`, `Account` or `AddNow`.
pub(super) fn first_step(kind: &str) -> Value {
    let kind = nori_core::settings::ServerKind::from_id(kind).unwrap_or_default();
    crate::kinds().providers().into_iter().find(|i| i.kind == kind).map(|i| format!("{:?}", i.first_step())).into()
}

/// Where the open profile's own sign-in page starts.
fn page() -> Option<String> {
    let kind = with_session(|s| s.core.session.settings.prefs(|p| p.active_server().map(|p| p.kind.clone())))??;
    let info = crate::kinds().providers().into_iter().find(|i| i.kind == kind)?;
    info.sign_in.into_iter().find_map(|w| match w {
        SignIn::WebPage { start_url } => Some(start_url),
        _ => None,
    })
}

fn event(e: SignInEvent) -> Value {
    match e {
        SignInEvent::Offer { why } => json!({ "kind": "offer", "why": format!("{why:?}") }),
        SignInEvent::Close => json!({ "kind": "close" }),
        SignInEvent::Code => json!({ "kind": "code" }),
        SignInEvent::Open { start } => json!({ "kind": "page", "url": start.or_else(page) }),
        _ => Value::Null,
    }
}

/// What to show about the open profile's account now (`Client::sign_in_due`), `added` how it was just added.
pub(super) fn due(added: Option<&str>) -> Answer {
    use nori_core::providers::AfterAdding;
    let added = added.map(|a| match a {
        "signIn" => AfterAdding::SignIn,
        "guest" => AfterAdding::Guest,
        _ => AfterAdding::Remind,
    });
    Ok(open(|s| s.client.sign_in_due(added))?.map_or(Value::Null, event))
}

/// What the offer's sign-in opens.
pub(super) fn way() -> Answer {
    Ok(open(|s| s.client.sign_in_open())?.map_or(Value::Null, event))
}

pub(super) fn quiet() -> Answer {
    open(|s| s.client.stop_reminding())?;
    Ok(Value::Null)
}

pub(super) fn state(dir: &Path, id: &str) -> Answer {
    let account = account(dir, id)?;
    let (kind, name) = crate::app::app(dir).ok().and_then(|a| a.settings.prefs(|p| p.servers.iter().find(|p| p.id == id).map(|p| (p.kind.clone(), p.user.clone())))).unwrap_or_default();
    let info = crate::kinds().providers().into_iter().find(|i| i.kind == kind);
    let ways: Vec<Value> = info
        .iter()
        .flat_map(|i| &i.sign_in)
        .map(|w| match w {
            SignIn::WebPage { start_url } => json!({ "way": "page", "url": start_url }),
            SignIn::Paste => json!({ "way": "paste" }),
            SignIn::Code => json!({ "way": "code" }),
        })
        .collect();
    Ok(json!({ "state": format!("{:?}", account.client().account()), "ways": ways, "name": name, "guide": nori_core::providers::paste_guide(), "identities": info.is_some_and(|i| i.identities.is_some()) }))
}

pub(super) fn done(dir: &Path, id: &str, address: String, cookies: String) -> Value {
    let kind = crate::app::app(dir).ok().and_then(|a| a.settings.prefs(|p| p.servers.iter().find(|p| p.id == id).map(|p| p.kind.clone())));
    kind.is_some_and(|k| crate::kinds().sign_in_done(k, address, cookies)).into()
}

fn result(r: &SignInResult) -> Value {
    match r {
        SignInResult::SignedIn { name } => json!({ "kind": "SignedIn", "name": name }),
        SignInResult::NoSession => json!({ "kind": "NoSession" }),
        SignInResult::Refused => json!({ "kind": "Refused" }),
        SignInResult::Unreachable { reason } => json!({ "kind": "Unreachable", "reason": reason }),
    }
}

/// `r` as the app hears it. A sign-in to a profile that syncs is to the account it syncs with: another one is
/// signed out again.
fn checked(account: &Account, id: &str, r: &SignInResult) -> Value {
    if let (SignInResult::SignedIn { name }, Some(sync)) = (r, crate::sync::syncing()) {
        if let nori_core::sync::SignInCheck::OtherAccount { name } = nori_core::transport::block_on(account.client().synced_sign_in(sync, id.into(), name.clone())) {
            account.sign_out();
            return json!({ "kind": "OtherAccount", "name": name });
        }
    }
    result(r)
}

pub(super) fn sign_in(dir: &Path, id: &str, answer: String) -> Answer {
    let account = account(dir, id)?;
    let r = account.sign_in(answer);
    Ok(checked(&account, id, &r))
}

struct Heard {
    account: Account,
    id: String,
}

impl CodeHeard for Heard {
    fn heard(&self, event: SignInEvent) {
        let said = match event {
            SignInEvent::CodeShown { code } => json!({ "kind": "code", "code": code.code, "url": code.url }),
            SignInEvent::CodeExpired => json!({ "kind": "expired" }),
            SignInEvent::Answered { result: r } => {
                self.account.signed_in(&r);
                json!({ "kind": "answer", "result": checked(&self.account, &self.id, &r) })
            }
            _ => return,
        };
        crate::session::report_of(REPORT_SIGN_IN_CODE, 0, 0, &self.id, &said.to_string());
    }
}

pub(super) fn code(dir: &Path, id: &str) -> Answer {
    let account = account(dir, id)?;
    let heard = Arc::new(Heard { account: account.clone(), id: id.into() });
    let started = CodeSignIn::with_tasks(account.client().clone(), heard, nori_host::tasks());
    let before = CODE.lock().unwrap_or_else(|e| e.into_inner()).replace(started);
    if let Some(before) = before {
        before.stop();
    }
    Ok(Value::Null)
}

pub(super) fn stop_code() -> Value {
    if let Some(running) = CODE.lock().unwrap_or_else(|e| e.into_inner()).take() {
        running.stop();
    }
    Value::Null
}

pub(super) fn sign_out(dir: &Path, id: &str) -> Answer {
    account(dir, id)?.sign_out();
    Ok(Value::Null)
}

pub(super) fn identities(dir: &Path, id: &str) -> Answer {
    let rows: Vec<Value> = account(dir, id)?.identities()?.into_iter().map(|i| json!({ "name": i.name, "detail": i.detail, "picture": i.picture, "chosen": i.chosen })).collect();
    Ok(rows.into())
}

pub(super) fn choose(dir: &Path, id: &str, index: u32) -> Answer {
    account(dir, id)?.choose_identity(index)?;
    Ok(Value::Null)
}
