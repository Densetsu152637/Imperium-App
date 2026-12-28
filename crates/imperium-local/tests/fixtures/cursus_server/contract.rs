pub(super) const VERSION: &str = "cursus-server fixture 1 cpu";
pub(super) const MODEL_FILE: &str = "fixture.safetensors";
pub(super) const MODEL_CONTENTS: &[u8] = b"synthetic Cursus fixture";
pub(super) const CHAT_REQUEST: &str =
    r#"{"model":"fixture","messages":[{"role":"user","content":"Ping"}],"max_tokens":4}"#;
#[cfg(windows)]
pub(super) const SENTINEL_LIBRARY: &str = "imperium-cursus-fixture-resource.dll";
#[cfg(target_os = "linux")]
pub(super) const SENTINEL_LIBRARY: &str = "libimperium_cursus_fixture_resource.so";
