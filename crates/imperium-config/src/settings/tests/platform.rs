use super::super::*;
use crate::{Config, Layer, Source};

fn config(text: &str) -> Config {
    Config::from_layers([
        Layer::defaults(),
        Layer::new(Source::User("u".into()), text.parse().unwrap()),
    ])
}

fn load(text: &str) -> Result<Settings, String> {
    config(text).settings().map_err(|error| error.to_string())
}

#[test]
fn unset_shared_keys_are_the_safe_defaults() {
    let settings = load("[media.speech]\nendpoint = 'openrouter'\nmodel = 'tts'").unwrap();
    assert_eq!(settings.plan.approval, PlanApproval::Auto);
    assert_eq!(settings.update.channel, UpdateChannel::Stable);
    assert_eq!(settings.browser.cookies, BrowserCookies::Shared);
    assert!(!settings.browser.diagnostics && !settings.handover.accept);
    assert_eq!(settings.scheduler.max_running, 2);
    assert_eq!(settings.scheduler.pause_limit, "24h");
    assert!(settings.tools.cas.enabled && settings.harness.code_query);
    assert!(!settings.mcp.builtin.lookup.enabled);
    assert_eq!(settings.agents.max_concurrent, 0);
    assert_eq!(settings.media.speech.unwrap().backend, "openai");
}

#[test]
fn values_outside_what_is_offered_are_refused() {
    assert!(load("[update]\nchannel = 'experimental'").is_ok());
    assert!(load("[update]\nchannel = 'nightly'").is_err());
    assert!(load("[scheduler]\nmax_running = 33").is_err());
    // A file that holds this one keeps starting, without it; writing it is refused.
    let sidecar = "[media.image]\nbackend = 'sidecar'";
    assert!(load(sidecar).unwrap().media.image.is_none());
    let error = config(sidecar).settings_strict().unwrap_err().to_string();
    assert!(error.contains("openai or comfyui"), "{error}");
}

#[test]
fn an_explicit_lookup_value_outlives_the_default() {
    // One of the two differs from the compiled default, whichever way that is set.
    for value in [false, true] {
        let settings = load(&format!("[mcp.builtin.lookup]\nenabled = {value}")).unwrap();
        assert_eq!(settings.mcp.builtin.lookup.enabled, value);
    }
}
