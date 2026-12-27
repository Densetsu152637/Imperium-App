//! `imperium session bundle`: previews a session's redacted copy and, with `--yes`, makes it.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use imperium_cli::client::Client;
use imperium_protocol::methods::{
    BUNDLE_CHUNK_BYTES, BundleFile, RedactionClass, RedactionReport, RedactionStrength,
    SessionBundle, SessionBundleParams, SessionBundleRead, SessionBundleReadParams,
    SessionBundleRemove, SessionBundleRemoveParams,
};
use sha2::{Digest as _, Sha256};

use crate::rpc::{REMOTE, block_on, connect};

/// The most replacements of one kind the preview lists; the counts cover the rest.
const LISTED: usize = 50;

/// Shows what would be shared and, with `yes`, makes the bundle and moves it to `output`.
pub fn run(params: SessionBundleParams, output: Option<PathBuf>, yes: bool) -> anyhow::Result<()> {
    if let Some(output) = &output {
        ensure!(
            !output.exists(),
            "{} exists already: choose another file",
            output.display()
        );
    }
    block_on(async {
        let (mut client, _) = connect().await?;
        let preview = client
            .call::<SessionBundle>(SessionBundleParams {
                dry_run: true,
                ..params.clone()
            })
            .await?;
        print!("{}", describe(&preview.report));
        if !yes {
            println!("Nothing was written. Run the command again with --yes to make the bundle.");
            return Ok(());
        }
        let made = client.call::<SessionBundle>(params).await?;
        let file = made.file.context("the daemon made no bundle")?;
        let Some(output) = output else {
            println!(
                "Wrote {}{} ({} bytes). It is deleted in a day.",
                shown(&file.path),
                match REMOTE.get().and_then(Option::as_deref) {
                    Some(remote) => format!(" on {remote}"),
                    None => String::new(),
                },
                file.size
            );
            return Ok(());
        };
        fetch(&mut client, &file, &output).await.with_context(|| {
            format!(
                "the bundle was made as {} on the daemon's machine, but not copied here",
                shown(&file.name)
            )
        })?;
        println!("Wrote {} ({} bytes).", output.display(), file.size);
        // The copy is what was asked for; one that stays behind is deleted in a day.
        let named = SessionBundleRemoveParams { name: file.name };
        if let Err(error) = client.call::<SessionBundleRemove>(named).await {
            eprintln!("warning: the daemon's own copy stays for a day: {error}");
        }
        Ok(())
    })
}

/// Deletes a bundle that is still on the daemon's machine.
pub fn remove(name: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let named = SessionBundleRemoveParams { name: name.clone() };
        client.call::<SessionBundleRemove>(named).await?;
        println!("Deleted {name}.");
        Ok(())
    })
}

/// Copies the daemon's bundle to `output`, which appears only once it is whole and its hash is the
/// one the daemon gave. The daemon may be on another machine, so it is read over the connection.
async fn fetch(client: &mut Client, bundle: &BundleFile, output: &Path) -> anyhow::Result<()> {
    let partial = partial_name(output)?;
    // Never someone else's file: a failed copy is deleted below.
    let file = std::fs::File::options()
        .write(true)
        .create_new(true)
        .open(&partial)
        .with_context(|| format!("could not write {}", partial.display()))?;
    let copied = copy(client, bundle, file).await;
    let done = copied.and_then(|()| {
        std::fs::rename(&partial, output)
            .with_context(|| format!("could not write {}", output.display()))
    });
    if done.is_err() {
        // What was fetched is of no use on its own.
        let _ = std::fs::remove_file(&partial);
    }
    done
}

async fn copy(
    client: &mut Client,
    bundle: &BundleFile,
    mut file: std::fs::File,
) -> anyhow::Result<()> {
    let mut digest = Sha256::new();
    let mut offset = 0;
    while offset < bundle.size {
        let part = client
            .call::<SessionBundleRead>(SessionBundleReadParams {
                name: bundle.name.clone(),
                offset,
                len: BUNDLE_CHUNK_BYTES,
            })
            .await?;
        let bytes = STANDARD
            .decode(part.data)
            .context("the daemon sent a part that is not base64")?;
        if bytes.is_empty() {
            bail!(
                "the daemon's file ended after {offset} of {} bytes",
                bundle.size
            );
        }
        digest.update(&bytes);
        file.write_all(&bytes)?;
        offset += bytes.len() as u64;
    }
    file.sync_all()?;
    let sha256 = imperium_api::encoding::hex(&digest.finalize());
    ensure!(
        offset == bundle.size && sha256 == bundle.sha256,
        "what arrived is not the bundle the daemon made"
    );
    Ok(())
}

/// A name beside `output` for the copy while it is not whole.
fn partial_name(output: &Path) -> anyhow::Result<PathBuf> {
    let mut name = output
        .file_name()
        .context("give -o a file name")?
        .to_os_string();
    name.push(".partial");
    Ok(output.with_file_name(name))
}

