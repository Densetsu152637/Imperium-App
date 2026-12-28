//! Browser site grants and cookie controls (protocol 0.131); the user's own calls.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

method!(
    /// `browser.sites_list`: the saved site grants.
    pub BrowserSitesList("browser.sites_list"): BrowserSitesListParams => BrowserSitesListResult
);

wire_default!(
    pub struct BrowserSitesListParams {}
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum BrowserSiteDecision {
        AllowOnce,
        Always,
        #[default]
        Deny,
    }
);

wire_default!(
    pub struct BrowserSiteGrant {
        pub pattern: String,
        pub decision: BrowserSiteDecision,
        #[serde(default)]
        pub read_only: bool,
        /// Made from `web.allow_domains`.
        #[serde(default)]
        pub migrated: bool,
    }
);

wire_default!(
    pub struct BrowserSitesListResult {
        #[serde(default)]
        pub grants: Vec<BrowserSiteGrant>,
    }
);

method!(
    /// `browser.sites_revoke`: forget one grant; the site asks again.
    pub BrowserSitesRevoke("browser.sites_revoke"): BrowserSitesRevokeParams => Accepted
);

wire_default!(
    pub struct BrowserSitesRevokeParams {
        pub pattern: String,
    }
);

method!(
    /// `browser.cookies_opt_out`: stop one session using the shared cookies, for good.
    pub BrowserCookiesOptOut("browser.cookies_opt_out"): BrowserSessionParams => Accepted
);

method!(
    /// `browser.clear_data`: clear browsing data.
    pub BrowserClearData("browser.clear_data"): BrowserSessionParams => Accepted
);

wire_default!(
    pub struct BrowserSessionParams {
        /// Absent clears the shared profile.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub session_id: Option<String>,
    }
);
