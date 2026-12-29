//! Interactive preparation of a single-use local session permission envelope.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::path::Path;

use anyhow::{Context, bail, ensure};
use imperium_cli::client::{Client, ClientError, read_endpoint};
use imperium_config::Paths;
use imperium_protocol::methods::{
    Peer, PermissionEnvelope, SessionPrepareEnvelope, SessionPrepareEnvelopeParams,
};

use crate::cli::BUILD_VERSION;
use crate::rpc::{REMOTE, block_on};

const MAX_ENVELOPE_BYTES: u64 = 64 * 1024;
const APPROVAL_WORD: &str = "approve";
const MAX_CONFIRMATION_BYTES: u64 = APPROVAL_WORD.len() as u64 + 2;

/// Reviews and prepares one operator-approved envelope on the local daemon.
pub(crate) fn run(project_dir: &Path, file: &Path) -> anyhow::Result<()> {
    let stdin = io::stdin();
    let stderr = io::stderr();
    require_interactive(stdin.is_terminal(), stderr.is_terminal())?;
    ensure!(
        REMOTE.get().and_then(Option::as_ref).is_none(),
        "permission envelopes can only be prepared on the local daemon"
    );
    ensure!(
        std::env::var_os(imperium_api::SPAWNED_MARK).is_none(),
        "prepare the permission envelope from your own terminal"
    );

    let project_dir = canonical_project_dir(project_dir)?;
    let now_ms = imperium_api::time::unix_ms();
    let permission_envelope = parse_envelope(open_envelope(file)?, now_ms)?;
    let lifetime = remaining_lifetime(permission_envelope.expires_at_ms, now_ms);
    let params = SessionPrepareEnvelopeParams {
        project_dir,
        permission_envelope,
    };
    let review = escaped_review(&params)?;
    let mut prompt = stderr.lock();
    writeln!(prompt, "Review this permission envelope:\n{review}")?;
    writeln!(prompt, "It expires in {lifetime}.")?;
    writeln!(
        prompt,
        "Type {APPROVAL_WORD} and press Enter to approve. Press Enter alone to decline."
    )?;
    prompt.flush()?;

    ensure!(confirmed(stdin.lock())?, "permission envelope declined");
    drop(prompt);
    ensure!(
        canonical_project_dir(Path::new(&params.project_dir))? == params.project_dir,
        "the project directory changed during approval"
    );

    let approval_id = block_on(request_approval(params))?;
    writeln!(io::stdout().lock(), "{approval_id}")?;
    Ok(())
}

fn require_interactive(input_terminal: bool, review_terminal: bool) -> anyhow::Result<()> {
    ensure!(
        input_terminal && review_terminal,
        "permission envelope approval requires an interactive terminal for input and review"
    );
    Ok(())
}

fn canonical_project_dir(path: &Path) -> anyhow::Result<String> {
    ensure!(
        path.is_absolute(),
        "--project-dir requires an absolute path"
    );
    let canonical = path
        .canonicalize()
        .map_err(|_| anyhow::anyhow!("could not resolve --project-dir"))?;
    ensure!(canonical.is_dir(), "--project-dir requires a directory");
    canonical
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("--project-dir must be valid UTF-8"))
}

fn open_envelope(path: &Path) -> anyhow::Result<File> {
    let regular_file = fs::metadata(path).is_ok_and(|metadata| metadata.is_file());
    ensure!(regular_file, "--file requires a readable regular file");
    let file = File::open(path).context("could not open the permission envelope file")?;
    ensure!(file.metadata()?.is_file(), "--file requires a regular file");
    Ok(file)
}

fn parse_envelope(reader: impl Read, now_ms: u64) -> anyhow::Result<PermissionEnvelope> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_ENVELOPE_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("could not read the permission envelope file")?;
    ensure!(
        bytes.len() as u64 <= MAX_ENVELOPE_BYTES,
        "the permission envelope file exceeds {MAX_ENVELOPE_BYTES} bytes"
    );
    let invalid_file = "--file must contain one valid permission envelope JSON object";
    ensure!(
        bytes
            .iter()
            .copied()
            .find(|byte| !byte.is_ascii_whitespace())
            == Some(b'{'),
        "{invalid_file}"
    );
    let envelope: PermissionEnvelope =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("{invalid_file}"))?;
    envelope.validate(now_ms).map_err(anyhow::Error::msg)?;
    Ok(envelope)
}

