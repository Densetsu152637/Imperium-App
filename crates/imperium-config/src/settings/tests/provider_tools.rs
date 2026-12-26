use super::super::*;

fn endpoint(keys: &str) -> EndpointSettings {
    toml::from_str(&format!("base_url = \"https://x\"\n{keys}")).unwrap()
}

fn row(id: &str, spec: &str, keys: &str) -> CatalogEntry {
    toml::from_str(&format!(
        "id = \"{id}\"\nspec = \"{spec}\"\nlocation = \"cloud\"\ntier = \"standard\"\n{keys}"
    ))
    .unwrap()
}

/// Only what the user wrote rules a provider's own tools out: a model's row before its endpoint,
/// and silence is not a no.
#[test]
fn only_the_users_word_rules_out_a_providers_own_tools() {
    let endpoints = BTreeMap::from([
        ("said".to_owned(), endpoint("provider_tools = false")),
        ("silent".to_owned(), endpoint("")),
        ("has".to_owned(), endpoint("provider_tools = true")),
    ]);
    let catalog = [
        row("a", "said:searches", "provider_tools = true"),
        row("b", "silent:plain", "provider_tools = false"),
        row("c", "silent:unsaid", ""),
        row("d", "silent:twice", "provider_tools = false"),
        row("e", "silent:twice", "provider_tools = true"),
    ];
    let said = ProviderTools::of(&catalog, &endpoints);
    for spec in ["said:m", "silent:plain"] {
        assert!(said.ruled_out(spec), "{spec}");
    }
    for spec in [
        "said:searches",
        "silent:m",
        "silent:unsaid",
        "silent:twice",
        "has:m",
        "nowhere:m",
        "said",
    ] {
        assert!(!said.ruled_out(spec), "{spec}");
    }
}
