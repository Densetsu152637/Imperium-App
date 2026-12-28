//! `team.push`: the user's team-scope settings, committed to the team repository.
//!
//! Only the units [`team_unit`] names leave, from the user's own file and the app's, never from
//! the team layer or the environment. An entry the team holds and the user does not is kept.
//! Everything is scanned for secrets and paths of this machine before anything is written, and
//! the push is a plain fast-forward to the URL that was joined.

use imperium_config::{SYNC_UNITS, Source, merged_entry, sync_row_id, team_unit, unit_entries};
use imperium_protocol::methods::TeamPushResult;
use serde_json::{Map, Value as Json};

use crate::export::redaction::FinalScan;
use crate::state::DaemonState;
use crate::team::{Folders, Git, TeamFile};

const FILE: &str = "settings.toml";
const MAX_MESSAGE: usize = 500;

/// The user's team-scope entries: unit, entry id, value.
pub(crate) type Own = Vec<(&'static str, String, Json)>;

fn lookup<'a>(document: &'a Json, key: &str) -> Option<&'a Json> {
    key.split('.')
        .try_fold(document, |value, part| value.get(part))
}

/// The entries of the user's and the app's files, a later file winning.
pub(crate) fn own_values(state: &DaemonState) -> Result<Own, String> {
    let layers = imperium_config::load_layers(state.paths(), None, Vec::<(String, String)>::new())
        .map_err(|error| error.to_string())?;
    let mut own: Own = Vec::new();
    for layer in layers
        .iter()
        .filter(|layer| matches!(layer.source(), Source::User(_) | Source::App(_)))
    {
        let document = serde_json::to_value(layer.table()).map_err(|error| error.to_string())?;
        for unit in SYNC_UNITS.iter().filter(|unit| team_unit(unit.key)) {
            let Some(entries) =
                lookup(&document, unit.key).and_then(|value| unit_entries(unit.key, value))
            else {
                continue;
            };
            for (id, value) in entries {
                match own.iter_mut().find(|old| old.0 == unit.key && old.1 == id) {
                    Some(old) => old.2 = merged_entry(unit.key, Some(&old.2), value),
                    None => own.push((unit.key, id, value)),
                }
            }
        }
    }
    Ok(own)
}

/// The team's file with the user's entries laid over it, holding team units only, and what
/// changed.
fn merge(base: &str, own: &Own) -> Result<(Json, String), String> {
    let base: toml::Table = base
        .parse()
        .map_err(|_| "the team's settings.toml is not TOML".to_string())?;
    let base = serde_json::to_value(base).map_err(|error| error.to_string())?;
    let mut out = Map::new();
    let mut diff = String::new();
    for unit in SYNC_UNITS.iter().filter(|unit| team_unit(unit.key)) {
        let unit = unit.key;
        let mut value = lookup(&base, unit).cloned();
        for (_, id, mine) in own.iter().filter(|entry| entry.0 == unit) {
            let held = value.get_or_insert_with(|| match unit {
                "endpoints" => Json::Object(Map::new()),
                _ => Json::Array(Vec::new()),
            });
            let before = match held {
                Json::Object(map) => map.get(id).cloned(),
                Json::Array(rows) => rows.iter().find(|row| is_entry(unit, row, id)).cloned(),
                _ => return Err(format!("the team's {unit} has the wrong shape")),
            };
            let after = merged_entry(unit, before.as_ref(), mine.clone());
            match &before {
                Some(before) if *before == after => continue,
                Some(before) => diff.push_str(&format!("~ {unit} {id}: {before} -> {after}\n")),
                None => diff.push_str(&format!("+ {unit} {id}: {after}\n")),
            }
            match held {
                Json::Object(map) => {
                    map.insert(id.clone(), after);
                }
                Json::Array(rows) => match rows.iter_mut().find(|row| is_entry(unit, row, id)) {
                    Some(row) => *row = after,
                    None => rows.push(after),
                },
                _ => {}
            }
        }
        if let Some(value) = value {
            let mut at = &mut out;
            let mut parts = unit.split('.').peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_none() {
                    at.insert(part.to_string(), value);
                    break;
                }
                at = at
                    .entry(part)
                    .or_insert_with(|| Json::Object(Map::new()))
                    .as_object_mut()
                    .ok_or_else(|| format!("{unit} has the wrong shape"))?;
            }
        }
    }
    Ok((Json::Object(out), diff))
}

