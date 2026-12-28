//! The version 1 pairing URI: what it round-trips, what it normalises and everything it refuses.
//! It sets the phone's trust anchor, so each refusal is its own case.

use imperium_phone_link::{
    PairAddress, PairTransport, PairTrust, PairUri, PairUriError, RelayOffer, SpkiPin,
};

const NOW: u64 = 1_800_000_000;
const CODE: &str = "40718253";

fn pin() -> String {
    "0123456789abcdef".repeat(4)
}

fn pinned(url: &str, key: &str) -> String {
    format!("imperium-pair:1?u={url}&k={key}&c={CODE}&e={}", NOW + 120)
}

fn system(url: &str) -> String {
    format!("imperium-pair:1?u={url}&t=system&c={CODE}&e={}", NOW + 120)
}

fn refusal(text: &str) -> PairUriError {
    PairUri::parse(text, NOW).expect_err(text)
}

#[test]
fn a_pinned_uri_round_trips() {
    let text = pinned("wss://192.168.1.5:9443/rpc", &pin());
    let uri = PairUri::parse(&format!(" {text}\n"), NOW).unwrap();
    assert_eq!(uri.to_uri(), text);
    assert_eq!(uri.address().host(), "192.168.1.5");
    assert_eq!(
        uri.trust(),
        PairTrust::Pinned(SpkiPin::parse(&pin()).unwrap())
    );
    assert_eq!(uri.code(), CODE);
    assert!(matches!(uri.transport(), Ok(PairTransport::Pinned(_))));

    let built = PairUri::new(
        PairAddress::parse("wss://192.168.1.5:9443").unwrap(),
        uri.trust(),
        CODE,
        NOW + 120,
    )
    .unwrap();
    assert_eq!(built, uri);
}

#[test]
fn a_system_uri_for_a_tailnet_name_round_trips_to_system_tls() {
    let text = system("wss://pc.tail1234.ts.net/rpc");
    let uri = PairUri::parse(&text, NOW).unwrap();
    assert_eq!(uri.to_uri(), text);
    assert_eq!(uri.trust(), PairTrust::System);
    assert!(matches!(uri.transport(), Ok(PairTransport::System(_))));
}

#[test]
fn separators_upper_case_and_address_spelling_are_normalised() {
    let expected = PairUri::parse(&pinned("wss://pc.example/rpc", &pin()), NOW).unwrap();
    let upper = pin().to_uppercase();
    let bytes: Vec<&str> = (0..32).map(|at| &upper[at * 2..at * 2 + 2]).collect();
    for key in [
        upper.clone(),
        bytes.join(":"),
        bytes.join("-"),
        bytes.join(" "),
    ] {
        for url in [
            "wss://pc.example/rpc",
            "wss://pc.example",
            "wss://pc.example/",
            "WSS://PC.Example:443/rpc",
        ] {
            let uri = PairUri::parse(&pinned(url, &key), NOW).unwrap();
            assert_eq!(uri, expected, "{url} {key}");
            assert_eq!(uri.to_uri(), expected.to_uri());
        }
    }
    let v6 = PairUri::parse(&pinned("wss://[FD00:0::1]:9443", &pin()), NOW).unwrap();
    assert_eq!(v6.address().url(), "wss://[fd00::1]:9443/rpc");
    assert!(v6.transport().is_ok());
}

#[test]
fn other_versions_and_other_text_are_refused() {
    let query = pinned("wss://pc.example/rpc", &pin());
    let query = query.strip_prefix("imperium-pair:1").unwrap();
    for version in [
        "", "0", "4", "10", "v1", "v2", "v3", "01", "02", "03", "1.0", "2.0", "3.0",
    ] {
        assert_eq!(
            refusal(&format!("imperium-pair:{version}{query}")),
            PairUriError::UnknownVersion,
            "{version}"
        );
    }
    // Version 2 is the Noise form and version 3 its relay-only one: neither takes version 1's code.
    for version in ["2", "3"] {
        assert_eq!(
            refusal(&format!("imperium-pair:{version}{query}")),
            PairUriError::UnknownParameter,
            "{version}"
        );
    }
    for text in ["", "imperium-pair:1", "https://example.com/?u=1", "u=1"] {
        assert_eq!(refusal(text), PairUriError::NotAPairUri, "{text}");
    }
    // The older pinned form and this one are never read as each other.
    let older = format!(
        "imperium-pair:v1?host=pc&port=9443&code={CODE}&spki={}",
        pin()
    );
    assert_eq!(refusal(&older), PairUriError::UnknownVersion);
}

