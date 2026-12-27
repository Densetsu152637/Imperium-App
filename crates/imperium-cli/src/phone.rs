//! `imperium phone`: pair phones with this computer, list them, and revoke them.

use std::net::IpAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use imperium_phone_link::{
    NoiseOffer, PairAddress, PairTrust, PairUri, RelayOffer, SpkiPin, hex_key,
};
use imperium_protocol::methods::Method;
use imperium_protocol::methods::{
    ConfigDescribe, ConfigDescribeParams, PhoneDevices, PhoneDevicesParams, PhonePair,
    PhonePairParams, PhonePairResult, PhoneRevoke, PhoneRevokeParams, RemoteDisable, RemoteEnable,
    RemoteParams, RemoteStatus,
};
use qrcodegen::{QrCode, QrCodeEcc};

use crate::commands::phone::AwayCommand;
use crate::rpc::{block_on, connect};

/// The setting that holds the address phones are told when `--url` is not given.
const PUBLIC_URL: &str = "phone.public_url";
/// Said when a pairing grants `interact`.
const INTERACT_NOTICE: &str = "This pairing lets the phone drive agents: send them messages, answer \
    their questions, stop, resume and start sessions.";
/// The light border a scanner needs around a QR code, in modules.
const QUIET_ZONE: i32 = 4;

/// `imperium phone pair --qr`: what the user said about the address and the trust.
#[derive(Debug)]
pub struct QrRequest {
    pub url: Option<String>,
    /// `--trust system`: the phone checks the certificate with its platform's roots instead of
    /// pinning the listener's key.
    pub system_trust: bool,
}

pub fn pair(
    new_certificate: bool,
    qr: Option<QrRequest>,
    scopes: Vec<String>,
) -> anyhow::Result<()> {
    // An address the user typed is checked before anything is asked of the daemon.
    let typed = match &qr {
        Some(QrRequest {
            url: Some(url),
            system_trust,
        }) => Some(pair_address(url, *system_trust)?),
        _ => None,
    };
    block_on(async {
        let (mut client, _) = connect().await?;
        let address = match (&qr, typed) {
            (Some(request), None) => {
                let settings = client
                    .call::<ConfigDescribe>(ConfigDescribeParams {})
                    .await?;
                let public_url = settings
                    .entries
                    .iter()
                    .find(|entry| entry.key == PUBLIC_URL)
                    .and_then(|entry| entry.value.as_str())
                    .map(str::trim)
                    .filter(|url| !url.is_empty());
                match public_url {
                    Some(url) => Some(pair_address(url, request.system_trust).context(PUBLIC_URL)?),
                    None if request.system_trust => bail!(
                        "--trust system needs the https address of your *.ts.net proxy: give it \
                         with --url, or save it as {PUBLIC_URL}"
                    ),
                    None => None,
                }
            }
            (_, typed) => typed,
        };
        let mut params = serde_json::to_value(PhonePairParams {
            new_certificate: new_certificate.then_some(true),
            scopes: (!scopes.is_empty()).then_some(scopes.clone()),
        })?;
        // Asks the daemon for what a Noise pairing link needs (see its `phone.pair`).
        if qr.is_some() {
            params["noise"] = true.into();
        }
        let answer = client.call_value(PhonePair::NAME, params).await?;
        let key = |field: &str| answer.get(field).and_then(|v| v.as_str()).and_then(hex_key);
        let offer = key("noise_key")
            .zip(key("pair_secret"))
            .map(|(daemon_key, secret)| NoiseOffer { daemon_key, secret });
        let text = |field: &str| answer.get(field).and_then(|v| v.as_str());
        let relay = text("relay_addr")
            .zip(text("relay_host"))
            .zip(text("relay_ticket"))
            .and_then(|((addr, host), ticket)| RelayOffer::from_text(addr, host, ticket));
        let result: PhonePairResult = serde_json::from_value(answer)?;
        if new_certificate && result.fingerprint.is_some() {
            println!(
                "The phone listener has a new key and certificate: every phone paired before \
                 must pair again.\n"
            );
        }
        if scopes.iter().any(|scope| scope == "interact") {
            println!("{INTERACT_NOTICE}\n");
        }
        if let Some(request) = &qr {
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            print!(
                "{}",
                qr_text(&result, address, request.system_trust, offer, relay, now)?
            );
            return Ok(());
        }
        match (&result.url, &result.fingerprint) {
            (Some(url), Some(fingerprint)) => {
                println!(
                    "The phone listener at {url} serves HTTPS with a certificate this computer \
                     made (phone.allow_lan). The phone's browser warns that it is not trusted: \
                     open the certificate details, check that the SHA-256 fingerprint is\n\n    \
                     {fingerprint}\n\nand only then accept it. A different fingerprint means \
                     someone else is answering: do not enter the code."
                );
                if let Some(spki) = &result.spki_sha256 {
                    println!(
                        "\nThe phone app pins the certificate's key, whose SHA-256 (of its \
                         SubjectPublicKeyInfo) is\n\n    {spki}\n\nIt stays the same when the \
                         certificate is renewed, and changes only with --new-certificate or when \
                         the key file can no longer be read."
                    );
                }
                println!("\nThen enter this code:");
            }
            (Some(url), None) if on_this_computer(url) => println!(
                "The phone listener is at {url}, on this computer only. Reach it from the phone \
                 through an encrypting proxy, such as `tailscale serve --bg {}` (then open the \
                 https address it prints), and enter this code:",
                url.trim_end_matches('/')
            ),
            (Some(url), None) => {
                println!(
                    "Warning: the phone listener at {url} is not encrypted. Anyone on that \
                     network can read this pairing, the phone's token and what it is shown, and \
                     can then act as the phone."
                );
                println!("On the phone, open {url} and enter this code:");
            }
            (None, _) => println!(
                "The phone listener is off: phone.bind is unset, or it is not a loopback \
                 address and phone.allow_lan is not set (the daemon's log says which). Set \
                 phone.bind to an address such as 127.0.0.1:7681 and restart the daemon. Then \
                 enter this code:"
            ),
        }
        println!(
            "\n    {}\n\nIt works once and expires in {} minutes; a few wrong tries withdraw it.",
            result.pairing.code,
            result.pairing.expires_in_s / 60
        );
        Ok(())
    })
}

