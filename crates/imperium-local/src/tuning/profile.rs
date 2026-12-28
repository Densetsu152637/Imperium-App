//! The tuned profiles, one per model, each valid only for the model file, runtime build and
//! hardware it was measured with.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use imperium_api::encoding::hex;
use imperium_config::{ContextLimit, LlamaCppSettings};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Measurement, TunedSettings, UserSet};
use crate::hardware::Hardware;

/// The file's format; a file of another version is not read.
const VERSION: u32 = 1;

/// What a profile was measured with. It is dropped when any part changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileKey {
    /// [`hash_model_files`] of the model.
    pub model_hash: String,
    /// The runtime release and pack that served it.
    pub runtime_build: String,
    /// [`hardware_fingerprint`] of the machine.
    pub hardware: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub key: ProfileKey,
    pub settings: TunedSettings,
    pub measurement: Measurement,
}

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path} is not a tuned-profile file: {message}")]
    Format { path: PathBuf, message: String },
}

#[derive(Debug, Serialize, Deserialize)]
struct File {
    version: u32,
    profiles: BTreeMap<String, Profile>,
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> ProfileError {
    let path = path.to_path_buf();
    move |source| ProfileError::Io { path, source }
}

/// The SHA-256 of a model's files, in order (every part of a split model). It reads them whole.
pub fn hash_model_files(paths: &[PathBuf]) -> Result<String, ProfileError> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    for path in paths {
        let mut file = std::fs::File::open(path).map_err(io_error(path))?;
        loop {
            let read = file.read(&mut buffer).map_err(io_error(path))?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
    }
    Ok(hex(&hasher.finalize()))
}

/// What of the machine a measurement depends on. Free memory is left out: it changes all day.
pub fn hardware_fingerprint(hardware: &Hardware) -> String {
    let gpus: Vec<String> = hardware
        .gpus
        .iter()
        .map(|gpu| {
            format!(
                "{}|{}|{}|{}",
                gpu.vendor,
                gpu.name,
                gpu.vram_total_bytes,
                gpu.driver.as_deref().unwrap_or("")
            )
        })
        .collect();
    let described = format!(
        "{};{};{};{}",
        gpus.join(";"),
        hardware.ram_total_bytes,
        hardware.cpu_cores,
        hardware.unified_memory
    );
    hex(&Sha256::digest(described.as_bytes()))
}

impl UserSet {
    /// What the user set for `model_id`: its own keys, the global keys that differ from the
    /// shipped defaults, and the flags in the extra arguments. A global key written with its
    /// default value cannot be told from an unset one here; a caller that knows which keys were
    /// written should set those fields too.
    pub fn of(llama: &LlamaCppSettings, model_id: &str) -> Self {
        let own = llama.models.get(model_id).cloned().unwrap_or_default();
        let args: Vec<&str> = llama
            .extra_args
            .iter()
            .chain(own.extra_args.iter().flatten())
            .map(|arg| arg.split('=').next().unwrap_or(arg))
            .collect();
        let flag = |names: &[&str]| args.iter().any(|arg| names.contains(arg));
        let flash = own.flash_attn.is_some()
            || llama.flash_attn != "auto"
            || flag(&["-fa", "--flash-attn"]);
        let cache = llama.cache_type != "f16";
        UserSet {
            cpu_moe_layers: own.cpu_moe_layers.is_some()
                || flag(&["-ncmoe", "--n-cpu-moe", "-cmoe", "--cpu-moe"]),
            threads: flag(&["-t", "--threads"]),
            batch_size: flag(&["-b", "--batch-size"]),
            ubatch_size: flag(&["-ub", "--ubatch-size"]),
            flash_attn: flash,
            cache_type_k: cache || own.cache_type_k.is_some() || flag(&["-ctk", "--cache-type-k"]),
            cache_type_v: cache || own.cache_type_v.is_some() || flag(&["-ctv", "--cache-type-v"]),
            context: own.context.is_some()
                || own.pool_tokens.is_some()
                || llama.pool_tokens.is_some()
                || llama.context != ContextLimit::Auto
                || flag(&["-c", "--ctx-size"]),
            mmap: flag(&["--mmap", "--no-mmap"]),
            // `--spec-type` is the user's own speculation, which a profile's draft would override.
            draft: own.draft_model.is_some() || flag(&["--spec-type"]),
        }
    }
}

/// The tuned profiles kept in one JSON file.
#[derive(Debug)]
pub struct ProfileStore {
    path: PathBuf,
    profiles: BTreeMap<String, Profile>,
}

impl ProfileStore {
    /// Reads the store at `path`; a missing file is an empty store.
    pub fn open(path: PathBuf) -> Result<Self, ProfileError> {
        let profiles = match std::fs::read(&path) {
            Ok(bytes) => {
                let file: File =
                    serde_json::from_slice(&bytes).map_err(|error| ProfileError::Format {
                        path: path.clone(),
                        message: error.to_string(),
                    })?;
                if file.version == VERSION {
                    file.profiles
                } else {
                    BTreeMap::new()
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(io_error(&path)(error)),
        };
        Ok(ProfileStore { path, profiles })
    }

    /// Keeps `profile` as the one of `model_id`.
    pub fn put(&mut self, model_id: &str, profile: Profile) -> Result<(), ProfileError> {
        self.profiles.insert(model_id.to_string(), profile);
        self.save()
    }

    /// The profile of `model_id` measured with `key`. One measured with another key is dropped.
    pub fn get(
        &mut self,
        model_id: &str,
        key: &ProfileKey,
    ) -> Result<Option<Profile>, ProfileError> {
        match self.profiles.get(model_id) {
            Some(profile) if profile.key == *key => Ok(Some(profile.clone())),
            Some(_) => {
                self.profiles.remove(model_id);
                self.save()?;
                Ok(None)
            }
            None => Ok(None),
        }
    }

    fn save(&self) -> Result<(), ProfileError> {
        let file = File {
            version: VERSION,
            profiles: self.profiles.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|error| ProfileError::Format {
            path: self.path.clone(),
            message: error.to_string(),
        })?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(io_error(parent))?;
        }
        let part = self.path.with_extension("part");
        std::fs::write(&part, bytes).map_err(io_error(&part))?;
        std::fs::rename(&part, &self.path).map_err(io_error(&self.path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::Gpu;
    use imperium_config::{Config, CpuMoeLayers, Layer, LocalModelSettings};

    fn key() -> ProfileKey {
        ProfileKey {
            model_hash: "model".into(),
            runtime_build: "b1".into(),
            hardware: "machine".into(),
        }
    }

    fn profile() -> Profile {
        Profile {
            key: key(),
            settings: TunedSettings {
                cpu_moe_layers: 4,
                threads: 8,
                batch_size: 1024,
                ubatch_size: 256,
                flash_attn: true,
                cache_type: "q8_0".into(),
                context: 16_384,
                mmap: false,
                draft: None,
                held: UserSet {
                    threads: true,
                    ..UserSet::default()
                },
            },
            measurement: Measurement {
                prompt_tokens_per_s: 100.0,
                generation_tokens_per_s: 20.0,
                gpu_percent: 80.0,
                cpu_percent: 30.0,
                peak_ram_bytes: 1,
                peak_vram_bytes: 2,
            },
        }
    }

    #[test]
    fn a_profile_survives_a_restart_and_is_dropped_when_a_key_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tuned.json");
        let changes: [fn(&mut ProfileKey); 3] = [
            |key| key.model_hash = "other".into(),
            |key| key.runtime_build = "b2".into(),
            |key| key.hardware = "other".into(),
        ];
        for change in changes {
            ProfileStore::open(path.clone())
                .unwrap()
                .put("m", profile())
                .unwrap();
            let mut store = ProfileStore::open(path.clone()).unwrap();
            assert_eq!(store.get("m", &key()).unwrap(), Some(profile()));
            let mut changed = key();
            change(&mut changed);
            assert_eq!(store.get("m", &changed).unwrap(), None);
            // Dropped, also for the key it was measured with.
            let mut store = ProfileStore::open(path.clone()).unwrap();
            assert_eq!(store.get("m", &key()).unwrap(), None);
        }
    }

    #[test]
    fn a_broken_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tuned.json");
        std::fs::write(&path, "not json").unwrap();
        assert!(matches!(
            ProfileStore::open(path),
            Err(ProfileError::Format { .. })
        ));
    }

    #[test]
    fn the_model_hash_follows_the_bytes_of_every_part() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("a");
        let second = dir.path().join("b");
        std::fs::write(&first, "one").unwrap();
        std::fs::write(&second, "two").unwrap();
        let parts = [first, second.clone()];
        let before = hash_model_files(&parts).unwrap();
        std::fs::write(&second, "owt").unwrap();
        assert_ne!(before, hash_model_files(&parts).unwrap());
        assert!(hash_model_files(&[dir.path().join("gone")]).is_err());
    }

    fn default_llama() -> LlamaCppSettings {
        let settings = Config::from_layers([Layer::defaults()]).settings();
        settings.unwrap().runtime.llamacpp
    }

    fn per_model(change: impl FnOnce(&mut LocalModelSettings)) -> UserSet {
        let mut own = LocalModelSettings::default();
        change(&mut own);
        let mut llama = default_llama();
        llama.models.insert("m".into(), own);
        UserSet::of(&llama, "m")
    }

    fn global(change: impl FnOnce(&mut LlamaCppSettings)) -> UserSet {
        let mut llama = default_llama();
        change(&mut llama);
        UserSet::of(&llama, "m")
    }

    #[test]
    fn nothing_is_user_set_by_default() {
        assert_eq!(global(|_| {}), UserSet::default());
    }

    #[test]
    fn a_models_own_keys_are_user_set() {
        let context = UserSet {
            context: true,
            ..UserSet::default()
        };
        assert_eq!(
            per_model(|m| m.context = Some(ContextLimit::Tokens(4096))),
            context
        );
        assert_eq!(per_model(|m| m.pool_tokens = Some(4096)), context);
        assert!(per_model(|m| m.flash_attn = Some("on".into())).flash_attn);
        assert!(per_model(|m| m.cache_type_k = Some("q8_0".into())).cache_type_k);
        assert!(per_model(|m| m.cache_type_v = Some("q8_0".into())).cache_type_v);
        assert!(per_model(|m| m.cpu_moe_layers = Some(CpuMoeLayers::Off)).cpu_moe_layers);
        assert!(per_model(|m| m.draft_model = Some("small".into())).draft);
    }

    #[test]
    fn a_changed_global_key_is_user_set() {
        assert!(global(|g| g.flash_attn = "off".into()).flash_attn);
        let cache = global(|g| g.cache_type = "q8_0".into());
        assert!(cache.cache_type_k && cache.cache_type_v);
        assert!(global(|g| g.pool_tokens = Some(4096)).context);
        assert!(global(|g| g.context = ContextLimit::Tokens(4096)).context);
    }

    #[test]
    fn a_flag_in_the_extra_arguments_is_user_set() {
        type Field = fn(UserSet) -> bool;
        let flags: [(&str, Field); 21] = [
            ("-ncmoe", |u| u.cpu_moe_layers),
            ("--n-cpu-moe", |u| u.cpu_moe_layers),
            ("-cmoe", |u| u.cpu_moe_layers),
            ("--cpu-moe", |u| u.cpu_moe_layers),
            ("-t", |u| u.threads),
            ("--threads", |u| u.threads),
            ("-b", |u| u.batch_size),
            ("--batch-size", |u| u.batch_size),
            ("-ub", |u| u.ubatch_size),
            ("--ubatch-size", |u| u.ubatch_size),
            ("-fa", |u| u.flash_attn),
            ("--flash-attn", |u| u.flash_attn),
            ("-ctk", |u| u.cache_type_k),
            ("--cache-type-k", |u| u.cache_type_k),
            ("-ctv", |u| u.cache_type_v),
            ("--cache-type-v", |u| u.cache_type_v),
            ("-c", |u| u.context),
            ("--ctx-size", |u| u.context),
            ("--mmap", |u| u.mmap),
            ("--no-mmap", |u| u.mmap),
            ("--spec-type", |u| u.draft),
        ];
        for (flag, field) in flags {
            for arg in [flag.to_string(), format!("{flag}=1")] {
                assert!(field(global(|g| g.extra_args = vec![arg.clone()])), "{arg}");
                let own = per_model(|m| m.extra_args = Some(vec![arg.clone()]));
                assert!(field(own), "{arg}");
            }
        }
    }

    #[test]
    fn the_fingerprint_ignores_free_memory_only() {
        let hardware = Hardware {
            gpus: vec![Gpu {
                name: "card".into(),
                vendor: "nvidia".into(),
                vram_total_bytes: 16,
                vram_free_bytes: 8,
                driver: Some("1".into()),
            }],
            ram_total_bytes: 64,
            ram_available_bytes: 32,
            cpu_cores: 8,
            unified_memory: false,
            overridden: false,
            vram_overridden: false,
        };
        let mut busy = hardware.clone();
        busy.ram_available_bytes = 1;
        busy.gpus[0].vram_free_bytes = 1;
        assert_eq!(hardware_fingerprint(&hardware), hardware_fingerprint(&busy));
        let mut updated = hardware.clone();
        updated.gpus[0].driver = Some("2".into());
        assert_ne!(
            hardware_fingerprint(&hardware),
            hardware_fingerprint(&updated)
        );
    }
}
