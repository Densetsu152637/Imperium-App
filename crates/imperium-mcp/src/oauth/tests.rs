use super::*;
use imperium_api::time::unix_secs;
use reqwest::Url;

#[test]
fn the_code_challenge_matches_the_rfc_7636_example() {
    assert_eq!(
        code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    let a = random_token().unwrap();
    let b = random_token().unwrap();
    assert_ne!(a, b);
    assert!(a.len() >= 43, "{a}");
}

#[test]
fn challenges_are_read() {
    let challenge = parse_challenge(
        r#"Bearer realm="mcp", resource_metadata="https://a.example/.well-known/oauth-protected-resource/mcp", scope="read write", error=invalid_token"#,
    );
    assert_eq!(
        challenge.resource_metadata.as_deref(),
        Some("https://a.example/.well-known/oauth-protected-resource/mcp")
    );
    assert_eq!(challenge.scope.as_deref(), Some("read write"));
    assert_eq!(challenge.error.as_deref(), Some("invalid_token"));
    assert_eq!(parse_challenge("Bearer"), Challenge::default());
}

#[test]
fn resources_are_canonical_and_urls_checked() {
    let url = Url::parse("https://Example.com/mcp#frag").unwrap();
    assert_eq!(canonical(&url), "https://example.com/mcp");
    let bare = Url::parse("https://example.com").unwrap();
    assert_eq!(canonical(&bare), "https://example.com");
    assert!(secure_url("https://example.com/x", "u", true).is_ok());
    assert!(secure_url("http://127.0.0.1:9/x", "u", false).is_ok());
    assert!(secure_url("http://example.com/x", "u", false).is_err());
    assert!(secure_url("https://user:pw@example.com/x", "u", true).is_err());
    // A public server may not name loopback, private or link-local addresses, nor use http.
    assert!(secure_url("http://127.0.0.1:9/x", "u", true).is_err());
    for local in [
        "https://127.0.0.1/x",
        "https://localhost/x",
        "https://10.1.2.3/x",
        "https://192.168.0.9/x",
        "https://169.254.169.254/x",
        "https://[::1]/x",
        "https://[fe80::1]/x",
        "https://[fd00::1]/x",
        "https://[::ffff:7f00:1]/x",
        "https://[::ffff:10.0.0.1]/x",
        "https://0.1.2.3/x",
        "https://100.64.0.1/x",
    ] {
        assert!(secure_url(local, "u", true).is_err(), "{local}");
        assert!(secure_url(local, "u", false).is_ok(), "{local}");
    }
    assert!(secure_url("https://93.184.216.34/x", "u", true).is_ok());
    assert!(path_covers("/mcp", "/mcp") && path_covers("/mcp/", "/mcp/x") && path_covers("", "/a"));
    assert!(!path_covers("/mcp", "/mcpx") && !path_covers("/mcp", "/other"));
    assert!(expiry(u64::MAX) + 1 >= unix_secs() + MAX_LIFETIME_SECS);
    assert_eq!(
        well_known(&url, "oauth-protected-resource"),
        [
            "https://example.com/.well-known/oauth-protected-resource/mcp",
            "https://example.com/.well-known/oauth-protected-resource"
        ]
    );
}

#[test]
fn callbacks_are_checked_for_host_path_state_and_errors() {
    let head = |target: &str, host: &str| format!("GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n");
    let good = head("/callback?code=abc&state=s1", "127.0.0.1:5000");
    assert!(matches!(check_callback(&good, 5000, "s1"), Callback::Code(code) if code == "abc"));
    let wrong_state = head("/callback?code=abc&state=zzz", "127.0.0.1:5000");
    assert!(matches!(
        check_callback(&wrong_state, 5000, "s1"),
        Callback::Stray
    ));
    let no_state = head("/callback?code=abc", "127.0.0.1:5000");
    assert!(matches!(
        check_callback(&no_state, 5000, "s1"),
        Callback::Stray
    ));
    let denied = head("/callback?error=access_denied&state=s1", "127.0.0.1:5000");
    assert!(matches!(
        check_callback(&denied, 5000, "s1"),
        Callback::Refuse(_)
    ));
    let other_path = head("/other?code=abc&state=s1", "127.0.0.1:5000");
    assert!(matches!(
        check_callback(&other_path, 5000, "s1"),
        Callback::Ignore
    ));
    let rebinding = head("/callback?code=abc&state=s1", "evil.example:5000");
    assert!(matches!(
        check_callback(&rebinding, 5000, "s1"),
        Callback::Ignore
    ));
    let userinfo = head("@evil.example/callback?code=abc&state=s1", "127.0.0.1:5000");
    assert!(matches!(
        check_callback(&userinfo, 5000, "s1"),
        Callback::Ignore
    ));
}

#[test]
fn form_bodies_are_encoded() {
    assert_eq!(
        form_body(&[("a", "b c"), ("d", "e&f=g")]),
        "a=b+c&d=e%26f%3Dg"
    );
    assert!(same_secret("abc", "abc"));
    assert!(!same_secret("abc", "abd"));
    assert!(!same_secret("abc", "ab"));
}

#[test]
fn a_servers_scope_text_is_plain_and_cut_at_500_characters() {
    assert_eq!(
        shown_scope("repo\u{7}:read\n\u{1b}[31m gist"),
        "repo:read [31m gist"
    );
    let long = "scope ".repeat(200);
    let shown = shown_scope(&long);
    assert!(shown.len() <= 500 && shown.ends_with("scope"), "{shown}");
    assert_eq!(shown_scope(&"x".repeat(900)).len(), 500);
}

#[test]
fn a_token_message_that_repeats_the_client_secret_is_left_out() {
    let secret = Some("abcdefghijklmnop");
    for message in ["bad abcdefghijklmnop", "bad abcdefgh"] {
        assert!(!without_secret(message.into(), secret).contains("abcdefgh"));
    }
    assert_eq!(
        without_secret("invalid_client".into(), secret),
        "invalid_client"
    );
    assert_eq!(
        without_secret("invalid_client".into(), None),
        "invalid_client"
    );
}