fn is_entry(unit: &str, row: &Json, id: &str) -> bool {
    match row {
        Json::String(text) => text == id,
        row => sync_row_id(unit, row).as_deref() == Some(id),
    }
}

/// A rule may hold no `//` path: the leak check reads a single slash and drive letters.
fn double_slash(place: &str, value: &Json) -> Result<(), String> {
    match value {
        Json::String(text)
            if text
                .split([' ', '(', '"', '\'', '='])
                .any(|t| t.starts_with("//")) =>
        {
            Err(format!("push stopped: an absolute path is in {place}"))
        }
        Json::Array(items) => items
            .iter()
            .enumerate()
            .try_for_each(|(at, item)| double_slash(&format!("{place}[{at}]"), item)),
        Json::Object(map) => map
            .iter()
            .try_for_each(|(key, item)| double_slash(&format!("{place}.{key}"), item)),
        _ => Ok(()),
    }
}

/// The new file text, scanned.
fn render(scan: &FinalScan, document: Json) -> Result<String, String> {
    if let Some(permissions) = document.get("permissions") {
        double_slash("permissions", permissions)?;
    }
    let document = crate::sync::without_nulls(document);
    crate::sync::check_leaks(scan, "", &document)
        .map_err(|error| error.replace("export stopped", "push stopped"))?;
    let table = toml::Table::try_from(&document).map_err(|error| error.to_string())?;
    let text = toml::to_string(&table).map_err(|error| error.to_string())?;
    if scan.text_holds_secret(text.as_bytes()) {
        return Err("push stopped: the file would hold a secret".into());
    }
    Ok(text)
}

/// The branch the remote's `HEAD` names and the commit it is at.
fn remote_head(git: Git<'_>, folders: &Folders, url: &str) -> Result<(String, String), String> {
    let listed = git(
        &folders.checkout,
        &["ls-remote", "--symref", "--", url, "HEAD"],
    )?;
    let listed = String::from_utf8_lossy(&listed);
    let (mut branch, mut commit) = (None, None);
    for line in listed.lines() {
        if let Some((target, "HEAD")) = line.split_once('\t') {
            match target.strip_prefix("ref: ") {
                Some(name) => branch = Some(name.to_string()),
                None => commit = Some(target.to_string()),
            }
        }
    }
    let branch = branch
        .filter(|name| name.starts_with("refs/heads/"))
        .ok_or("the repository names no branch to push to")?;
    Ok((branch, commit.ok_or("the repository gave no commit")?))
}

/// Commits `text` over the pulled commit without a work tree, and pushes it.
fn publish(
    git: Git<'_>,
    folders: &Folders,
    team: &TeamFile,
    text: &str,
    message: &str,
) -> Result<String, String> {
    let (branch, remote) = remote_head(git, folders, &team.url)?;
    if remote != team.commit {
        return Err("the team repository moved since the last pull: pull, then push again".into());
    }
    let repo = folders.checkout.join(crate::team::REPO);
    let draft = folders.checkout.join("push.toml");
    std::fs::write(&draft, text).map_err(|error| error.to_string())?;
    let draft_path = draft.display().to_string();
    let line = |args: &[&str]| -> Result<String, String> {
        git(&repo, args).map(|out| String::from_utf8_lossy(&out).trim().to_string())
    };
    let blob = line(&["hash-object", "-w", "--no-filters", "--", &draft_path]);
    let _ = std::fs::remove_file(&draft);
    let entry = format!("100644,{},{FILE}", blob?);
    line(&["read-tree", &team.commit])?;
    line(&["update-index", "--add", "--cacheinfo", &entry])?;
    let tree = line(&["write-tree"])?;
    let mut args = vec!["-c", "gpg.format=ssh", "commit-tree"];
    if team.require_signed {
        args.push("-S");
    }
    args.extend([tree.as_str(), "-p", &team.commit, "-m", message]);
    let commit = line(&args).map_err(|error| format!("could not commit: {error}"))?;
    if team.require_signed {
        crate::team_sign::verify(git, folders, &repo, &commit)
            .map_err(|_| "your signing key is not one of the team's signers".to_string())?;
    }
    let refspec = format!("{commit}:{branch}");
    git(&repo, &["push", "--porcelain", "--", &team.url, &refspec])
        .map_err(|error| format!("the push was refused: {error}"))?;
    Ok(commit)
}

