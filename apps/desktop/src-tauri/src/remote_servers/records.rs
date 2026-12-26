//! Desktop server profiles contain only connection metadata. TLS credentials are provisioned
//! separately through the configured native secret store.

use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use imperium_client::SpkiPin;
use imperium_config::{AutoSecrets, Paths, SecretName, SecretStore, ssh_server::SshServerFolder};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

const LIMIT: u64 = 16 * 1024;
const RECORD_ERROR: &str = "Could not read the saved server profile.";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServerProfile {
    pub(super) name: String,
    pub(super) target: Target,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Target {
    Tls { url: String, pin: String },
    Ssh { destination: String, folder: String },
}

impl ServerProfile {
    /// The native secret that holds this server's bearer, or `None` for SSH, which reads the
    /// bearer from the server at each connection and stores nothing here.
    ///
    /// The name is derived from the profile name, address and key pin together, so a bearer
    /// stored for one server cannot be looked up for a profile of the same name that names
    /// another address or key.
    pub(super) fn credential_name(&self) -> Result<Option<SecretName>, &'static str> {
        const INVALID: &str = "The server profile cannot name a credential.";
        let Target::Tls { url, pin } = &self.target else {
            return Ok(None);
        };
        let pin: SpkiPin = pin.parse().map_err(|_| INVALID)?;
        let identity =
            serde_json::to_vec(&("tls", &self.name, url, pin.to_string())).map_err(|_| INVALID)?;
        // 160 bits: a secret name holds at most 64 characters.
        let id: String = Sha256::digest(identity)
            .iter()
            .take(20)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("remote.desktop.{id}")
            .parse()
            .map(Some)
            .map_err(|_| INVALID)
    }

    fn validate(&mut self) -> Result<(), &'static str> {
        check_name(&self.name)?;
        match &mut self.target {
            Target::Tls { url, pin } => {
                *url = tls_url(url)?;
                pin.parse::<SpkiPin>()
                    .map_err(|_| "Enter a SHA-256 server key pin from imperium server info.")?;
            }
            Target::Ssh {
                destination,
                folder,
            } => {
                if !cfg!(unix) {
                    return Err(
                        "SSH server sockets require a Unix desktop. Use pinned TLS on Windows.",
                    );
                }
                if destination.is_empty()
                    || destination.len() > 255
                    || !destination.chars().all(|c| {
                        c.is_ascii_alphanumeric()
                            || matches!(c, '@' | '.' | '-' | '_' | ':' | '[' | ']')
                    })
                {
                    return Err("Enter an OpenSSH host alias or a user@host destination.");
                }
                SshServerFolder::parse(folder)?;
            }
        }
        Ok(())
    }
}

fn check_name(name: &str) -> Result<(), &'static str> {
    let alphanumeric = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    if name.len() <= 40
        && name.starts_with(alphanumeric)
        && name
            .chars()
            .all(|c| alphanumeric(c) || matches!(c, '-' | '_'))
    {
        Ok(())
    } else {
        Err(
            "Use a name of up to 40 lowercase letters, digits, hyphens or underscores, starting with a letter or digit.",
        )
    }
}

fn tls_url(input: &str) -> Result<String, &'static str> {
    const INVALID: &str = "Enter a wss:// server address, with no credentials, query or fragment.";
    if input.len() > 2048 || input.chars().any(char::is_control) {
        return Err(INVALID);
    }
    let mut url = reqwest::Url::parse(input).map_err(|_| INVALID)?;
    if url.scheme() != "wss"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/" | "/rpc")
    {
        return Err(INVALID);
    }
    url.set_path("/rpc");
    Ok(url.into())
}

fn dir() -> Result<PathBuf, &'static str> {
    Ok(Paths::from_env()
        .map_err(|_| RECORD_ERROR)?
        .config_dir()
        .join("desktop")
        .join("servers"))
}

fn file(dir: &Path, name: &str) -> Result<PathBuf, &'static str> {
    check_name(name)?;
    Ok(dir.join(format!("server-{name}.json")))
}

pub(super) fn load(name: &str) -> Result<ServerProfile, &'static str> {
    load_from(&dir()?, name)
}