/// The time left before the grant lapses, rounded down to whole seconds.
fn remaining_lifetime(expires_at_ms: u64, now_ms: u64) -> String {
    let seconds = expires_at_ms.saturating_sub(now_ms) / 1000;
    format!(
        "{}h {}m {}s",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}

fn escaped_review(params: &SessionPrepareEnvelopeParams) -> anyhow::Result<String> {
    let json = serde_json::to_string_pretty(params)?;
    let mut escaped = String::with_capacity(json.len());
    for character in json.chars() {
        // Keep JSON delimiters and layout, and make Unicode and terminal controls visible.
        if character.is_ascii_graphic() || matches!(character, ' ' | '\n') {
            escaped.push(character);
        } else {
            for unit in character.encode_utf16(&mut [0; 2]) {
                write!(escaped, "\\u{:04x}", *unit)?;
            }
        }
    }
    Ok(escaped)
}

fn confirmed(input: impl BufRead) -> anyhow::Result<bool> {
    let mut line = Vec::new();
    input
        .take(MAX_CONFIRMATION_BYTES)
        .read_until(b'\n', &mut line)
        .context("could not read approval from the terminal")?;
    let answer = line
        .strip_suffix(b"\r\n")
        .or_else(|| line.strip_suffix(b"\n"));
    Ok(answer == Some(APPROVAL_WORD.as_bytes()))
}

async fn request_approval(params: SessionPrepareEnvelopeParams) -> anyhow::Result<String> {
    let paths = Paths::from_env()?;
    let endpoint = read_endpoint(&paths.daemon_endpoint_file())
        .map_err(|_| anyhow::anyhow!("could not find the running local daemon"))?;
    let socket = endpoint
        .socket
        .as_deref()
        .context("the running daemon does not advertise a local socket")?;
    let peer = Peer {
        name: "imperium-cli".into(),
        version: BUILD_VERSION.into(),
    };
    let mut client = Client::connect_socket(socket, &endpoint.token, Some(endpoint.pid), peer)
        .await
        .map_err(|_| anyhow::anyhow!("could not connect to the local daemon socket"))?;
    let result = match client.call::<SessionPrepareEnvelope>(params).await {
        Ok(result) => result,
        Err(ClientError::Rpc(error)) if error.code == -32601 => {
            bail!("the running daemon does not support permission envelope preparation")
        }
        Err(ClientError::Rpc(_)) => {
            bail!("the local daemon rejected the permission envelope")
        }
        Err(_) => bail!("could not confirm preparation with the local daemon"),
    };
    ensure!(
        !result.approval_id.is_empty()
            && result
                .approval_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "the daemon returned an invalid approval reference"
    );
    Ok(result.approval_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_terminal_input_and_review() {
        for (input, review) in [(false, false), (true, false), (false, true)] {
            assert!(require_interactive(input, review).is_err());
        }
        assert!(require_interactive(true, true).is_ok());
    }

    #[test]
    fn requires_exact_confirmation_and_enter() {
        for answer in ["approve\n", "approve\r\n"] {
            assert!(confirmed(answer.as_bytes()).unwrap());
        }
        for answer in [
            "",
            "\n",
            "approve",
            "yes\n",
            "APPROVE\n",
            "approve \n",
            "approve and continue\n",
        ] {
            assert!(!confirmed(answer.as_bytes()).unwrap());
        }
    }

    #[test]
    fn shows_the_time_left_in_readable_units() {
        assert_eq!(remaining_lifetime(3_723_999, 0), "1h 2m 3s");
        assert_eq!(remaining_lifetime(100, 200), "0h 0m 0s");
    }

    #[test]
    fn rejects_bad_envelope_files_and_expired_grants() {
        let valid = br#"{"paths":["src/"],"expires_at_ms":200}"#;
        assert!(parse_envelope(&valid[..], 199).is_ok());
        assert!(parse_envelope(&valid[..], 200).is_err());
        assert!(parse_envelope(&b"not JSON"[..], 0).is_err());
        assert!(parse_envelope(&b"[[],[],[],200]"[..], 0).is_err());
        let unknown = br#"{"expires_at_ms":200,"unknown":[]}"#;
        assert!(parse_envelope(&unknown[..], 0).is_err());
        let oversized = vec![b' '; MAX_ENVELOPE_BYTES as usize + 1];
        assert!(parse_envelope(oversized.as_slice(), 0).is_err());
        assert!(canonical_project_dir(Path::new("relative")).is_err());
    }

    #[test]
    fn rejects_invalid_scopes_before_review() {
        for (json, expected_reason) in [
            (
                r#"{"paths":["../outside"],"expires_at_ms":200}"#,
                "envelope paths",
            ),
            (
                r#"{"commands":["first\nsecond"],"expires_at_ms":200}"#,
                "envelope commands",
            ),
            (
                r#"{"commands":["git status"],"git_actions":["push"],"expires_at_ms":200}"#,
                "git actions",
            ),
        ] {
            let error = parse_envelope(json.as_bytes(), 0).unwrap_err();
            assert!(error.to_string().contains(expected_reason));
        }
    }

    #[test]
    fn displays_the_full_unchanged_payload_without_terminal_controls() {
        let params = SessionPrepareEnvelopeParams {
            project_dir: "/project\n\u{9b}".into(),
            permission_envelope: PermissionEnvelope {
                paths: vec!["src/🦀/".into()],
                commands: vec!["git status --short".into()],
                git_actions: vec!["status".into()],
                expires_at_ms: 200,
            },
        };

        let review = escaped_review(&params).unwrap();
        assert!(review.is_ascii());
        assert!(
            review
                .chars()
                .all(|character| !character.is_control() || character == '\n')
        );
        let displayed: serde_json::Value = serde_json::from_str(&review).unwrap();
        assert_eq!(displayed, serde_json::to_value(&params).unwrap());
    }
}
