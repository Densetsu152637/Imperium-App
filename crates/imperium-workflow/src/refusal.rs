//! What a file tool that cannot open a workflow pack's file says instead: the reference that
//! serves the file, or that it is not served.

use std::path::{Path, PathBuf};

use crate::{ContextIndex, imports, slashed};

impl ContextIndex {
    /// What to tell an agent in `role` whose file tool was refused `path` as outside its folders,
    /// when `path` (absolute, on this machine) is in a workflow pack; `None` for any other path.
    /// It words a refusal and opens nothing.
    pub fn refused_pack_path(&self, role: &str, path: &Path) -> Option<String> {
        let file = resolved(path)?;
        let (pack, inside) = self.packs().iter().find_map(|pack| {
            let root = std::fs::canonicalize(&pack.root).ok()?;
            let inside = slashed(file.strip_prefix(root).ok()?);
            Some((pack, inside))
        })?;
        let refused = format!(
            "{} is in the folder of the workflow pack {}, which file tools do not open",
            imports::display_path(path),
            pack.name
        );
        if !file.is_file() {
            return Some(format!(
                "{refused}; read its files by reference with context_load, as links in its text \
                 give them ({}:<path> or skill:...)",
                pack.name
            ));
        }
        if let Some(name) = pack.workflow_script(&inside) {
            let instead = match pack.ratio_packages().get(name) {
                Some(ratio) => format!(
                    "its Ratio orchestration is {}:{ratio}, which context_load serves",
                    pack.name
                ),
                None => "follow the written steps of the text that names it".into(),
            };
            return Some(format!(
                "{refused}; this script is for another host and cannot run here: {instead}"
            ));
        }
        let normalised = pack.normalise(&inside);
        let reference = if normalised.starts_with("skill:") {
            normalised
        } else {
            format!("{}:{normalised}", pack.name)
        };
        Some(match self.estimate(role, &reference) {
            Ok(_) => format!("{refused}; load {reference} with context_load instead"),
            Err(error) => format!("{refused}, and it is not served to you: {error}"),
        })
    }
}

/// `path` with its deepest existing ancestor's links and `..` resolved; `None` when that cannot
/// be told.
fn resolved(path: &Path) -> Option<PathBuf> {
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(current) {
            return Some(
                missing
                    .iter()
                    .rev()
                    .fold(real, |real, part| real.join(part)),
            );
        }
        missing.push(current.file_name()?);
        current = current.parent()?;
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use crate::{ContextIndex, Pack, ROOT};

    fn bundled() -> (PathBuf, ContextIndex, tempfile::TempDir) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
        let project = tempfile::tempdir().unwrap();
        let index = ContextIndex::new(vec![Pack::load(&root).unwrap()], project.path());
        (root, index, project)
    }

    #[test]
    fn a_refused_pack_file_names_the_reference_that_serves_it() {
        let (root, index, _project) = bundled();
        for (file, reference) in [
            ("AGENTS.md", "imperium-doctrine:AGENTS.md"),
            ("skills/dispatch/SKILL.md", "skill:doctrine:dispatch"),
            (
                "skills/dispatch/usage.md",
                "skill:doctrine:dispatch/usage.md",
            ),
            (
                "skills/../workflows/AGENTS.root.md",
                "imperium-doctrine:workflows/AGENTS.root.md",
            ),
        ] {
            let why = index.refused_pack_path(ROOT, &root.join(file)).unwrap();
            assert!(
                why.ends_with(&format!("load {reference} with context_load instead")),
                "{file}: {why}"
            );
        }
    }

    #[test]
    fn a_pack_file_that_is_not_served_is_said_not_to_be() {
        let (root, index, _project) = bundled();
        for (role, file) in [(ROOT, "CLAUDE.md"), ("leaf", "workflows/AGENTS.root.md")] {
            let why = index.refused_pack_path(role, &root.join(file)).unwrap();
            assert!(why.contains("it is not served to you"), "{file}: {why}");
            assert!(!why.contains("instead"), "{file}: {why}");
        }
        // A folder, and a file that is not there, have no reference of their own.
        for path in ["scripts", "skills/none/SKILL.md"] {
            let why = index.refused_pack_path(ROOT, &root.join(path)).unwrap();
            assert!(why.contains("imperium-doctrine:<path>"), "{path}: {why}");
        }
    }

    #[test]
    fn a_refused_workflow_script_is_never_offered_to_run() {
        let (root, index, _project) = bundled();
        let why = |name: &str| {
            index
                .refused_pack_path(ROOT, &root.join("workflows").join(name))
                .unwrap()
        };
        let ratio = why("swarm-review.js");
        assert!(ratio.contains("cannot run here"), "{ratio}");
        assert!(
            ratio.contains("imperium-doctrine:orchestrations/swarm-review/main.ratio"),
            "{ratio}"
        );
        // The current roadmap workflow uses written instructions, like plan-check.
        for name in ["swarm-roadmap.js", "plan-check.js"] {
            let plain = why(name);
            assert!(plain.contains("cannot run here"), "{name}: {plain}");
            assert!(
                plain.contains("follow the written steps"),
                "{name}: {plain}"
            );
            assert!(!plain.contains("main.ratio"), "{name}: {plain}");
        }
    }

    #[test]
    fn an_ordinary_script_in_the_workflows_folder_is_offered_by_reference() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "# Entry\n").unwrap();
        std::fs::create_dir(dir.path().join("workflows")).unwrap();
        let script = dir.path().join("workflows/check.js");
        std::fs::write(&script, "console.log('checked')\n").unwrap();
        let pack = Pack::load(dir.path()).unwrap();
        let reference = format!("load {}:workflows/check.js with context_load", pack.name);
        let project = tempfile::tempdir().unwrap();
        let index = ContextIndex::new(vec![pack], project.path());
        let why = index.refused_pack_path(ROOT, &script).unwrap();
        assert!(why.contains(&reference), "{why}");
        assert!(!why.contains("cannot run here"), "{why}");
    }

    #[test]
    fn a_path_outside_every_pack_is_not_worded() {
        let (root, index, project) = bundled();
        for path in [
            project.path().join("notes.md"),
            root.join("../../Cargo.toml"),
            root.join("../imperium-doctrine-other/AGENTS.md"),
        ] {
            assert_eq!(index.refused_pack_path(ROOT, &path), None, "{path:?}");
        }
    }
}
