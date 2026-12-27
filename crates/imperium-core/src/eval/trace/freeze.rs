use std::collections::BTreeMap;

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The evaluation-only copy of the five workflows: each file's digest (line endings as LF) and
/// each package's digest over them. A changed workflow is a new freeze, not an edit of a result.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Freeze {
    pub version: u32,
    pub purpose: String,
    pub workflows: Vec<FrozenWorkflow>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenWorkflow {
    pub name: String,
    pub digest: String,
    pub files: BTreeMap<String, String>,
}

/// The freeze this build carries.
///
/// # Panics
///
/// The built-in manifest does not parse, which its test rules out.
pub fn freeze() -> Freeze {
    serde_json::from_str(include_str!("freeze.json")).expect("the built-in freeze parses")
}

/// `sha256:` and the hex digest of `bytes`.
pub(super) fn digest(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256:{hex}")
}

impl FrozenWorkflow {
    /// The digest of a package whose files have these digests.
    pub fn package_digest(files: &BTreeMap<String, String>) -> String {
        let lines: String = files
            .iter()
            .map(|(path, digest)| format!("{path}={digest}\n"))
            .collect();
        digest(lines.as_bytes())
    }

    /// Whether `files` (path to content) are exactly the frozen ones.
    pub fn matches(&self, files: &BTreeMap<String, Vec<u8>>) -> bool {
        files.len() == self.files.len()
            && files.iter().all(|(path, content)| {
                let text: Vec<u8> = without_returns(content);
                self.files.get(path) == Some(&digest(&text))
            })
    }
}

/// `content` with CRLF line endings read as LF, so a checkout's setting changes no digest.
fn without_returns(content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len());
    for (index, byte) in content.iter().enumerate() {
        if *byte != b'\r' || content.get(index + 1) != Some(&b'\n') {
            out.push(*byte);
        }
    }
    out
}