fn load_from(dir: &Path, name: &str) -> Result<ServerProfile, &'static str> {
    let path = file(dir, name)?;
    if !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(RECORD_ERROR);
    }
    let file = File::open(path).map_err(|_| RECORD_ERROR)?;
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(RECORD_ERROR);
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| RECORD_ERROR)?;
    if bytes.len() as u64 > LIMIT {
        return Err(RECORD_ERROR);
    }
    let mut profile: ServerProfile = serde_json::from_slice(&bytes).map_err(|_| RECORD_ERROR)?;
    if profile.name != name {
        return Err(RECORD_ERROR);
    }
    profile.validate()?;
    Ok(profile)
}

pub(super) fn list() -> Result<Vec<ServerProfile>, &'static str> {
    let entries = match fs::read_dir(dir()?) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(RECORD_ERROR),
    };
    let mut profiles: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name
                .to_str()?
                .strip_prefix("server-")?
                .strip_suffix(".json")?;
            load(name).ok()
        })
        .collect();
    profiles.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(profiles)
}

pub(super) fn add(profile: ServerProfile) -> Result<(), &'static str> {
    add_to(&dir()?, profile)
}

fn add_to(dir: &Path, mut profile: ServerProfile) -> Result<(), &'static str> {
    profile.validate()?;
    let path = file(dir, &profile.name)?;
    let write_error = "Could not save the server profile.";
    let bytes = serde_json::to_vec_pretty(&profile).map_err(|_| write_error)?;
    fs::create_dir_all(dir).map_err(|_| write_error)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut record = options.open(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            "A server with that name is already saved."
        } else {
            write_error
        }
    })?;
    if record
        .write_all(&bytes)
        .and_then(|()| record.sync_all())
        .is_err()
    {
        drop(record);
        let _ = fs::remove_file(path);
        return Err(write_error);
    }
    Ok(())
}

/// Removes a profile and the bearer stored for it. The bearer goes first, so a store that refuses
/// leaves the profile listed and the removal can be tried again.
pub(super) fn remove(name: &str) -> Result<(), &'static str> {
    remove_from(&dir()?, name, |secret| {
        open_secrets()?
            .delete(secret)
            .map(drop)
            .map_err(|_| "Could not delete the server credential, so the server was not removed.")
    })
}

fn remove_from(
    dir: &Path,
    name: &str,
    delete: impl FnOnce(&SecretName) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    if let Some(secret) = load_from(dir, name)?.credential_name()? {
        delete(&secret)?;
    }
    fs::remove_file(file(dir, name)?).map_err(|_| "Could not remove the server profile.")
}

fn open_secrets() -> Result<AutoSecrets, &'static str> {
    let paths = Paths::from_env().map_err(|_| "Could not locate the native secret store.")?;
    AutoSecrets::open(&paths).map_err(|_| "Could not open the native secret store.")
}

pub(super) fn tls_token(profile: &ServerProfile) -> Result<String, &'static str> {
    credential(&open_secrets()?, profile)
}

fn credential(secrets: &dyn SecretStore, profile: &ServerProfile) -> Result<String, &'static str> {
    let secret = profile
        .credential_name()?
        .ok_or("This server has no stored credential.")?;
    secrets
        .load(&secret)
        .map_err(|_| "Could not load the server credential.")?
        .filter(|token| usable_token(token))
        .ok_or("Store the server credential with the command shown for this server in Settings, then retry.")
}

