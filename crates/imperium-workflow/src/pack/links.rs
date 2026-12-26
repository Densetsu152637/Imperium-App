//! Links in served pack text: each becomes a reference the agent can load, and a workflow script
//! only another host can run is said to be one.

use std::path::Path;

use super::{Pack, parent};
use crate::text;

impl Pack {
    /// Converts a skill reference into the path of its actual file in the pack.
    fn reference_path(&self, reference: &str) -> Option<String> {
        let Some(rest) = reference.strip_prefix("skill:") else {
            return Some(reference.to_string());
        };
        let (name, file) = rest.split_once('/').unwrap_or((rest, "SKILL.md"));
        let skill = self.skill_named(name)?;
        Some(format!("{}/{file}", skill.dir))
    }

    pub(crate) fn serve_links(&self, reference: &str, content: &str) -> String {
        let local = format!("{}:", self.name);
        let file = self.reference_path(reference);
        // A script or other non-Markdown file is served as written: it has to run.
        let is_script = file.as_deref().is_some_and(|file| {
            Path::new(file).extension().is_some_and(|extension| {
                !["md", "markdown", "mdc", "txt"]
                    .iter()
                    .any(|markdown| extension.eq_ignore_ascii_case(markdown))
            })
        });
        if is_script {
            return content.to_string();
        }
        // Code keeps real paths, so a command in it can still run.
        let root = format!("{}/", self.root.display());
        let content = text::map_prose(content, |prose| {
            prose
                .replace("${CLAUDE_PLUGIN_ROOT}/", &local)
                .replace(&root, &local)
        });
        let Some(file) = file else {
            return content;
        };
        // Only Markdown has Markdown links: in a script, `rows[g](p)` is a call.
        if !Path::new(&file)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
        {
            return content;
        }
        text::rewrite_links(&content, |target| {
            if let Some(rooted) = target.strip_prefix(&local) {
                let resolved = text::resolve_link("", &file, rooted)?;
                if let Some(replaced) = self.host_script(&resolved) {
                    return Some(replaced);
                }
                let normalised = self.normalise(&resolved);
                return normalised.starts_with("skill:").then_some(normalised);
            }
            let path = target.split_once('#').map_or(target, |(path, _)| path);
            if target.is_empty() || path.contains(':') || path.starts_with('/') {
                return None;
            }
            match text::resolve_link(parent(&file), &file, target) {
                Some(resolved) => {
                    if let Some(replaced) = self.host_script(&resolved) {
                        return Some(replaced);
                    }
                    let normalised = self.normalise(&resolved);
                    Some(if normalised.starts_with("skill:") {
                        normalised
                    } else {
                        format!("{local}{normalised}")
                    })
                }
                None => Some(format!("{target}) (outside workflow pack")),
            }
        })
    }

    /// What a link to `resolved` becomes when it is a workflow script ([`Self::workflow_script`]),
    /// which only another host's workflow runner can run: the pack's Ratio orchestration of that
    /// name, or, without one, the plain path. Both close the link and leave a note behind it.
    fn host_script(&self, resolved: &str) -> Option<String> {
        let path = resolved.split_once('#').map_or(resolved, |(path, _)| path);
        let name = self.workflow_script(path)?;
        Some(match self.ratio_packages.get(name) {
            Some(ratio) => format!(
                "{}:{ratio}) (the Ratio orchestration of this job; {path} is for another host and \
                 cannot run here",
                self.name
            ),
            None => format!(
                "{path}) (a script for another host: it cannot run here, follow the written steps"
            ),
        })
    }

