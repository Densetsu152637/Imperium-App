//! Browser site grants and cookie controls (protocol 0.131); the user's own calls.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

/// `browser.sites_list`: the saved site grants.
#[derive(Debug)]
pub struct BrowserSitesList;

impl Method for BrowserSitesList {
    const NAME: &'static str = "browser.sites_list";
    type Params = BrowserSitesListParams;
    type Result = BrowserSitesListResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowserSitesListParams {}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum BrowserSiteDecision {
    AllowOnce,
    Always,
    #[default]
    Deny,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowserSiteGrant {
    pub pattern: String,
    pub decision: BrowserSiteDecision,
    #[serde(default)]
    pub read_only: bool,
    /// Made from `web.allow_domains`.
    #[serde(default)]
    pub migrated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowserSitesListResult {
    #[serde(default)]
    pub grants: Vec<BrowserSiteGrant>,
}

/// `browser.sites_revoke`: forget one grant; the site asks again.
#[derive(Debug)]
pub struct BrowserSitesRevoke;

impl Method for BrowserSitesRevoke {
    const NAME: &'static str = "browser.sites_revoke";
    type Params = BrowserSitesRevokeParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowserSitesRevokeParams {
    pub pattern: String,
}

/// `browser.cookies_opt_out`: stop one session using the shared cookies, for good.
#[derive(Debug)]
pub struct BrowserCookiesOptOut;

impl Method for BrowserCookiesOptOut {
    const NAME: &'static str = "browser.cookies_opt_out";
    type Params = BrowserSessionParams;
    type Result = Accepted;
}

/// `browser.clear_data`: clear browsing data.
#[derive(Debug)]
pub struct BrowserClearData;

impl Method for BrowserClearData {
    const NAME: &'static str = "browser.clear_data";
    type Params = BrowserSessionParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowserSessionParams {
    /// Absent clears the shared profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
}