/// Reads an address for the pairing QR code: `wss://`, or `https://` as `tailscale serve` prints
/// it. With system trust only a `*.ts.net` host is accepted, since the phone would otherwise
/// trust any certificate its platform does. The text is not repeated in an error: it may hold
/// a password.
fn pair_address(url: &str, system_trust: bool) -> anyhow::Result<PairAddress> {
    let url = url.trim();
    let address = match url.strip_prefix("https://") {
        Some(rest) => PairAddress::parse(&format!("wss://{rest}")),
        None => PairAddress::parse(url),
    };
    let Ok(address) = address else {
        bail!(
            "not an address the phone app can use: write it as wss://<host> or \
             wss://<host>:<port>, with no other path. Addresses without TLS (ws, http) are \
             refused"
        );
    };
    if system_trust && !address.is_tailnet() {
        bail!(
            "--trust system is only for *.ts.net addresses, whose certificate `tailscale serve` \
             obtains. For any other address leave it out, so the phone pins this computer's key"
        );
    }
    Ok(address)
}

/// The phone listener's own address, for a QR code made without `--url` or a saved address.
fn listener_address(result: &PhonePairResult) -> anyhow::Result<PairAddress> {
    let Some(url) = &result.url else {
        bail!(
            "the phone listener is off: set phone.bind and restart the daemon, or give the \
             address with --url"
        );
    };
    if result.spki_sha256.is_none() {
        bail!(
            "the phone listener does not serve TLS, so the phone app cannot use it directly. \
             Behind `tailscale serve`, give its address with --url https://<name>.ts.net \
             --trust system; on your own network, set phone.allow_lan"
        );
    }
    let address = pair_address(url, false)?;
    let unreachable = address
        .host()
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified());
    if unreachable {
        bail!(
            "the phone listener's own address ({url}) is not one a phone can reach: give this \
             computer's address with --url, or save it as {PUBLIC_URL}"
        );
    }
    Ok(address)
}