pub(super) fn usable_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 4096 && token.bytes().all(|byte| byte.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use imperium_config::MemorySecrets;

    use super::*;

    const PIN: &str = "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const OTHER_PIN: &str = "sha256/AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
    const SENTINEL: &str = "native-test-bearer-63-10";

    fn profile(name: &str, url: &str, pin: &str) -> ServerProfile {
        let mut profile = ServerProfile {
            name: name.into(),
            target: Target::Tls {
                url: url.into(),
                pin: pin.into(),
            },
        };
        profile.validate().unwrap();
        profile
    }

    /// A store holding `SENTINEL` as the bearer of `profile`.
    fn store_for(profile: &ServerProfile) -> MemorySecrets {
        let secrets = MemorySecrets::default();
        let name = profile.credential_name().unwrap().unwrap();
        secrets.store(&name, SENTINEL).unwrap();
        secrets
    }

    #[test]
    fn a_native_secret_does_not_become_part_of_serialized_profile_metadata() {
        let profile = profile("example", "wss://example.test/", PIN);
        let secrets = store_for(&profile);
        assert_eq!(credential(&secrets, &profile).unwrap(), SENTINEL);
        let saved = serde_json::to_string_pretty(&profile).unwrap();
        assert!(saved.contains("wss://example.test/rpc"));
        assert!(!saved.contains(SENTINEL));
        assert!(!saved.contains("\"token\""));
    }

    #[test]
    fn a_bearer_is_found_only_for_the_address_and_pin_it_was_stored_for() {
        let secrets = store_for(&profile("prod", "wss://example.test/", PIN));
        for other in [
            profile("prod", "wss://other.test/", PIN),
            profile("prod", "wss://example.test:8443/", PIN),
            profile("prod", "wss://example.test/", OTHER_PIN),
            profile("staging", "wss://example.test/", PIN),
        ] {
            assert!(credential(&secrets, &other).is_err());
        }
        // The same server written another way keeps its bearer.
        let same = profile("prod", "wss://EXAMPLE.test/rpc", PIN);
        assert_eq!(credential(&secrets, &same).unwrap(), SENTINEL);
    }

    #[test]
    fn a_bearer_stored_under_the_profile_name_alone_is_never_used() {
        let secrets = MemorySecrets::default();
        let name: SecretName = "remote.desktop.prod.token".parse().unwrap();
        secrets.store(&name, SENTINEL).unwrap();
        assert!(credential(&secrets, &profile("prod", "wss://example.test/", PIN)).is_err());
    }

    #[test]
    fn the_longest_profile_name_still_names_a_credential() {
        let name = "a".repeat(40);
        let profile = profile(&name, "wss://example.test/", PIN);
        assert!(profile.credential_name().unwrap().is_some());
    }

    #[test]
    fn removing_a_server_deletes_its_bearer_before_the_name_can_be_added_again() {
        let dir = tempfile::tempdir().unwrap();
        let first = profile("prod", "wss://example.test/", PIN);
        let secrets = store_for(&first);
        add_to(dir.path(), first).unwrap();
        remove_from(dir.path(), "prod", |secret| {
            assert!(secrets.delete(secret).unwrap());
            Ok(())
        })
        .unwrap();
        assert!(load_from(dir.path(), "prod").is_err());
        for (url, pin) in [
            ("wss://other.test/", OTHER_PIN),
            ("wss://example.test/", PIN),
        ] {
            add_to(dir.path(), profile("prod", url, pin)).unwrap();
            let added = load_from(dir.path(), "prod").unwrap();
            assert!(credential(&secrets, &added).is_err());
            remove_from(dir.path(), "prod", |_| Ok(())).unwrap();
        }
    }

    #[test]
    fn a_server_stays_saved_when_its_bearer_cannot_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        add_to(dir.path(), profile("prod", "wss://example.test/", PIN)).unwrap();
        let refused = remove_from(dir.path(), "prod", |_| Err("refused"));
        assert_eq!(refused, Err("refused"));
        assert!(load_from(dir.path(), "prod").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn an_ssh_server_has_no_stored_bearer_to_delete() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = ServerProfile {
            name: "prod".into(),
            target: Target::Ssh {
                destination: "user@example.test".into(),
                folder: "/srv/imperium/run".into(),
            },
        };
        add_to(dir.path(), ssh).unwrap();
        remove_from(dir.path(), "prod", |_| Err("nothing is stored for SSH")).unwrap();
        assert!(load_from(dir.path(), "prod").is_err());
    }

    #[test]
    fn records_cannot_accept_credential_fields_or_addresses() {
        let unknown_field = serde_json::json!({
            "name": "example",
            "target": {"kind": "tls", "url": "wss://example.test/", "pin": PIN, "token": "synthetic-token"}
        });
        assert!(serde_json::from_value::<ServerProfile>(unknown_field).is_err());
        for input in [
            "ws://example.test/rpc",
            "wss://me:synthetic-token@example.test/rpc",
            "wss://example.test?token=synthetic-token",
        ] {
            assert!(tls_url(input).is_err());
        }
        assert_eq!(
            tls_url("wss://example.test").unwrap(),
            "wss://example.test/rpc"
        );
    }
}