#[test]
fn a_malformed_key_is_refused() {
    let hex = pin();
    for key in [
        String::new(),
        hex[..62].to_string(),
        format!("{hex}00"),
        format!("{}zz", &hex[..62]),
        format!("{}%3A{}", &hex[..32], &hex[32..]),
        "é".repeat(32),
    ] {
        assert_eq!(
            refusal(&pinned("wss://pc.example/rpc", &key)),
            PairUriError::Invalid("key"),
            "{key}"
        );
    }
}

#[test]
fn an_expired_uri_and_a_malformed_expiry_are_refused() {
    let at = |expiry: &str| {
        format!(
            "imperium-pair:1?u=wss://pc.example/rpc&k={}&c={CODE}&e={expiry}",
            pin()
        )
    };
    assert!(PairUri::parse(&at(&(NOW + 1).to_string()), NOW).is_ok());
    for expiry in [NOW, NOW - 1, 0] {
        assert_eq!(
            refusal(&at(&expiry.to_string())),
            PairUriError::Expired,
            "{expiry}"
        );
    }
    for expiry in ["", "+1800000120", "-1", "18e8", "99999999999999999999"] {
        assert_eq!(
            refusal(&at(expiry)),
            PairUriError::Invalid("expiry"),
            "{expiry}"
        );
    }
}

#[test]
fn over_long_fields_are_refused() {
    let with = |url: &str, key: &str, code: &str, expiry: &str| {
        format!("imperium-pair:1?u={url}&k={key}&c={code}&e={expiry}")
    };
    let (url, key, expiry) = ("wss://pc.example/rpc", pin(), (NOW + 120).to_string());
    let long_host = format!("wss://{}/rpc", "a.".repeat(200) + "example");
    for (text, field) in [
        (with(&long_host, &key, CODE, &expiry), "address"),
        (with(url, &key.repeat(3), CODE, &expiry), "key"),
        (with(url, &key, &"7".repeat(65), &expiry), "code"),
        (with(url, &key, CODE, &"1".repeat(21)), "expiry"),
        (
            format!(
                "imperium-pair:1?u={url}&t={}&c={CODE}&e={expiry}",
                "s".repeat(17)
            ),
            "trust marker",
        ),
        (with(url, &key, &"7".repeat(2000), &expiry), "text"),
    ] {
        assert_eq!(refusal(&text), PairUriError::TooLong(field));
    }
}

#[test]
fn a_uri_without_a_trust_or_with_two_is_refused() {
    let tail = format!("c={CODE}&e={}", NOW + 120);
    for url in ["wss://pc.tail1234.ts.net/rpc", "wss://192.168.1.5:9443/rpc"] {
        assert_eq!(
            refusal(&format!("imperium-pair:1?u={url}&{tail}")),
            PairUriError::NoTrust
        );
        for both in [
            format!("k={}&t=system", pin()),
            format!("t=system&k={}", pin()),
            "t=system&k=".to_string(),
            format!("k={}&t=", pin()),
        ] {
            assert_eq!(
                refusal(&format!("imperium-pair:1?u={url}&{both}&{tail}")),
                PairUriError::TwoTrusts,
                "{both}"
            );
        }
        for marker in ["", "System", "SYSTEM", "pinned", "none", "system "] {
            assert_eq!(
                refusal(&format!("imperium-pair:1?u={url}&t={marker}&{tail}")),
                PairUriError::Invalid("trust marker"),
                "{marker:?}"
            );
        }
    }
}

#[test]
fn system_trust_is_refused_for_every_host_outside_the_tailnet() {
    for host in [
        "127.0.0.1",
        "192.168.1.5:9443",
        "100.64.0.1",
        "[fd7a:115c:a1e0::1]",
        "localhost",
        "example.com",
        "ts.net",
        "evil-ts.net",
        "pc.ts.net.example.com",
        "pc.ts.net.evil",
    ] {
        assert_eq!(
            refusal(&system(&format!("wss://{host}/rpc"))),
            PairUriError::SystemTrustHost,
            "{host}"
        );
        assert_eq!(
            PairUri::new(
                PairAddress::parse(&format!("wss://{host}")).unwrap(),
                PairTrust::System,
                CODE,
                NOW + 120
            ),
            Err(PairUriError::SystemTrustHost),
            "{host}"
        );
    }
}