/// What `imperium phone pair --qr` prints: the QR code, and the same details for entering by
/// hand. It holds the one-time code, so it goes to the user's terminal only.
fn qr_text(
    result: &PhonePairResult,
    address: Option<PairAddress>,
    system_trust: bool,
    offer: Option<NoiseOffer>,
    relay: Option<RelayOffer>,
    now: u64,
) -> anyhow::Result<String> {
    let address = match address {
        Some(address) => address,
        None => listener_address(result)?,
    };
    let (trust, key) = if system_trust {
        (
            PairTrust::System,
            "system trust (a publicly trusted certificate)".to_string(),
        )
    } else {
        let Some(spki) = &result.spki_sha256 else {
            bail!(
                "the phone listener does not serve TLS, so there is no key for the phone to pin. \
                 Behind `tailscale serve`, add --trust system; on your own network, set \
                 phone.allow_lan"
            );
        };
        let pin = SpkiPin::parse(spki).context("the daemon sent a key hash that is not valid")?;
        (PairTrust::Pinned(pin), pin.to_hex())
    };
    let code = &result.pairing.code;
    let url = address.url();
    let expires_at = now.saturating_add(result.pairing.expires_in_s);
    if let Some(offer) = offer {
        let mut link = PairUri::new_noise(address, trust, offer, expires_at)?;
        if let Some(relay) = relay {
            link = link.with_relay(relay);
        }
        let link = link.to_uri();
        let qr = terminal_qr(&link)?;
        let minutes = result.pairing.expires_in_s / 60;
        return Ok(format!(
            "Scan this with the Imperium phone app:\n\n{qr}\nOr paste this link into it:\n\n    \
             {link}\n\nThe link works once and expires in {minutes} minutes; a few failed tries \
             withdraw it.\n"
        ));
    }
    let link = PairUri::new(address, trust, code, expires_at)?.to_uri();
    let qr = terminal_qr(&link)?;
    let minutes = result.pairing.expires_in_s / 60;
    Ok(format!(
        "Scan this with the Imperium phone app:\n\n{qr}\nOr enter it by hand:\n\n    \
         address  {url}\n    key      {key}\n    code     {code}\n\nOr paste this link:\n\n    \
         {link}\n\nThe code works once and expires in {minutes} minutes; a few wrong tries \
         withdraw it.\n"
    ))
}

/// `text` as a QR code of half-block characters, two modules to a line. Light modules are the
/// drawn ones, which reads as dark on light on the usual dark terminal; phones also read the
/// inverse that a light terminal shows.
fn terminal_qr(text: &str) -> anyhow::Result<String> {
    let code = QrCode::encode_text(text, QrCodeEcc::Low)
        .context("the pairing link does not fit in a QR code")?;
    let end = code.size() + QUIET_ZONE;
    Ok((-QUIET_ZONE..end)
        .step_by(2)
        .map(|y| {
            let row: String = (-QUIET_ZONE..end)
                // Outside the code `get_module` answers light, which draws the quiet zone.
                .map(
                    |x| match (code.get_module(x, y), code.get_module(x, y + 1)) {
                        (false, false) => '█',
                        (false, true) => '▀',
                        (true, false) => '▄',
                        (true, true) => ' ',
                    },
                )
                .collect();
            row + "\n"
        })
        .collect())
}

/// The address in the phone app's `http://<address>/` URL.
fn address(url: &str) -> Option<std::net::SocketAddr> {
    url.trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .parse()
        .ok()
}

/// Whether the phone app's URL is on a loopback address.
fn on_this_computer(url: &str) -> bool {
    address(url).is_some_and(|address| address.ip().is_loopback())
}

pub(crate) fn away(command: AwayCommand) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let status = match command {
            AwayCommand::On => client.call::<RemoteEnable>(RemoteParams {}).await?,
            AwayCommand::Off => client.call::<RemoteDisable>(RemoteParams {}).await?,
            AwayCommand::Status => client.call::<RemoteStatus>(RemoteParams {}).await?,
        };
        if status.on {
            println!(
                "Remote access is on, through {}.",
                status.relay.as_deref().unwrap_or("the relay")
            );
        } else {
            println!("Remote access is off.");
        }
        Ok(())
    })
}

pub fn devices() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let devices = client
            .call::<PhoneDevices>(PhoneDevicesParams {})
            .await?
            .devices;
        if devices.is_empty() {
            println!("No phones are paired.");
        }
        for device in devices {
            println!(
                "{}  {}  ({}; paired {})",
                device.id,
                device.name,
                device.scopes.join(", "),
                device.paired_at
            );
        }
        Ok(())
    })
}

