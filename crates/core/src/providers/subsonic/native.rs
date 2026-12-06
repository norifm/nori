//! Navidrome's own API, beside the Subsonic one at the profile's address: its session logs in with the
//! profile's password, only once something is asked of it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::lock::Mutex;
use serde::Deserialize;

use crate::client::{Client, NetResult};
use crate::providers::nowhere;
use crate::transport::{Exchange, HttpMethod, NetError, TransportResponse};
use crate::Account;

/// Carries the session's token: a bearer in a request, bare in an answer that renews it.
const TOKEN: &str = "x-nd-authorization";

/// A client's session with Navidrome's own API, its token kept in memory only.
#[derive(Default)]
pub(crate) struct Session {
    /// Locked across a login, so requests meanwhile wait for its result rather than log in too: the
    /// server limits logins.
    last: Mutex<Option<Login>>,
    /// Logins finished, read without waiting for one under way.
    logins: AtomicU64,
}

/// How the last login ended.
struct Login {
    /// The user and password logged in with: a profile configured with others logs in anew.
    account: (String, String),
    /// Its token, as last renewed, and who it is for, or why it gave none.
    token: NetResult<(String, User)>,
}

/// Who a login is for.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct User {
    /// Owners are named by this id in the playlist list.
    pub(crate) id: String,
    pub(crate) is_admin: bool,
}

/// The token a request is sent with, and the login it is from.
struct Token {
    value: String,
    login: u64,
    user: User,
}

#[derive(Deserialize)]
struct LoggedIn {
    token: String,
    #[serde(flatten)]
    user: User,
}

impl Session {
    /// `account`'s token, logging in where none is held for it or the one held is of login `refused`. A
    /// login that fails while this waits for it, or that followed login `refused`, is its failure too.
    async fn token(&self, client: &Client, account: &(String, String), refused: Option<u64>) -> NetResult<Token> {
        let since = refused.unwrap_or_else(|| self.logins.load(Ordering::Relaxed));
        let mut last = self.last.lock().await;
        let mut login = self.logins.load(Ordering::Relaxed);
        let shared = last.as_ref().filter(|l| l.account == *account).filter(|l| match l.token {
            Ok(_) => refused != Some(login),
            Err(_) => login > since,
        });
        let granted = match shared {
            Some(shared) => shared.token.clone(),
            None => {
                let granted = client.native_login(account).await;
                login += 1;
                self.logins.store(login, Ordering::Relaxed);
                *last = Some(Login { account: account.clone(), token: granted.clone() });
                granted
            }
        };
        let (value, user) = granted?;
        Ok(Token { value, login, user })
    }

    /// The answer to a request with login `login`'s token renewed it.
    async fn renewed(&self, login: u64, token: &str) {
        let mut last = self.last.lock().await;
        if self.logins.load(Ordering::Relaxed) == login {
            if let Some(Login { token: Ok((held, _)), .. }) = &mut *last {
                *held = token.into();
            }
        }
    }
}

/// A successful answer's body; any other status is [`NetError::Http`].
fn succeeded(answer: TransportResponse) -> NetResult<Vec<u8>> {
    match answer.status {
        200..300 => Ok(answer.body),
        status => Err(NetError::Http { status }),
    }
}

impl Client {
    /// The body of one request to Navidrome's own API at `path`, `json` its body. A refused token (401: it
    /// ran out, or the password changed) logs in once more and sends the request again. An API-key
    /// profile has no password to log in with.
    pub(crate) async fn native(&self, method: HttpMethod, path: &str, json: Option<&str>) -> NetResult<Vec<u8>> {
        let account = self.native_account()?;
        let token = self.native.token(self, &account, None).await?;
        let mut answer = self.native_ask(method, path, &token, json).await?;
        if answer.status == 401 {
            let token = self.native.token(self, &account, Some(token.login)).await?;
            answer = self.native_ask(method, path, &token, json).await?;
        }
        succeeded(answer)
    }

    /// The user the profile's password signs in as, logging in where no login is held.
    pub(crate) async fn native_user(&self) -> NetResult<User> {
        let account = self.native_account()?;
        Ok(self.native.token(self, &account, None).await?.user)
    }

    /// The user and password the profile logs in to Navidrome with.
    fn native_account(&self) -> NetResult<(String, String)> {
        self.core.account.read().as_ref().and_then(Account::login).ok_or_else(|| nowhere("password to log in with"))
    }

    /// The token a login with `account`'s user and password gives, and who it is for.
    async fn native_login(&self, (user, password): &(String, String)) -> NetResult<(String, User)> {
        let body = serde_json::json!({ "username": user, "password": password }).to_string();
        let answer = self.native_exchange(HttpMethod::Post, "/auth/login", None, Some(&body), true).await?;
        let LoggedIn { token, user } = serde_json::from_slice(&succeeded(answer)?).map_err(|e| NetError::Parse { reason: e.to_string() })?;
        Ok((token, user))
    }

    /// One request with `token`, which its answer may renew, an error status's too.
    async fn native_ask(&self, method: HttpMethod, path: &str, token: &Token, json: Option<&str>) -> NetResult<TransportResponse> {
        let answer = self.native_exchange(method, path, Some(&token.value), json, method != HttpMethod::Post).await?;
        if let Some(renewed) = answer.headers.iter().find(|h| h.name == TOKEN) {
            self.native.renewed(token.login, &renewed.value).await;
        }
        Ok(answer)
    }

    /// One exchange at the profile's address, retried through the other one as [`Client::fetch`] is.
    async fn native_exchange(&self, method: HttpMethod, path: &str, token: Option<&str>, json: Option<&str>, repeatable: bool) -> NetResult<TransportResponse> {
        let request = || Exchange {
            url: format!("{}{path}", self.core.server.read().base),
            headers: token.map(|t| (TOKEN.to_string(), format!("Bearer {t}"))).into_iter().collect::<HashMap<_, _>>(),
            json: json.map(str::to_string),
            method: Some(method),
            ..Default::default()
        };
        match self.transport.send(request()).await.map_err(NetError::from) {
            Err(e) if self.moved_for(&e, repeatable).await => Ok(self.transport.send(request()).await?),
            answer => answer,
        }
    }
}
