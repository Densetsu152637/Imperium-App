use super::*;
use imperium_config::{Config, Layer, Source};

fn settings(extra: &str) -> Settings {
    Config::from_layers([
        Layer::defaults(),
        Layer::new(Source::User("u".into()), extra.parse().unwrap()),
    ])
    .settings()
    .unwrap()
}

const ENDPOINTS: &str = r#"
        [models]
        default = "local:qwen3:8b"
        [endpoints.local]
        base_url = "http://127.0.0.1:8080/v1"
        [endpoints.hosted]
        base_url = "https://example.com/v1"
        api_key = { secret = "hosted" }
        pricing."big" = { input_usd_per_mtok = 1.0, output_usd_per_mtok = 2.0 }
    "#;

#[test]
fn the_default_model_splits_on_the_first_colon() {
    let resolved = resolve_model(&settings(ENDPOINTS), None, |_| Ok(None)).unwrap();
    assert_eq!(resolved.model, "qwen3:8b");
    assert_eq!(resolved.endpoint.api_key, None);
    assert_eq!(resolved.pricing, None);
}

#[test]
fn hosted_models_load_their_key_and_prices() {
    let resolved = resolve_model(&settings(ENDPOINTS), Some("hosted:big"), |_| {
        Ok(Some("k".into()))
    })
    .unwrap();
    assert_eq!(resolved.endpoint.api_key.as_deref(), Some("k"));
    assert_eq!(resolved.pricing.unwrap().output_usd_per_mtok, 2.0);

    let missing = resolve_model(&settings(ENDPOINTS), Some("hosted:big"), |_| Ok(None));
    assert!(matches!(missing, Err(ModelError::MissingSecret(..))));
}

#[test]
fn reasoning_comes_from_the_row_then_tags_then_the_name() {
    let table = format!(
        r#"{ENDPOINTS}
[[models.catalog]]
id = "r"
spec = "hosted:plain-model"
location = "cloud"
tier = "strong"
tags = ["reasoning"]

[[models.catalog]]
id = "off"
spec = "hosted:o3"
location = "cloud"
tier = "strong"
reasoning = false

[[models.catalog]]
id = "loc"
spec = "llamacpp:qwen"
location = "local"
tier = "basic"
"#
    );
    let settings = settings(&table);
    let resolve =
        |spec: &str| resolve_model(&settings, Some(spec), |_| Ok(Some("k".into()))).unwrap();
    assert_eq!(resolve("hosted:plain-model").reasoning, Some(true));
    assert_eq!(resolve("hosted:o3").reasoning, Some(false));
    assert_eq!(resolve("hosted:o4-mini").reasoning, Some(true));
    assert_eq!(resolve("hosted:gpt-4o").reasoning, Some(false));
    // A local model nothing configured is left to its runtime, then its name.
    let local = resolve("llamacpp:qwen");
    assert_eq!(local.reasoning, None);
    assert!(!local.reasons(None));
    assert!(resolve("llamacpp:Qwen3-8B").reasons(None));
}

#[test]
fn the_context_window_comes_from_the_model_table() {
    let table = format!(
        "{ENDPOINTS}\n[[models.catalog]]\nid = \"big\"\nspec = \"hosted:big\"\n\
             location = \"cloud\"\ntier = \"strong\"\ncontext_window = 32768"
    );
    let settings = settings(&table);
    let big = resolve_model(&settings, Some("hosted:big"), |_| Ok(Some("k".into()))).unwrap();
    assert_eq!(big.context_window, Some(32768));
    // Not in the table: unknown, never guessed.
    let other = resolve_model(&settings, None, |_| Ok(None)).unwrap();
    assert_eq!(other.context_window, None);
}

#[test]
fn llamacpp_specs_resolve_to_local_models() {
    let resolved = resolve_model(&settings(ENDPOINTS), Some("llamacpp:qwen3-8b-q4"), |_| {
        Ok(None)
    })
    .unwrap();
    assert!(resolved.local);
    assert_eq!(resolved.model, "qwen3-8b-q4");
    let vllm = resolve_model(&settings(ENDPOINTS), Some("vllm:Qwen3-8B"), |_| Ok(None)).unwrap();
    assert!(vllm.local);
}

#[test]
fn bad_specs_are_explained() {
    let settings = settings(ENDPOINTS);
    assert!(matches!(
        resolve_model(&settings, Some("nocolon"), |_| Ok(None)),
        Err(ModelError::BadSpec(_))
    ));
    assert!(matches!(
        resolve_model(&settings, Some("other:m"), |_| Ok(None)),
        Err(ModelError::UnknownEndpoint(_))
    ));
    assert!(matches!(
        resolve_model(&self::settings(""), None, |_| Ok(None)),
        Err(ModelError::NoDefault)
    ));
}

#[test]
fn an_anthropic_endpoint_prices_cache_writes_and_reads() {
    let settings = settings(
        r#"
        [endpoints.claude]
        base_url = "https://api.anthropic.com/v1"
        kind = "anthropic"
        pricing."claude-opus-5-6" = { input_usd_per_mtok = 4.0, output_usd_per_mtok = 20.0 }
        "#,
    );
    let pricing = resolve_model(&settings, Some("claude:claude-opus-5-6"), |_| Ok(None))
        .unwrap()
        .pricing
        .unwrap();
    assert_eq!(pricing.cache_write_usd_per_mtok, Some(5.0));
    assert!((pricing.cached_input_usd_per_mtok.unwrap() - 0.2).abs() < 1e-9);
}

#[test]
fn only_a_pool_spec_resolves_to_a_pool_worker() {
    let settings = settings(ENDPOINTS);
    let pooled = resolve_model(&settings, Some("pool/desk/qwen:7b"), |_| Ok(None)).unwrap();
    assert_eq!(
        (
            pooled.kind.as_str(),
            pooled.endpoint.base_url.as_str(),
            pooled.model.as_str()
        ),
        ("pool", "desk", "qwen:7b")
    );
    let local = resolve_model(&settings, Some("local:qwen"), |_| Ok(None)).unwrap();
    assert!(!local.kind.starts_with("pool"));
    assert!(resolve_model(&settings, Some("pool/desk"), |_| Ok(None)).is_err());
}