#[test]
fn an_address_that_could_be_read_two_ways_is_refused() {
    for url in [
        "",
        "pc.ts.net",
        "ws://pc.ts.net/rpc",
        "https://pc.ts.net/rpc",
        "wss://",
        "wss:///rpc",
        "wss://pc.ts.net@example.com/rpc",
        "wss://example.com#.ts.net",
        "wss://example.com?x.ts.net",
        "wss://example.com\\.ts.net",
        "wss://example.com%2f.ts.net",
        "wss://example.com/.ts.net",
        "wss://.ts.net/rpc",
        "wss://pc..ts.net/rpc",
        "wss://pc.ts.net./rpc",
        "wss://pc.ts.net:0/rpc",
        "wss://pc.ts.net:/rpc",
        "wss://pc.ts.net:+443/rpc",
        "wss://pc.ts.net:65536/rpc",
        "wss://pc.ts.net/rpc/",
        "wss://pc.ts.net/other",
        "wss://127.1/rpc",
        "wss://[::1/rpc",
        "wss://[::1]9443/rpc",
        "wss://[pc.ts.net]/rpc",
        "wss://p\u{441}.ts.net/rpc",
    ] {
        assert_eq!(
            refusal(&system(url)),
            PairUriError::Invalid("address"),
            "{url}"
        );
    }
}

#[test]
fn missing_repeated_and_unknown_parameters_are_refused() {
    let good = pinned("wss://pc.example/rpc", &pin());
    for (parameter, name) in [("u=", "address"), ("c=", "code"), ("e=", "expiry")] {
        let (head, query) = good.split_once('?').unwrap();
        let kept: Vec<&str> = query
            .split('&')
            .filter(|pair| !pair.starts_with(parameter))
            .collect();
        assert_eq!(
            refusal(&format!("{head}?{}", kept.join("&"))),
            PairUriError::Missing(name)
        );
    }
    for (extra, name) in [
        ("u=wss://evil.example/rpc".to_string(), "address"),
        (format!("k={}", pin()), "key"),
        ("c=1".to_string(), "code"),
        ("e=1".to_string(), "expiry"),
    ] {
        assert_eq!(
            refusal(&format!("{good}&{extra}")),
            PairUriError::Repeated(name)
        );
    }
    for extra in ["", "x=1", "K=1", "trust"] {
        assert_eq!(
            refusal(&format!("{good}&{extra}")),
            PairUriError::UnknownParameter,
            "{extra:?}"
        );
    }
    for code in ["", "1234%2056", "12 34"] {
        assert_eq!(
            refusal(&good.replace(CODE, code)),
            PairUriError::Invalid("code"),
            "{code:?}"
        );
    }
}

/// What reaches a log is a `Debug` or an error's text: neither holds the one-time code.
#[test]
fn debug_and_errors_never_hold_the_code() {
    let text = pinned("wss://pc.example/rpc", &pin());
    let uri = PairUri::parse(&text, NOW).unwrap();
    assert!(!format!("{uri:?}").contains(CODE));
    for bad in [
        format!("{text}&c={CODE}"),
        format!("{text}&{CODE}=1"),
        text.replace(CODE, &format!("{CODE}!")),
        text.replace("&e=", &format!("&e={CODE}x")),
    ] {
        let error = refusal(&bad);
        assert!(!format!("{error} {error:?}").contains(CODE), "{error}");
    }
    let expired = PairUri::parse(&text, NOW + 120).unwrap_err();
    assert!(!format!("{expired} {expired:?}").contains(CODE));
}

#[test]
fn a_noise_link_carries_the_relay_whole_or_not_at_all() {
    use imperium_remote_proto::keys::RelaySigningKey;
    use imperium_remote_proto::ticket::Ticket;

    let daemon = RelaySigningKey::generate();
    let ticket = Ticket::bound(&daemon, RelaySigningKey::generate().public(), NOW + 60).encode();
    let ticket: String = ticket.iter().map(|byte| format!("{byte:02x}")).collect();
    let offer = RelayOffer::from_text(&"ab".repeat(16), "relay.example", &ticket).unwrap();
    let key = "cd".repeat(32);
    let plain = format!(
        "imperium-pair:2?u=wss://pc.tail.ts.net/noise&t=system&n={key}&s={key}&e={}",
        NOW + 60
    );
    let link = PairUri::parse(&plain, NOW)
        .unwrap()
        .with_relay(offer.clone());
    let again = PairUri::parse(&link.to_uri(), NOW).unwrap();
    assert_eq!(again.relay(), Some(&offer));
    let part = format!("{plain}&h=relay.example");
    assert!(PairUri::parse(&part, NOW).is_err());
}
