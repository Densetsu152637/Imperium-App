//! Repository trust: a repository's `allow` rules decide only after the user trusts the folder
//! for exactly those rules. The record holds a hash of the rules and an HMAC made with a key in
//! the secret store, so an edited record, or edited rules, trust nothing.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use imperium_policy::permissions::{RepositoryAllows, parse_lists};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Config, Layer};
use crate::{EnvironmentConfig, RepositoryRule, SecretName, SecretStore};

/// In `<data>`; one of the guarded approval records (`state::protect::APPROVAL_FILES`).
pub const TRUST_FILE: &str = "permission-trust.json";

const KEY_NAME: &str = "imperium.repository-trust-key";

/// Why trust could not be recorded or removed. Never holds a secret.
#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("the secret store could not be used: {0}")]
    Secret(#[from] crate::SecretError),
    #[error("could not read or write the trust records: {0}")]
    Io(#[from] std::io::Error),
    #[error("the trust records are not valid: {0}")]
    Json(#[from] serde_json::Error),
    #[error("no random key could be made")]
    Random,
}

/// One trusted folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRecord {
    pub folder: String,
    pub hash: String,
    mac: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct TrustFile {
    #[serde(default)]
    records: Vec<TrustRecord>,
}

/// The folder as records name it: links resolved, so one folder has one record.
pub fn folder_key(folder: &Path) -> String {
    std::fs::canonicalize(folder)
        .unwrap_or_else(|_| folder.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Each part with its length, so two lists never make the same bytes.
fn feed(hasher: &mut Sha256, parts: &[&str]) {
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
}

/// HMAC-SHA256 over `parts`. The key is never longer than one block.
pub fn hmac_hex(key: &[u8; 32], parts: &[&str]) -> String {
    let mut block = [0u8; 64];
    block[..key.len()].copy_from_slice(key);
    let mut inner = Sha256::new();
    inner.update(block.map(|byte| byte ^ 0x36));
    feed(&mut inner, parts);
    let mut outer = Sha256::new();
    outer.update(block.map(|byte| byte ^ 0x5c));
    outer.update(inner.finalize());
    hex(&outer.finalize())
}

pub fn same_mac(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |all, (x, y)| all | (x ^ y))
            == 0
}

/// The signing key, when one was made.
pub fn load_key(secrets: &dyn SecretStore) -> Option<[u8; 32]> {
    let text = secrets
        .load(&SecretName::internal(KEY_NAME))
        .ok()
        .flatten()?;
    STANDARD.decode(text).ok()?.try_into().ok()
}

/// The signing key, made on the first approval and again when the stored one is damaged.
pub fn make_key(secrets: &dyn SecretStore) -> Result<[u8; 32], TrustError> {
    // A new key would end every trust record made with the old one, so none is made when the
    // store cannot answer. A value that is no key verifies no record already: it is replaced,
    // as nothing else could ever write the reserved name again.
    if let Some(text) = secrets.load(&SecretName::internal(KEY_NAME))? {
        if let Some(key) = STANDARD
            .decode(text)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
        {
            return Ok(key);
        }
        tracing::warn!("the repository trust key is damaged; a new one is made");
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(|_| TrustError::Random)?;
    secrets.store(&SecretName::internal(KEY_NAME), &STANDARD.encode(key))?;
    Ok(key)
}

/// The `allow` rules the files of `folder` hold now.
pub fn read_allow(folder: &Path, environment_id: &str) -> Vec<RepositoryRule> {
    EnvironmentConfig::load(folder, environment_id)
        .apply(
            &Config::from_layers([Layer::defaults()])
                .settings()
                .expect("built-in defaults are valid settings (covered by tests)"),
        )
        .repository_permissions
        .held_allow
}

/// The hash of exactly these rules and the files they are in; `None` when there are none.
pub fn rules_hash(folder: &Path, rules: &[RepositoryRule]) -> Option<String> {
    if rules.is_empty() {
        return None;
    }
    // The files may be named under the folder as given or with its links resolved.
    let real = std::fs::canonicalize(folder).ok();
    let mut lines: Vec<(String, &str)> = rules
        .iter()
        .map(|rule| {
            let file = rule
                .file
                .strip_prefix(folder)
                .ok()
                .or_else(|| rule.file.strip_prefix(real.as_deref()?).ok())
                .unwrap_or(&rule.file);
            (
                file.to_string_lossy().replace('\\', "/"),
                rule.rule.as_str(),
            )
        })
        .collect();
    lines.sort();
    lines.dedup();
    let mut hasher = Sha256::new();
    for (file, rule) in lines {
        feed(&mut hasher, &[&file, rule]);
    }
    Some(hex(&hasher.finalize()))
}

fn read_file(data_dir: &Path) -> Result<TrustFile, TrustError> {
    match std::fs::read_to_string(data_dir.join(TRUST_FILE)) {
        Ok(text) => Ok(serde_json::from_str(&text)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(TrustFile::default()),
        Err(error) => Err(error.into()),
    }
}

fn write_file(data_dir: &Path, file: &TrustFile) -> Result<(), TrustError> {
    std::fs::create_dir_all(data_dir)?;
    let scratch = data_dir.join(format!("{TRUST_FILE}.tmp"));
    std::fs::write(&scratch, serde_json::to_vec_pretty(file)?)?;
    std::fs::rename(scratch, data_dir.join(TRUST_FILE))?;
    Ok(())
}

fn verifies(key: &[u8; 32], record: &TrustRecord) -> bool {
    same_mac(
        &record.mac,
        &hmac_hex(key, &["repository", &record.folder, &record.hash]),
    )
}

/// Records that the user trusts `folder` for the rules with `hash`. Call only for the user.
pub fn trust(
    data_dir: &Path,
    secrets: &dyn SecretStore,
    folder: &Path,
    hash: &str,
) -> Result<(), TrustError> {
    let key = make_key(secrets)?;
    let folder = folder_key(folder);
    let mac = hmac_hex(&key, &["repository", &folder, hash]);
    let mut file = read_file(data_dir)?;
    file.records.retain(|record| record.folder != folder);
    file.records.push(TrustRecord {
        folder,
        hash: hash.to_string(),
        mac,
    });
    write_file(data_dir, &file)
}

/// Removes the trust of `folder`; `false` when there was none.
pub fn revoke(data_dir: &Path, folder: &Path) -> Result<bool, TrustError> {
    let folder = folder_key(folder);
    let mut file = read_file(data_dir)?;
    let before = file.records.len();
    file.records.retain(|record| record.folder != folder);
    if file.records.len() == before {
        return Ok(false);
    }
    write_file(data_dir, &file)?;
    Ok(true)
}

/// The records, each with whether its signature holds.
pub fn list(
    data_dir: &Path,
    secrets: &dyn SecretStore,
) -> Result<Vec<(TrustRecord, bool)>, TrustError> {
    let key = load_key(secrets);
    Ok(read_file(data_dir)?
        .records
        .into_iter()
        .map(|record| {
            let holds = key.as_ref().is_some_and(|key| verifies(key, &record));
            (record, holds)
        })
        .collect())
}

fn holds(
    data_dir: &Path,
    key: &OnceLock<[u8; 32]>,
    secrets: &dyn SecretStore,
    folder: &str,
    hash: &str,
) -> bool {
    let Ok(file) = read_file(data_dir) else {
        return false;
    };
    let Some(record) = file
        .records
        .iter()
        .find(|record| record.folder == folder && record.hash == hash)
    else {
        return false;
    };
    // The key is read only once a record names this folder, and then kept.
    if key.get().is_none()
        && let Some(loaded) = load_key(secrets)
    {
        let _ = key.set(loaded);
    }
    key.get().is_some_and(|key| verifies(key, record))
}

/// Whether a signed record trusts `folder` for exactly the rules with `hash`.
pub fn is_trusted(data_dir: &Path, secrets: &dyn SecretStore, folder: &Path, hash: &str) -> bool {
    holds(
        data_dir,
        &OnceLock::new(),
        secrets,
        &folder_key(folder),
        hash,
    )
}

/// The allow rules of a session whose environment's first folder is `folder`.
pub fn session_allows(
    data_dir: PathBuf,
    secrets: Arc<dyn SecretStore>,
    folder: PathBuf,
    environment_id: String,
) -> RepositoryAllows {
    let key = OnceLock::new();
    let trusted_folder = folder_key(&folder);
    RepositoryAllows::new(
        move || {
            let rules = read_allow(&folder, &environment_id);
            let hash = rules_hash(&folder, &rules);
            let list: Vec<String> = rules.iter().map(|rule| rule.rule.clone()).collect();
            (parse_lists(&list, &[], &[]).0, hash)
        },
        move |hash| holds(&data_dir, &key, secrets.as_ref(), &trusted_folder, hash),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemorySecrets;

    fn rule(folder: &Path, text: &str) -> RepositoryRule {
        RepositoryRule {
            rule: text.to_string(),
            file: folder.join(".claude/settings.json"),
        }
    }

    #[test]
    fn only_a_signed_record_of_the_same_rules_trusts() {
        let data = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::default();
        let rules = [rule(repo.path(), "Bash(npm test)")];
        let hash = rules_hash(repo.path(), &rules).unwrap();
        assert!(!is_trusted(data.path(), &secrets, repo.path(), &hash));
        trust(data.path(), &secrets, repo.path(), &hash).unwrap();
        assert!(is_trusted(data.path(), &secrets, repo.path(), &hash));

        let more = [rules[0].clone(), rule(repo.path(), "Bash(npm run lint)")];
        let changed = rules_hash(repo.path(), &more).unwrap();
        assert!(!is_trusted(data.path(), &secrets, repo.path(), &changed));

        // A record edited to name the new rules has a bad signature.
        let file = data.path().join(TRUST_FILE);
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace(&hash, &changed)).unwrap();
        assert!(!is_trusted(data.path(), &secrets, repo.path(), &changed));
        assert!(!list(data.path(), &secrets).unwrap()[0].1);

        assert!(revoke(data.path(), repo.path()).unwrap());
        assert!(list(data.path(), &secrets).unwrap().is_empty());
    }

    #[test]
    fn a_damaged_key_is_replaced_so_approvals_work_again() {
        let secrets = MemorySecrets::default();
        let name = SecretName::internal(KEY_NAME);
        secrets.store(&name, "not a key").unwrap();
        let key = make_key(&secrets).unwrap();
        assert_eq!(load_key(&secrets), Some(key));
        assert_eq!(make_key(&secrets).unwrap(), key);
    }
}
