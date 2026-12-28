//! Local models: GGUF discovery, Hugging Face downloads, hardware probe, memory planning,
//! runtime packs, and the supervised llama.cpp, vLLM and cursus-server servers that serve them.

#![warn(unreachable_pub)]

pub mod arbiter;
pub(crate) mod archive;
pub mod backend;
pub mod calibration;
pub mod caller;
pub mod caps;
pub mod card;
pub mod cas_env;
pub mod context;
pub mod cursus;
pub mod cursus_release;
pub mod cursus_runtime;
pub mod elastic;
pub mod gguf;
pub mod gpu;
pub mod gpu_fdinfo;
pub mod gpu_profile;
pub mod gpu_windows;
pub mod hardware;
pub mod hf;
pub mod house;
pub mod ledger;
pub mod media_sidecar;
pub mod moe_fit;
pub mod monitor;
pub mod planner;
pub mod preflight;
pub mod process;
pub mod residency;
pub mod runtime;
pub mod runtime_check;
pub mod runtime_locations;
pub mod runtime_release;
pub mod runtime_shared;
pub mod runtime_update;
pub mod scan;
pub mod searxng_env;
pub(crate) mod slot_files;
pub mod speculative;
pub mod speech;
pub mod suggest;
pub mod supervisor;
pub mod tuning;
pub mod vllm_env;
pub mod whisper_runtime;
pub mod wsl;