pub fn revoke(id: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let result = client
            .call::<PhoneRevoke>(PhoneRevokeParams { id: id.clone() })
            .await?;
        if !result.found {
            bail!("no paired phone {id}");
        }
        println!("unpaired {id}");
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use imperium_protocol::methods::PairingCode;

    use super::*;
    use crate::cli::Cli;

    const CODE: &str = "40718253";
    const NOW: u64 = 1_800_000_000;

    fn answer(url: Option<&str>, tls: bool) -> PhonePairResult {
        PhonePairResult {
            pairing: PairingCode {
                code: CODE.into(),
                expires_in_s: 120,
            },
            url: url.map(str::to_string),
            fingerprint: tls.then(|| "AB:CD".to_string()),
            spki_sha256: tls.then(|| "0123456789abcdef".repeat(4)),
        }
    }

    /// `imperium phone pair --qr --url wss://example.ts.net` with a fixed code and time.
    const SNAPSHOT: &str = "\
Scan this with the Imperium phone app:

█████████████████████████████████████████████████
█████████████████████████████████████████████████
████ ▄▄▄▄▄ █▀▄█▄ ██▀ █▀▄█▄█▄ ▀▄▀ ▄▀▄ █ ▄▄▄▄▄ ████
████ █   █ █▀▄ ▄ ▀█▀▀▀▀▄▀▄ █▀▀█▄ ▀ ▀ █ █   █ ████
████ █▄▄▄█ █▀ ▄▀██ ▀█▀▀▄▀█▀▄▀█▄▀▀▀█▄▀█ █▄▄▄█ ████
████▄▄▄▄▄▄▄█▄█▄▀ █▄▀▄█▄▀ ▀ ▀ █▄▀▄█▄▀ █▄▄▄▄▄▄▄████
████    ▄█▄▄▄█▀▄▀▄▄█▀ ▄▀▄▀ ▀█▄▄▄▀ █▀▄ ▀ ▀▄█▄▀████
██████▀ ▀▄▄█▄█▀ ▀██▄██ █▄ ▄██▄▀ ▄█▄█  ██ ▀█ █████
████▄▄▀  ▄▄ ▄█ █▄▄▀▄▄▄▄▀▄▀▄▀▄ ▀▄▄▄▀▀▄▄▀▄▀█ ▄ ████
████ ██▀▀█▄▄▄▄▀ ▄█  ▄█▀██▀██▀█▄ █▄▄▀▀▄█▀▀ ███████
████  █ ▀ ▄▄█▄▀ ▀▄▄▄▀▄▄▀▄▀ ▀▄▄▄▄▀▄█▀ ▀▀ ▀▀▄█ ████
████ ▀▀█  ▄ █▀▀█▄██ ▄▄ ██  ▀▄█▄ ██▄▀ ▄█ ▄ █▄▀████
████▄█ ▀▀█▄▄▀█▄█ ▄▀▄▄▄▄▀▄▀▄ ▄▄▀█▄▄▀ ▄▄▀▀▀▄▄▀▀████
████▀▄ █ █▄██▄ █ ▄▄  ███▀ ██▀█ ▄▀▄▄█ ▄▄   ███████
█████▀▀ ▀█▄█▄▄▀▀▀▄▀█▀▄▄▀▄▀▄ ▄▄█▄ ▄▄▀▄█▀█▀█▄▄ ████
████ ▀▀▄▄█▄ █▄▀▀▀██ ▄███ ▀▄▀▄█   ▄ █▄ ▀ ▄▀▄ ▀████
████▀ ██ ▀▄██ ▄▀▀▄▀█▄▄▄ ▄▀█ ▀ ▀▄▀ ▀▀▄▄▀▀▀█▄▀▀████
████ █ █▄ ▄▀▀▄▄▀ ██  ▄▀█ ▀▀█ ▄▄  ▄ █▀ ▀▀ ▀▄██████
████▄██▄▄█▄▄ ▀█▀▀▄▀▄▄▄▄ ▄▀█  ▄ ▄▀▄ ▀ ▄▄▄ █ █▀████
████ ▄▄▄▄▄ █▄▀█▀ ██ █▄▄▀▄▀▄▀▀▄▄▄ ▄▄▄ █▄█  █▄█████
████ █   █ █ █ ▀▀▄▀█▀▄  ▄▀▄▀▀▄▀█▀ ▀█  ▄▄▄▄▄▀█████
████ █▄▄▄█ █  ▀█▀█▀▄▀▄█▀▄▀▄▀██▄ ▀▄█▀ ▀▄   ▄ ▄████
████▄▄▄▄▄▄▄█▄▄███▄█▄▄▄▄███▄██▄▄▄█▄▄███▄▄▄█▄██████
█████████████████████████████████████████████████
█████████████████████████████████████████████████

Or enter it by hand:

    address  wss://example.ts.net/rpc
    key      0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
    code     40718253

Or paste this link:

    imperium-pair:1?u=wss://example.ts.net/rpc&k=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef&c=40718253&e=1800000120

The code works once and expires in 2 minutes; a few wrong tries withdraw it.
";

    #[test]
    fn the_qr_output_is_the_snapshot() {
        let args = [
            "imperium",
            "phone",
            "pair",
            "--qr",
            "--url",
            "wss://example.ts.net",
        ];
        assert!(Cli::try_parse_from(args).is_ok());
        let address = pair_address("wss://example.ts.net", false).unwrap();
        let text = qr_text(&answer(None, true), Some(address), false, None, None, NOW).unwrap();
        assert_eq!(text, SNAPSHOT, "\n{text}");
    }

    #[test]
    fn system_trust_is_marked_and_needs_no_listener_key() {
        let address = pair_address("https://pc.tail1234.ts.net/", true).unwrap();
        let listener = answer(Some("http://127.0.0.1:7681/"), false);
        let text = qr_text(&listener, Some(address.clone()), true, None, None, NOW).unwrap();
        let link = format!(
            "imperium-pair:1?u=wss://pc.tail1234.ts.net/rpc&t=system&c={CODE}&e={}",
            NOW + 120
        );
        assert!(text.contains(&link), "{text}");
        assert_eq!(
            PairUri::parse(&link, NOW).unwrap().trust(),
            PairTrust::System
        );
        // Without the flag nothing falls back to system trust.
        let refused = qr_text(&listener, Some(address), false, None, None, NOW).unwrap_err();
        assert!(refused.to_string().contains("--trust system"), "{refused}");
    }

    /// Refused before the daemon is asked for a code: this test has no daemon.
    #[test]
    fn system_trust_is_refused_for_another_host() {
        for url in [
            "wss://example.com",
            "https://192.168.1.5:9443/",
            "wss://localhost",
            "wss://ts.net",
            "wss://evil-ts.net",
        ] {
            let request = QrRequest {
                url: Some(url.into()),
                system_trust: true,
            };
            let refused = pair(false, Some(request)).unwrap_err().to_string();
            assert!(refused.contains("only for *.ts.net"), "{url}: {refused}");
        }
    }

    #[test]
    fn an_address_without_tls_or_with_a_password_is_refused_and_not_repeated() {
        for url in [
            "ws://pc.tail1234.ts.net",
            "http://pc.tail1234.ts.net",
            "wss://me:hunter2@pc.tail1234.ts.net",
            "pc.tail1234.ts.net",
        ] {
            let refused = pair_address(url, false).unwrap_err().to_string();
            assert!(!refused.contains("hunter2"), "{refused}");
            assert!(refused.contains("wss://<host>"), "{refused}");
        }
    }

    #[test]
    fn the_listeners_own_address_is_used_only_when_a_phone_can_reach_it() {
        let text = qr_text(
            &answer(Some("https://192.168.1.5:9443/"), true),
            None,
            false,
            None,
            None,
            NOW,
        )
        .unwrap();
        assert!(text.contains("wss://192.168.1.5:9443/rpc"), "{text}");
        for (url, tls, why) in [
            (None, true, "is off"),
            (Some("http://127.0.0.1:7681/"), false, "does not serve TLS"),
            (Some("https://127.0.0.1:9443/"), true, "can reach"),
            (Some("https://0.0.0.0:9443/"), true, "can reach"),
            (Some("https://[::]:9443/"), true, "can reach"),
        ] {
            let refused = qr_text(&answer(url, tls), None, false, None, None, NOW)
                .unwrap_err()
                .to_string();
            assert!(refused.contains(why), "{url:?}: {refused}");
        }
    }

    #[test]
    fn the_address_and_the_trust_are_only_for_the_qr_code() {
        for args in [
            &["--url", "wss://example.ts.net"][..],
            &["--trust", "system"],
            &["--qr", "--trust", "pinned"],
        ] {
            let line = ["imperium", "phone", "pair"].iter().chain(args);
            assert!(Cli::try_parse_from(line).is_err(), "{args:?}");
        }
    }
}