/// The preview, as text.
fn describe(report: &RedactionReport) -> String {
    let mut lines = Vec::new();
    if report.counts.is_empty() {
        lines.push("Nothing would be replaced.".to_string());
    } else {
        lines.push("Would be replaced:".into());
        for count in &report.counts {
            let sure = match count.strength {
                RedactionStrength::Certain => "",
                RedactionStrength::Heuristic => " (only looks like one)",
            };
            lines.push(format!("  {} x {}{sure}", count.count, kind(count.class)));
        }
    }
    // The likely ones first: they are the ones to decide on.
    for (strength, heading) in [
        (
            RedactionStrength::Heuristic,
            "Only look like secrets (keep one with --keep ID):",
        ),
        (RedactionStrength::Certain, "Always replaced:"),
    ] {
        let spans: Vec<_> = report
            .spans
            .iter()
            .filter(|span| span.strength == strength)
            .collect();
        if spans.is_empty() {
            continue;
        }
        lines.push(heading.into());
        for span in spans.iter().take(LISTED) {
            let id = match strength {
                RedactionStrength::Heuristic if !span.id.is_empty() => {
                    format!("{}  ", shown(&span.id))
                }
                _ => String::new(),
            };
            lines.push(format!(
                "  {id}{}, {}: {}[...]{}",
                shown(&span.place),
                shown(&span.what),
                shown(&span.before),
                shown(&span.after)
            ));
        }
        if spans.len() > LISTED {
            lines.push(format!("  and {} more", spans.len() - LISTED));
        }
    }
    if !report.artefacts.is_empty() {
        lines.push("Files:".into());
        for artefact in &report.artefacts {
            let state = match (&artefact.reason, artefact.binary) {
                (Some(reason), _) => format!("left out: {}", shown(reason)),
                (None, true) => "included as it is: binary files are not redacted".into(),
                (None, false) => "included, redacted".into(),
            };
            lines.push(format!("  {}: {state}", shown(&artefact.name)));
        }
    }
    if !report.too_short.is_empty() {
        let names: Vec<String> = report.too_short.iter().map(|name| shown(name)).collect();
        lines.push(format!(
            "Too short to look for, so check for them yourself: {}",
            names.join(", ")
        ));
    }
    lines.push(
        "A secret Imperium does not know, such as a password in a sentence, can still be in it: \
         read the bundle before you share it."
            .into(),
    );
    lines.push(String::new());
    lines.join("\n")
}

fn kind(class: RedactionClass) -> &'static str {
    match class {
        RedactionClass::Secret => "secret",
        RedactionClass::Remote => "credential sent to a server",
        RedactionClass::Path => "folder of this computer",
        RedactionClass::Personal => "personal name or address",
        RedactionClass::Memory => "block of saved memories",
    }
}

/// `text` on one line and without control characters: the session's own text must not drive the
/// terminal.
fn shown(text: &str) -> String {
    text.chars()
        .map(|c| {
            // Controls, and the marks that reorder or hide the text around them.
            let hidden = c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
            if hidden { ' ' } else { c }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use imperium_protocol::methods::{RedactionArtefact, RedactionCount, RedactionSpan};

    use super::*;

    #[test]
    fn the_preview_names_what_can_be_kept_and_shows_no_control_characters() {
        let span = |id: &str, strength| RedactionSpan {
            id: id.into(),
            place: "event 3".into(),
            class: RedactionClass::Secret,
            strength,
            what: "a long token-like string".into(),
            before: "\u{1b}[2Jcat\n".into(),
            after: " done".into(),
        };
        let text = describe(&RedactionReport {
            counts: vec![RedactionCount {
                class: RedactionClass::Secret,
                strength: RedactionStrength::Heuristic,
                count: 1,
            }],
            artefacts: vec![RedactionArtefact {
                name: "photo.png".into(),
                binary: true,
                included: false,
                reason: Some("it is not text".into()),
            }],
            too_short: vec!["tiny".into()],
            spans: vec![
                span("aa11", RedactionStrength::Certain),
                span("bb22", RedactionStrength::Heuristic),
            ],
            duration_ms: 1,
        });
        assert!(text.contains("1 x secret (only looks like one)"), "{text}");
        assert!(text.contains("bb22  event 3"), "{text}");
        assert!(
            !text.contains("aa11"),
            "a certain one cannot be kept: {text}"
        );
        assert!(
            text.contains("photo.png: left out: it is not text"),
            "{text}"
        );
        assert!(text.contains("tiny"), "{text}");
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(text.contains(" [2Jcat [...] done"), "{text}");
    }

    #[test]
    fn a_copy_that_is_not_whole_has_its_own_name() {
        let partial = partial_name(Path::new("out/a.imperium-session")).unwrap();
        assert_eq!(partial, Path::new("out/a.imperium-session.partial"));
        assert!(partial_name(Path::new("..")).is_err());
    }
}
