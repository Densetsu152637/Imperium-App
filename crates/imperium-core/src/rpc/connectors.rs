use super::*;

impl Connection {
    /// The `connectors` methods: `None` for a method of another group.
    ///
    /// Every method that changes a connector, starts one, or signs one in is the user's own
    /// call ([`Self::user_only`]): a connector is a command the daemon runs, or a URL it sends a
    /// keychain secret to, so a token holder that could save one (a mod's page, an agent's
    /// command) could run a program of its choosing or carry a secret away. Listing them and
    /// the catalogue stay open.
    pub(super) fn dispatch_connectors(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            McpList::NAME => call::<McpList>(c.params.take(), |_: McpListParams| {
                Ok(if self.is_the_user() {
                    crate::connectors::list_with_runtime(&self.state)
                } else {
                    crate::connectors::list(&self.state)
                })
            }),
            McpCatalog::NAME => call::<McpCatalog>(c.params.take(), |_: McpCatalogParams| {
                Ok(crate::connectors::catalog(&self.state))
            }),
            McpSave::NAME => call::<McpSave>(c.params.take(), |params| {
                if params.config.limits.is_some() {
                    self.user_only("change a connector's resource caps")?;
                }
                self.secret_write_gate(!params.secrets.is_empty(), "save a connector")?;
                crate::connectors::save(&self.state, params)
            }),
            McpInstall::NAME => call::<McpInstall>(c.params.take(), |params| {
                if self.state.secrets().read_only() {
                    // A catalogue entry that needs a secret is refused by the store with -32010;
                    // one that needs none is still the user's own call.
                    let save = crate::connectors::plan_install(&self.state, params)?;
                    self.secret_write_gate(!save.secrets.is_empty(), "install a connector")?;
                    return crate::connectors::save(&self.state, save);
                }
                self.user_only("install a connector")?;
                crate::connectors::install(&self.state, params)
            }),
            McpSetEnabled::NAME => call::<McpSetEnabled>(c.params.take(), |params| {
                self.user_only("turn a connector on or off")?;
                crate::connectors::set_enabled(&self.state, params)
            }),
            McpRemove::NAME => call::<McpRemove>(c.params.take(), |params| {
                self.user_only("remove a connector")?;
                crate::connectors::remove(&self.state, params)
            }),
            McpTest::NAME => call_later::<McpTest, _>(c.params.take(), c.later, |params| {
                let admitted = self.user_only("test a connector");
                let state = Arc::clone(&self.state);
                async move {
                    admitted?;
                    crate::connectors::test(state, params).await
                }
            }),
            McpLogin::NAME => call_later::<McpLogin, _>(c.params.take(), c.later, |params| {
                let admitted = self
                    .refuse_mcp_login()
                    .and_then(|()| self.user_only("sign in to a connector"));
                let state = Arc::clone(&self.state);
                async move {
                    admitted?;
                    crate::connectors::login(state, params).await
                }
            }),
            McpLogout::NAME => call_later::<McpLogout, _>(c.params.take(), c.later, |params| {
                let admitted = self.user_only("sign out of a connector");
                let state = Arc::clone(&self.state);
                async move {
                    admitted?;
                    crate::connectors::logout(state, params).await
                }
            }),
            _ => return None,
        })
    }
}