/// Pushes the user's entries, or with `dry_run` only says what a push would change.
pub(crate) fn push(
    git: Git<'_>,
    folders: &Folders,
    own: &Own,
    scan: &FinalScan,
    message: &str,
    dry_run: bool,
) -> Result<TeamPushResult, String> {
    let message = message.trim();
    if !dry_run && (message.is_empty() || message.len() > MAX_MESSAGE) {
        return Err("a push needs a message of at most 500 bytes".into());
    }
    let _lock = crate::team::lock();
    let mut team = crate::team::read(folders)?.ok_or("not in a team")?;
    crate::team::check_url(&team.url)?;
    let (document, diff) = merge(&team.settings, own)?;
    if diff.is_empty() {
        return Ok(TeamPushResult { diff, commit: None });
    }
    let text = render(scan, document)?;
    if dry_run {
        return Ok(TeamPushResult { diff, commit: None });
    }
    // The message goes into the team's history as well, where nothing can be taken back.
    crate::sync::check_message(scan, message)?;
    let commit = publish(git, folders, &team, &text, message)?;
    team.commit.clone_from(&commit);
    team.settings = text;
    team.failure = None;
    crate::team::write(folders, &team)?;
    Ok(TeamPushResult {
        diff,
        commit: Some(commit),
    })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::Path;

    use super::*;

    const COMMIT: &str = "0123456789012345678901234567890123456789";
    const NEW: &str = "1111111111111111111111111111111111111111";
    const URL: &str = "https://example.test/team.git";
    const BASE: &str = "[[permissions.rules]]\ntool = \"read_file\"\naction = \"deny\"\n";

    struct Setup {
        _home: tempfile::TempDir,
        folders: Folders,
        scan: FinalScan,
    }

    fn setup() -> Setup {
        let home = tempfile::tempdir().unwrap();
        let paths = imperium_config::Paths::under(home.path());
        let settings = imperium_config::load(&paths, None, std::iter::empty())
            .unwrap()
            .settings()
            .unwrap();
        let state = DaemonState::new(paths, settings, None);
        let folders = Folders::new(&home.path().join("config"), &home.path().join("data"));
        std::fs::create_dir_all(&folders.checkout).unwrap();
        let team = TeamFile {
            url: URL.into(),
            name: "ops".into(),
            commit: COMMIT.into(),
            settings: BASE.into(),
            ..TeamFile::default()
        };
        crate::team::write(&folders, &team).unwrap();
        Setup {
            scan: FinalScan::without_session(&state).unwrap(),
            folders,
            _home: home,
        }
    }

    /// Git that records its calls, with the remote at `remote`.
    fn double<'a>(
        remote: &'a str,
        calls: &'a RefCell<Vec<String>>,
    ) -> impl Fn(&Path, &[&str]) -> Result<Vec<u8>, String> + 'a {
        move |_, args| {
            calls.borrow_mut().push(args.join(" "));
            Ok(match args {
                ["ls-remote", ..] => {
                    format!("ref: refs/heads/main\tHEAD\n{remote}\tHEAD\n").into_bytes()
                }
                _ => NEW.into(),
            })
        }
    }

    fn own(pattern: &str) -> Own {
        let rule = serde_json::json!({"tool": "run_command", "pattern": pattern, "action": "deny"});
        let id = sync_row_id("permissions.rules", &rule).unwrap();
        vec![("permissions.rules", id, rule)]
    }

    #[test]
    fn a_push_keeps_the_teams_entries_and_contacts_only_its_remote() {
        let setup = setup();
        let calls = RefCell::default();
        let pushed = push(
            &double(COMMIT, &calls),
            &setup.folders,
            &own("rm"),
            &setup.scan,
            "add a rule",
            false,
        )
        .unwrap();
        assert_eq!(pushed.commit.as_deref(), Some(NEW));
        let team = crate::team::read(&setup.folders).unwrap().unwrap();
        assert!(team.settings.contains("read_file") && team.settings.contains("run_command"));
        for call in calls.borrow().iter() {
            assert!(!call.contains("://") || call.contains(URL), "{call}");
            assert!(!call.contains("--force"), "{call}");
        }
    }

    #[test]
    fn a_dry_run_and_a_moved_remote_change_nothing() {
        let setup = setup();
        let calls = RefCell::default();
        let dry = push(
            &double(COMMIT, &calls),
            &setup.folders,
            &own("rm"),
            &setup.scan,
            "",
            true,
        )
        .unwrap();
        assert!(dry.diff.contains("run_command") && dry.commit.is_none());
        assert!(calls.borrow().is_empty());
        let moved = push(
            &double(NEW, &calls),
            &setup.folders,
            &own("rm"),
            &setup.scan,
            "m",
            false,
        );
        assert!(moved.unwrap_err().contains("moved"));
        assert_eq!(calls.borrow().len(), 1);
        let team = crate::team::read(&setup.folders).unwrap().unwrap();
        assert_eq!(
            (team.commit.as_str(), team.settings.as_str()),
            (COMMIT, BASE)
        );
    }

    #[test]
    fn a_path_in_a_rule_stops_the_push_and_names_the_key() {
        let setup = setup();
        for path in ["C:\\work", "\\\\host\\share", "//etc/**", "//*"] {
            let calls = RefCell::default();
            let error = push(
                &double(COMMIT, &calls),
                &setup.folders,
                &own(path),
                &setup.scan,
                "m",
                false,
            )
            .unwrap_err();
            assert!(error.contains("permissions.rules"), "{path}: {error}");
            assert!(calls.borrow().is_empty());
        }
    }

    #[test]
    fn a_slash_command_in_the_message_is_no_path() {
        let setup = setup();
        let calls = RefCell::default();
        let push_with = |message: &str| {
            push(
                &double(COMMIT, &calls),
                &setup.folders,
                &own("rm"),
                &setup.scan,
                message,
                false,
            )
        };
        let error = push_with("see /home/someone/x").unwrap_err();
        assert!(error.contains("the message"), "{error}");
        assert!(push_with("Add the /review command for everyone").is_ok());
    }

    #[test]
    fn a_path_in_the_message_stops_the_push() {
        let setup = setup();
        let calls = RefCell::default();
        let error = push(
            &double(COMMIT, &calls),
            &setup.folders,
            &own("rm"),
            &setup.scan,
            "see C:\\work",
            false,
        )
        .unwrap_err();
        assert!(error.contains("the message"), "{error}");
        assert!(calls.borrow().is_empty());
    }

    #[test]
    fn a_personal_unit_and_a_key_no_team_sets_stay_behind() {
        let (document, _) = merge("[pets]\npet = \"cat\"\n", &own("rm")).unwrap();
        assert!(document.get("pets").is_none());
        assert!(
            SYNC_UNITS
                .iter()
                .any(|u| u.key == "pets.pet" && !team_unit(u.key))
        );
    }
}
