//! companions.rs in a client built without plugins (the web): nothing is added to Home or Search.

use std::sync::Arc;

use futures_util::future::BoxFuture;

use crate::client::Client;
use crate::search::SearchGroup;
use crate::FeedShelf;

pub(crate) type GroupAsk = BoxFuture<'static, Option<SearchGroup>>;

impl Client {
    pub fn plugin_shelves_kept(&self) -> Vec<FeedShelf> {
        Vec::new()
    }

    pub fn plugin_shelf_asks(self: &Arc<Self>) -> Vec<BoxFuture<'static, bool>> {
        Vec::new()
    }

    pub(crate) fn plugin_groups(self: &Arc<Self>, _query: &str) -> Vec<(String, GroupAsk)> {
        Vec::new()
    }
}
