//! `lang.semantic_tokens`: the server's tokens for an open file, named by its legend. What the
//! server sends is untrusted: the number of tokens is bounded, and a token whose kind the legend
//! does not name is dropped.

use std::sync::Arc;

use imperium_protocol::methods::{LangFileParams, Method};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::DaemonState;

/// More than a large file has; the rest is left to the grammar.
const MAX_TOKENS: usize = 20_000;
/// Legend names longer than this are not names.
const MAX_NAME: usize = 64;

/// Private to the daemon and the desktop app until the protocol crate declares it.
pub(crate) struct LangSemanticTokens;

impl Method for LangSemanticTokens {
    const NAME: &'static str = "lang.semantic_tokens";
    type Params = LangFileParams;
    type Result = SemanticTokens;
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SemanticTokens {
    pub tokens: Vec<SemanticToken>,
}

/// Line, column and length count UTF-16 units from 0.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SemanticToken {
    pub line: u32,
    pub column: u32,
    pub length: u32,
    pub kind: String,
    pub modifiers: Vec<String>,
}

/// The names a server numbers its tokens with.
#[derive(Debug, Clone, Default)]
pub(super) struct Legend {
    kinds: Vec<String>,
    modifiers: Vec<String>,
}

impl Legend {
    /// From the `initialize` result: `None` when the server offers no full-document tokens.
    pub(super) fn of(hello: &Value) -> Option<Self> {
        let provider = &hello["capabilities"]["semanticTokensProvider"];
        if matches!(provider["full"], Value::Null | Value::Bool(false)) {
            return None;
        }
        let names = |list: &Value| -> Vec<String> {
            list.as_array()
                .into_iter()
                .flatten()
                .take(256)
                // A name that is not one keeps its place, empty.
                .map(|name| {
                    let name = name.as_str().filter(|name| name.len() <= MAX_NAME);
                    name.unwrap_or_default().to_owned()
                })
                .collect()
        };
        Some(Self {
            kinds: names(&provider["legend"]["tokenTypes"]),
            modifiers: names(&provider["legend"]["tokenModifiers"]),
        })
    }

    /// The five-number groups of a `semanticTokens/full` result, with their names.
    fn decode(&self, result: &Value) -> SemanticTokens {
        let data: Option<Vec<u32>> = result["data"].as_array().and_then(|data| {
            data.iter()
                .take(MAX_TOKENS * 5)
                .map(|n| n.as_u64().and_then(|n| u32::try_from(n).ok()))
                .collect()
        });
        let tokens = imperium_lsp::decode(&data.unwrap_or_default())
            .into_iter()
            .filter_map(|token| {
                let kind = self.kinds.get(usize::try_from(token.kind).ok()?)?;
                if kind.is_empty() || token.length == 0 {
                    return None;
                }
                let modifiers = self
                    .modifiers
                    .iter()
                    .take(32)
                    .enumerate()
                    .filter(|(bit, name)| token.modifiers & (1 << bit) != 0 && !name.is_empty())
                    .map(|(_, name)| name.clone())
                    .collect();
                Some(SemanticToken {
                    line: token.line,
                    column: token.start,
                    length: token.length,
                    kind: kind.clone(),
                    modifiers,
                })
            })
            .collect();
        SemanticTokens { tokens }
    }
}

/// The tokens of the file's running server; none when it offers none.
pub(crate) async fn tokens(
    state: &Arc<DaemonState>,
    file: LangFileParams,
) -> Result<SemanticTokens, String> {
    let (client, legend, path) = super::with_running(state, &file, |running, path| {
        (
            running.client.clone(),
            running.legend.clone(),
            path.to_path_buf(),
        )
    })?
    .ok_or("no language server is running for this file")?;
    let Some(legend) = legend else {
        return Ok(SemanticTokens::default());
    };
    let result = client
        .request(
            "textDocument/semanticTokens/full",
            json!({"textDocument": {"uri": imperium_lsp::to_uri(&path)}}),
        )
        .await
        .map_err(|error| error.to_string())?;
    Ok(legend.decode(&result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_named_by_the_servers_legend() {
        let hello = json!({"capabilities": {"semanticTokensProvider": {"full": true, "legend": {
            "tokenTypes": ["function", "parameter"],
            "tokenModifiers": ["readonly", "deprecated"],
        }}}});
        let legend = Legend::of(&hello).unwrap();
        // The third token's kind is past the legend and is dropped.
        let found = legend.decode(&json!({"data": [0, 3, 2, 1, 0, 1, 4, 5, 0, 3, 0, 9, 1, 7, 0]}));
        assert_eq!(
            found.tokens,
            [
                SemanticToken {
                    line: 0,
                    column: 3,
                    length: 2,
                    kind: "parameter".into(),
                    modifiers: vec![],
                },
                SemanticToken {
                    line: 1,
                    column: 4,
                    length: 5,
                    kind: "function".into(),
                    modifiers: vec!["readonly".into(), "deprecated".into()],
                },
            ]
        );
        assert!(legend.decode(&json!({"data": [0, "x"]})).tokens.is_empty());
        assert!(Legend::of(&json!({"capabilities": {}})).is_none());
    }
}