    /// The name of the workflow script at `path` in the pack: a `workflows/<name>.js` with the
    /// header another host's workflow runner reads, `export const meta`. Any other script there
    /// is an ordinary file of the pack.
    pub(crate) fn workflow_script<'a>(&self, path: &'a str) -> Option<&'a str> {
        let name = path.strip_prefix("workflows/")?.strip_suffix(".js")?;
        if name.contains('/') {
            return None;
        }
        self.read_local_target(path)?
            .lines()
            .any(|line| line.starts_with("export const meta"))
            .then_some(name)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use crate::{ContextIndex, LoadError, Pack, ROOT, lane, serve, text};

    const RATIO_NOTE: &str = ") (the Ratio orchestration of this job; ";
    const NO_RUN_NOTE: &str = ") (a script for another host: it cannot run here";

    fn write(root: &Path, relative: &str, content: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn bundled() -> Pack {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
        Pack::load(&root).unwrap()
    }

    /// The pack's Markdown files, relative to it with `/`.
    fn markdown_files(root: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut folders = vec![PathBuf::new()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(root.join(&folder)).unwrap() {
                let entry = entry.unwrap();
                let relative = folder.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    folders.push(relative);
                } else if relative
                    .extension()
                    .is_some_and(|extension| extension == "md")
                {
                    found.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        found.sort();
        found
    }

    /// The names of the workflow scripts `document` links to, code left out.
    fn script_links(document: &str) -> Vec<String> {
        document
            .lines()
            .flat_map(text::links)
            .filter_map(|link| {
                let path = link.target.split('#').next()?.strip_suffix(".js")?;
                let (folder, name) = path.rsplit_once('/')?;
                folder.ends_with("workflows").then(|| name.to_string())
            })
            .collect()
    }

    #[test]
    fn a_workflow_script_link_names_its_ratio_orchestration_or_says_it_cannot_run() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "imperium-workflow.toml",
            "iwc = \"1.2\"\nname = \"p\"\n[ratio.packages]\nsweep = \"orchestrations/sweep/main.ratio\"\n",
        );
        write(dir.path(), "AGENTS.md", "# Entry\n");
        write(dir.path(), "orchestrations/sweep/main.ratio", "");
        let script = "// A job.\nexport const meta = { name: 'job' }\nreturn 1\n";
        write(dir.path(), "workflows/sweep.js", script);
        write(dir.path(), "workflows/plain.js", script);
        write(dir.path(), "workflows/lib/x.js", script);
        write(dir.path(), "workflows/check.js", "console.log('checked')\n");
        write(
            dir.path(),
            "guides/a.md",
            "Run [sweep](../workflows/sweep.js), [rooted](${CLAUDE_PLUGIN_ROOT}/workflows/sweep.js) \
             or [plain](../workflows/plain.js#args).\n\
             Not [ordinary](../workflows/check.js), [missing](../workflows/none.js), \
             [nested](../workflows/lib/x.js), [other](../scripts/y.js) or \
             `[code](../workflows/plain.js)`.\n",
        );
        let index = ContextIndex::new(vec![Pack::load(dir.path()).unwrap()], dir.path());
        let ratio = "p:orchestrations/sweep/main.ratio) (the Ratio orchestration of this job; \
                     workflows/sweep.js is for another host and cannot run here)";
        assert_eq!(
            index.load("p:guides/a.md").unwrap(),
            format!(
                "Run [sweep]({ratio}, [rooted]({ratio} or [plain](workflows/plain.js) (a script for \
                 another host: it cannot run here, follow the written steps).\n\
                 Not [ordinary](p:workflows/check.js), [missing](p:workflows/none.js), \
                 [nested](p:workflows/lib/x.js), [other](p:scripts/y.js) or \
                 `[code](../workflows/plain.js)`.\n"
            )
        );
        assert!(index.load("p:orchestrations/sweep/main.ratio").is_ok());
        assert!(index.load("p:workflows/check.js").is_ok());
    }

    /// Issue #879: over the whole bundled pack, every link to a workflow script is served as the
    /// Ratio orchestration of its name, which loads, or with the note that it cannot run.
    #[test]
    fn no_bundled_text_is_served_with_a_bare_workflow_script_link() {
        let pack = bundled();
        let project = tempfile::tempdir().unwrap();
        let index = ContextIndex::new(vec![pack.clone()], project.path());
        let (mut ratio, mut without) = (0, 0);
        for file in markdown_files(&pack.root) {
            let served = match index.load(&format!("{}:{file}", pack.name)) {
                Ok(served) => served,
                // Withheld from every role, or a stub of a skill served as its own file.
                Err(LoadError::ClaudeOnly(_) | LoadError::NoSkills(_)) => continue,
                Err(error) => panic!("{file}: {error}"),
            };
            // An entry is served with its imports, which are judged as files of their own.
            let raw = std::fs::read_to_string(pack.root.join(&file)).unwrap();
            let names = script_links(&lane::redact(&raw));
            for link in served.lines().flat_map(text::links) {
                let script = link
                    .target
                    .starts_with(&format!("{}:workflows/", pack.name))
                    && link.target.ends_with(".js");
                assert!(!script, "{file} offers {} to load", link.target);
            }
            for name in names {
                let expected = match pack.ratio_packages().get(&name) {
                    Some(path) => {
                        ratio += 1;
                        let reference = format!("{}:{path}", pack.name);
                        index
                            .load(&reference)
                            .unwrap_or_else(|error| panic!("{reference}: {error}"));
                        format!("]({reference}{RATIO_NOTE}workflows/{name}.js")
                    }
                    None => {
                        without += 1;
                        format!("](workflows/{name}.js{NO_RUN_NOTE}")
                    }
                };
                assert!(served.contains(&expected), "{file}: {name}");
            }
            for (at, _) in served.match_indices(".js)") {
                let target = served[..at].rsplit("](").next().unwrap_or_default();
                if target.starts_with("workflows/") {
                    assert!(
                        served[at + ".js".len()..].starts_with(NO_RUN_NOTE),
                        "{file}: {target}.js has no note"
                    );
                }
            }
        }
        // The pack has both kinds; none found would mean the search is broken.
        assert!(ratio > 0 && without > 0, "{ratio} with, {without} without");
    }

    /// Issue #878: the skill loader writes the pack's folder for the plugin-root placeholder; no
    /// bundled skill is served with that folder in it, as the agent's tools cannot open it.
    #[test]
    fn no_bundled_skill_is_served_with_the_folder_of_the_pack() {
        let pack = bundled();
        let folder = pack.root.display().to_string();
        for file in markdown_files(&pack.root) {
            if !file.starts_with("skills/") {
                continue;
            }
            let raw = std::fs::read_to_string(pack.root.join(&file)).unwrap();
            if lane::claude_file(&raw) {
                continue;
            }
            let loaded = raw.replace("${CLAUDE_PLUGIN_ROOT}", &folder);
            let served = serve(&pack, ROOT, &file, &loaded);
            assert!(!served.contains(&folder), "{file}");
        }
    }
}
