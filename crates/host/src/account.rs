//! A saved profile's account: signing it in and out, and who it acts as, through a client of the profile's
//! own. The open session keeps one ([`crate::session::Handle::account`]); the account sheet opened on
//! another profile makes one for it (`desktop::Root::account`), so editing it opens nothing else.

use std::sync::Arc;

use nori_core::client::Client;
use nori_core::providers::{Identity, SignInResult};
use nori_core::settings::SavedServer;
use nori_core::settings_store::Settings;
use nori_core::transport::{block_on, NetError};

/// One profile's account, cheap to clone.
#[derive(Clone)]
pub struct Account(Arc<Parts>);

struct Parts {
    client: Arc<Client>,
    settings: Arc<Settings>,
    profile: String,
    /// Told when the profile's picture changed.
    pictured: Box<dyn Fn() + Send + Sync>,
    /// An open session checks an indexed library after a code sign-in.
    connected: Box<dyn Fn() + Send + Sync>,
}

impl Account {
    /// `profile`'s account through `client`; `pictured` hears its picture change.
    pub(crate) fn new(client: Arc<Client>, settings: Arc<Settings>, profile: String, pictured: Box<dyn Fn() + Send + Sync>, connected: Box<dyn Fn() + Send + Sync>) -> Account {
        Account(Arc::new(Parts { client, settings, profile, pictured, connected }))
    }

    /// `profile`'s account apart from any session open, with a core and client of its own over the
    /// profile's own connections (`http`), so editing it opens nothing else; `pictured` hears its picture
    /// change. `app` is the settings' session over the database under `data`.
    pub fn apart(app: Arc<nori_core::queue::Session>, kinds: Arc<nori_core::providers::Kinds>, http: Arc<dyn nori_core::transport::Transport>, data: &std::path::Path, profile: &SavedServer, pictured: Box<dyn Fn() + Send + Sync>) -> Result<Account, String> {
        let core = nori_core::Core::new(crate::db_path(data), nori_core::settings::server_db_id(&profile.id), app.clone()).map_err(|e| format!("the database: {e}"))?;
        core.use_kinds(kinds);
        core.configure_profile(profile.clone()).map_err(|e| format!("the server: {e}"))?;
        let client = Client::new(core, http.clone(), nori_core::covers::CoverNet::over(http));
        client.set_profile(crate::net(profile));
        Ok(Account::new(client, app.settings.clone(), profile.id.clone(), pictured, Box::new(|| {})))
    }

    pub fn client(&self) -> &Arc<Client> {
        &self.0.client
    }

    /// Signs the account in with `answer` (cookies from its page, pasted or from the sign-in window).
    pub fn sign_in(&self, answer: String) -> SignInResult {
        let r = block_on(self.0.client.sign_in(answer));
        self.signed_in(&r);
        r
    }

    /// How a sign-in went, whichever way it went (a page, pasting, a code): signed in, the profile keeps
    /// the account's name, which a session opened on it reads as signed in, and its picture.
    pub fn signed_in(&self, r: &SignInResult) {
        if let SignInResult::SignedIn { name } = r {
            self.keep(|s| std::mem::replace(&mut s.user, name.clone()) != *name);
            self.read_picture(true);
            // The profile opened before the code was approved. Its first check
            // could not populate the offline index.
            if self.client().core().rules().indexed {
                (self.0.connected)();
            }
        }
    }

    /// Signs the account out here; the profile forgets its name and picture.
    pub fn sign_out(&self) {
        self.0.client.sign_out();
        self.keep(|s| !std::mem::take(&mut s.user).is_empty());
        if self.keep(|s| s.picture.take().is_some()) {
            (self.0.pictured)();
        }
    }

    /// Those the signed-in account may act as, its own first, the one it acts as chosen; empty when it is
    /// only itself.
    pub fn identities(&self) -> Result<Vec<Identity>, NetError> {
        block_on(self.0.client.identities())
    }

    /// Acts as [`Account::identities`]' entry `index` from now on; the profile keeps its picture.
    pub fn choose_identity(&self, index: u32) -> Result<(), NetError> {
        block_on(self.0.client.choose_identity(index))?;
        self.read_picture(true);
        Ok(())
    }

    /// Keeps the picture of the account as it acts now on the profile, off this thread; `pictured` hears
    /// when it changed. With none to be had (signed out here, or away from the network) the one kept
    /// stays: it may be another device's, and it syncs.
    pub(crate) fn keep_picture(&self) {
        self.read_picture(false);
    }

    /// [`Account::keep_picture`]; of a `new` account, one without a picture leaves none.
    fn read_picture(&self, new: bool) {
        let me = self.clone();
        crate::spawn("nori-picture", move || {
            let picture = block_on(me.0.client.account_picture());
            if picture.is_none() && !new {
                return;
            }
            if me.keep(|s| std::mem::replace(&mut s.picture, picture.clone()) != picture) {
                (me.0.pictured)();
            }
        });
    }

    /// Changes the saved profile with `change`, kept when it says it changed something.
    fn keep(&self, change: impl FnOnce(&mut SavedServer) -> bool) -> bool {
        self.0.settings.update(|prefs| prefs.servers.iter_mut().find(|s| s.id == self.0.profile).is_some_and(change)).unwrap_or(false)
    }
}
