//! Which inline caps of an MCP server (`mcp.servers.<name>.limits`) the settings keep.

use super::{Config, Layer, Source, is_at_or_below, section_mut};

/// `layer` without them, unless it is the user's own config.
pub(super) fn without_inline_server_caps(mut layer: Layer, warnings: &mut Vec<String>) -> Layer {
    if !matches!(layer.source, Source::User(_))
        && let Some(servers) = section_mut(&mut layer.table, &["mcp", "servers"])
    {
        for (name, value) in servers {
            if let Some(server) = value.as_table_mut()
                && server.remove("limits").is_some()
            {
                warnings.push(format!(
                    "{}: ignored mcp.servers.{name}.limits: only your own config sets server caps",
                    layer.source
                ));
            }
        }
    }
    layer
}

impl Config {
    /// Leaves out inline caps of an MCP server reached by URL: it starts no process here, so they
    /// could cap nothing. The rest of the file still applies.
    pub(super) fn drop_url_server_caps(&mut self) {
        let Some(servers) = section_mut(&mut self.merged, &["mcp", "servers"]) else {
            return;
        };
        for (name, value) in servers {
            let Some(server) = value.as_table_mut() else {
                continue;
            };
            if server.contains_key("url")
                && !server.contains_key("command")
                && server.remove("limits").is_some()
            {
                let key = format!("mcp.servers.{name}.limits");
                self.origins
                    .retain(|origin, _| !is_at_or_below(origin, &key));
                self.warnings.push(format!(
                    "ignored {key}: the server is reached by URL, so it has no process here to cap"
                ));
            }
        }
    }
}
