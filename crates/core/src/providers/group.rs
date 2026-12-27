//! A group's provider: a group holds no music of its own. Every item it shows is a member's, read and
//! written through that member's core ([`crate::sources`]); what reaches the group itself (an item that
//! lost its source) finds nothing here and changes nothing, so it never lands in a member it is not of.

use std::sync::Arc;

use super::{nowhere, sized, Answer, Provider, ProviderInfo, SignInCopy};
use crate::browse::ProfileRules;
use crate::cache_policy::Read;
use crate::client::{Client, NetResult, Write};
use crate::settings::{SavedServer, ServerKind};
use crate::stream::{Stream, StreamQuality};
use crate::transport::Transport;
use crate::Core;

pub(crate) struct Group;

#[async_trait::async_trait]
impl Provider for Group {
    /// Never offered: a group is made of saved profiles, not added.
    fn info(&self) -> ProviderInfo {
        ProviderInfo { kind: ServerKind::Group, fields: Vec::new(), sign_in: Vec::new(), identities: None, sign_in_copy: SignInCopy::Copied }
    }

    fn ready(&self, _: &SavedServer) -> bool {
        false
    }

    async fn check(&self, _: Arc<dyn Transport>, profile: SavedServer) -> NetResult<SavedServer> {
        Ok(profile)
    }

    /// Until its members open: what each of them offers is the group's ([`Core::source_added`]).
    fn rules(&self, _: &SavedServer, _: bool) -> ProfileRules {
        crate::browse::group_rules(Vec::new())
    }

    fn configure(&self, core: &Core, profile: &SavedServer) -> nori_model::Result<()> {
        core.serves(&format!("group:{}", profile.id))?;
        *core.server.write() = crate::api::Server::default();
        core.set_rules(self.rules(profile, false));
        *core.account.write() = None;
        Ok(())
    }

    /// A ping reaches no server of its own: whether a group's servers answer is its members' to say. A
    /// visitor has none that could fail to.
    async fn read(&self, client: &Client, read: Read) -> NetResult<Option<Answer>> {
        match read {
            Read::Ping if client.core.visitor.load(std::sync::atomic::Ordering::Acquire) => Ok(None),
            Read::Ping => Err(nowhere("server of its own to ask")),
            _ => Ok(None),
        }
    }

    async fn write(&self, _: &Client, _: Write) -> NetResult<()> {
        Err(nowhere("member for this change"))
    }

    fn stream(&self, _: &Client, _: String, _: StreamQuality) -> Stream {
        Stream { url: String::new(), quality: String::new() }
    }

    fn cover_address(&self, _: &Core, cover: &str, size: u32) -> String {
        sized(cover, size)
    }
}
