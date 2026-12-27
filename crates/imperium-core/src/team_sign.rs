//! SSH signatures for a team repository that asks for them (`require_signed`).
//!
//! The repository cannot change what is trusted: once signatures are required, dropping the
//! requirement or adding a signer waits for the user. Only SSH signatures count.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::team::{Folders, Git, TeamFile};

/// The most new commits one pull verifies.
const MAX_NEW: usize = 1000;
const SSH_HEADER: &str = "\ngpgsig -----BEGIN SSH SIGNATURE-----";

/// What a repository asks to be trusted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Signing {
    #[serde(default)]
    pub require_signed: bool,
    #[serde(default)]
    pub signers: String,
}

fn entries(signers: &str) -> impl Iterator<Item = &str> {
    signers
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// What to trust now, and what the repository asks for that waits for the user. Requiring more
/// (turning signing on, removing signers) is taken at once.
pub(crate) fn decide(old: Option<&TeamFile>, offered: Signing) -> (Signing, Option<Signing>) {
    let Some(old) = old else {
        return (offered, None);
    };
    let old = Signing {
        require_signed: old.require_signed,
        signers: old.signers.clone(),
    };
    if !old.require_signed || old == offered {
        return (offered, None);
    }
    let narrower = offered.require_signed
        && entries(&offered.signers).next().is_some()
        && entries(&offered.signers).all(|line| entries(&old.signers).any(|kept| kept == line));
    if narrower {
        (offered, None)
    } else {
        (old, Some(offered))
    }
}

/// Writes the trusted signers where agents cannot write.
pub(crate) fn write_signers(folders: &Folders, signers: &str) -> Result<(), String> {
    if let Some(parent) = folders.signers.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let temporary = folders.signers.with_extension("tmp");
    std::fs::write(&temporary, signers)
        .and_then(|()| std::fs::rename(&temporary, &folders.signers))
        .map_err(|error| format!("could not write the allowed signers: {error}"))
}

/// Verifies one commit against the signers file: an SSH signature by a listed signer.
pub(crate) fn verify(
    git: Git<'_>,
    folders: &Folders,
    repo: &Path,
    commit: &str,
) -> Result<(), String> {
    let refused = || format!("commit {commit} is not signed by an accepted signer");
    let object = git(repo, &["cat-file", "commit", commit])?;
    let object = String::from_utf8_lossy(&object);
    let header = object.split("\n\n").next().unwrap_or_default();
    if !header.contains(SSH_HEADER) {
        return Err(refused());
    }
    let file = format!("gpg.ssh.allowedSignersFile={}", folders.signers.display());
    git(
        repo,
        &["-c", "gpg.format=ssh", "-c", &file, "verify-commit", commit],
    )
    .map(drop)
    .map_err(|_| refused())
}

/// Every commit new since the last pull (the head alone at a join or when signing starts).
pub(crate) fn verify_new(
    git: Git<'_>,
    folders: &Folders,
    repo: &Path,
    old: Option<&TeamFile>,
    head: &str,
    trusted: &Signing,
) -> Result<(), String> {
    if !trusted.require_signed {
        return Ok(());
    }
    if entries(&trusted.signers).next().is_none() {
        return Err("the team asks for signed commits but names no signer".into());
    }
    write_signers(folders, &trusted.signers)?;
    let mut commits = vec![head.to_string()];
    if let Some(old) = old.filter(|old| old.require_signed && old.commit != head) {
        git(repo, &["merge-base", "--is-ancestor", &old.commit, head])
            .map_err(|_| "the team repository's history was rewritten".to_string())?;
        let range = format!("{}..{head}", old.commit);
        let listed = git(repo, &["rev-list", "--max-count=1001", &range])?;
        commits.extend(
            String::from_utf8_lossy(&listed)
                .split_whitespace()
                .filter(|commit| *commit != head)
                .map(str::to_string),
        );
    }
    if commits.len() > MAX_NEW {
        return Err("too many new commits to verify: leave and join again".into());
    }
    commits
        .iter()
        .try_for_each(|commit| verify(git, folders, repo, commit))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "0123456789012345678901234567890123456789";

    fn team(require_signed: bool, signers: &str) -> TeamFile {
        TeamFile {
            require_signed,
            signers: signers.into(),
            ..TeamFile::default()
        }
    }

    fn signing(require_signed: bool, signers: &str) -> Signing {
        Signing {
            require_signed,
            signers: signers.into(),
        }
    }

    #[test]
    fn dropping_the_requirement_or_adding_a_signer_waits_for_the_user() {
        let old = team(true, "a key1\n");
        for offered in [
            signing(false, "a key1\n"),
            signing(true, "a key1\nb key2\n"),
            signing(true, ""),
        ] {
            let (trusted, pending) = decide(Some(&old), offered.clone());
            assert_eq!(trusted, signing(true, "a key1\n"));
            assert_eq!(pending, Some(offered));
        }
        let (trusted, pending) = decide(Some(&team(false, "")), signing(true, "a key1"));
        assert!(trusted.require_signed && pending.is_none());
    }

    #[test]
    fn an_unsigned_commit_is_refused_without_asking_git_to_trust_it() {
        let home = tempfile::tempdir().unwrap();
        let folders = Folders::new(&home.path().join("config"), &home.path().join("data"));
        let git = |_: &Path, args: &[&str]| {
            assert_eq!(args[0], "cat-file", "an unsigned commit is not verified");
            Ok(b"tree x\nauthor a\n\ngpgsig -----BEGIN SSH SIGNATURE-----".to_vec())
        };
        let error = verify_new(
            &git,
            &folders,
            home.path(),
            None,
            HEAD,
            &signing(true, "a key1"),
        )
        .unwrap_err();
        assert!(error.contains("not signed"), "{error}");
    }
}
