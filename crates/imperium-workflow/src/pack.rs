//! Workflow packs: a folder of Markdown instructions with an entry index (`AGENTS.md`) and an
//! optional `imperium-workflow.toml` manifest.
//!
//! Without a manifest the index is read by convention (IWC 1.0): each link in a list item of the
//! entry index is a candidate whose label (the words before the link plus its text) is its
//! trigger, and links to `AGENTS.<role>.md` are that role's files.
//!
//! IWC 1.1 adds the Imperium Doctrine layout, additively:
//!
//! - **Trigger tables.** A table in the entry index or a role file whose header has a `Load`
//!   column is an index: each row's first cell is a trigger, and its Load cell's links and skill
//!   names are the candidates. Links resolve against the folder of the file they are in and are
//!   normalised. Rows in the root role's files are for the root agent only; rows elsewhere serve
//!   every role. A Load cell that starts with `Never` names nothing to load.
//! - **Skills.** A pack's `skills/<name>/SKILL.md` folders are its skills, named
//!   `<prefix>:<name>` with the prefix from the manifest's `skills_prefix` or the pack's
//!   `.claude-plugin/plugin.json`. A Load cell naming `` skill `<prefix>:<name>` `` becomes the
//!   reference `skill:<prefix>:<name>`; a parenthesised section after it (`(Pickup)`) becomes the
//!   anchor, or names a supporting file (`(dispatch)` is `dispatch.md`).
//! - **Roles.** A file whose role line says `root`, a section marked `Root only`, a section an
//!   index row says is root only, the root role's own files, and a reference only the root's
//!   index lists are for the root agent only (see [`crate::ContextIndex::load_as`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::text::{self, links, terms};

mod links;
mod ratio;
mod scoped;
mod skills;
mod table;
mod version;

use scoped::ScopedFolder;
use skills::{plugin_name, qualify, read_skills};
pub(crate) use table::Row;
use table::{noted_root_sections, table_rows};
pub use version::newest_installed;

/// The manifest file a pack may carry.
const MANIFEST: &str = "imperium-workflow.toml";
/// The source name of skill references: `skill:<prefix>:<name>[/<file>][#anchor]`.
pub(crate) const SKILL: &str = "skill";

/// A file or section an agent may be asked to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// `<path>` or `<path>#<anchor>`, relative to the pack; or a skill of the pack,
    /// `skill:<name>[/<file>][#anchor]`.
    pub reference: String,
    /// What the index says it is for.
    pub label: String,
    /// The words the candidate is matched on.
    pub terms: BTreeSet<String>,
    /// Offered to the root agent only.
    pub root_only: bool,
}

/// A skill in the pack's `skills/` folder, as the index reads it. It is served through the
/// session's skill loader; the pack keeps its text only to match sections and role marks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackSkill {
    /// The bare name (front matter `name`, else the folder name).
    pub name: String,
    /// Its folder, relative to the pack: `skills/<folder>`.
    pub dir: String,
    /// `SKILL.md`.
    pub text: String,
    /// Other files in its folder, relative to it.
    pub files: Vec<String>,
}

/// A policy pack, read from its folder or from a snapshot of it.
#[derive(Debug, Clone)]
pub struct Pack {
    /// The pack's name.
    pub name: String,
    /// The pack's folder.
    pub root: PathBuf,
    /// The entry index, always loaded.
    pub entry: String,
    /// The Imperium host entry, when the pack specifies one or ships the legacy companion.
    pub host_entry: Option<String>,
    claude_entry: Option<String>,
    ratio_packages: BTreeMap<String, String>,
    /// Files every agent in a role must load.
    pub roles: BTreeMap<String, Vec<String>>,
    /// The files and sections the index offers beyond what each role must load.
    pub candidates: Vec<Candidate>,
    /// Whether the user configured this folder (`workflow.packs`): its `@` imports may then
    /// reach outside the pack. A bundled pack is not trusted.
    pub trusted: bool,
    /// The namespace of the pack's skills: the manifest's `skills_prefix`, else the name in
    /// `.claude-plugin/plugin.json`.
    pub skills_prefix: Option<String>,
    /// The release version in `.claude-plugin/plugin.json`.
    pub version: Option<String>,
    /// The skills in `skills/`.
    pub skills: Vec<PackSkill>,
    /// Problems worth telling the user about when the pack loads.
    pub warnings: Vec<String>,
    /// References an index offers to every role.
    pub(crate) shared: BTreeSet<String>,
    /// References only the root's index offers.
    pub(crate) root_refs: BTreeSet<String>,
    /// `<reference>#<anchor>` of sections an index row says are for the root agent only.
    pub(crate) root_sections: BTreeSet<String>,
}

#[derive(Deserialize, Default)]
struct Manifest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    entry: Option<String>,
    #[serde(default)]
    roles: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    skills_prefix: Option<String>,
    hosts: Option<Hosts>,
    #[serde(default)]
    ratio: ratio::Ratio,
}

impl Manifest {
    fn read(root: &Path, tree: &dyn Tree) -> Result<Self, PackError> {
        match tree.manifest(root)? {
            Some(text) => toml::from_str(&text).map_err(|error| {
                PackError::Manifest(root.join(MANIFEST).display().to_string(), error.to_string())
            }),
            None => Ok(Self::default()),
        }
    }

    /// The entry, host and role files the manifest names that are not files inside the pack.
    /// Ratio packages are checked where they are read; `local_paths` names files of the user's.
    fn missing_paths(&self, tree: &dyn Tree) -> Vec<String> {
        let hosts = self.hosts.iter().flat_map(|hosts| {
            [&hosts.imperium, &hosts.claude, &hosts.claude_code]
                .into_iter()
                .flatten()
        });
        self.entry
            .iter()
            .chain(hosts)
            .chain(self.roles.values().flatten())
            .filter(|path| {
                !text::resolve_link("", "", path).is_some_and(|resolved| {
                    tree.is_contained_file(resolved.split('#').next().unwrap_or_default())
                })
            })
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

#[derive(Deserialize)]
struct Hosts {
    imperium: Option<String>,
    claude: Option<String>,
    #[serde(rename = "claude-code")]
    claude_code: Option<String>,
}

/// Why a folder is not a loadable pack.
#[derive(Debug, thiserror::Error)]
pub enum PackError {
    /// The pack has no entry file; holds the pack's name and the entry file's name.
    #[error("{0} has no {1}")]
    NoEntry(String, String),
    /// The manifest could not be read or is invalid; holds the pack's name and the reason.
    #[error("{0}: {1}")]
    Manifest(String, String),
    /// The manifest names files the pack does not have, so none of the pack is used.
    #[error(
        "{manifest}: pack version {version} names missing files: {}; the pack is not active",
        .paths.join(", ")
    )]
    MissingPaths {
        manifest: String,
        version: String,
        paths: Vec<String>,
    },
}

/// Where a pack's files are read from: a folder, or a snapshot of one.
pub(crate) trait Tree {
    /// A file's text, by `/`-separated path relative to the pack.
    fn read(&self, path: &str) -> Option<String>;
    fn manifest(&self, _root: &Path) -> Result<Option<String>, PackError> {
        Ok(self.read(MANIFEST))
    }
    fn is_file(&self, path: &str) -> bool;
    /// Whether a normalized relative path names a file within this tree.
    fn is_contained_file(&self, path: &str) -> bool {
        self.is_file(path)
    }
    /// The names of the entries directly in `dir`, sorted.
    fn children(&self, dir: &str) -> Vec<String>;
}

struct Folder<'a>(&'a Path);

impl Tree for Folder<'_> {
    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.0.join(path)).ok()
    }

    fn is_file(&self, path: &str) -> bool {
        self.0.join(path).is_file()
    }

    fn is_contained_file(&self, path: &str) -> bool {
        let Ok(root) = std::fs::canonicalize(self.0) else {
            return false;
        };
        std::fs::canonicalize(self.0.join(path))
            .is_ok_and(|file| file.starts_with(&root) && file.is_file())
    }

    fn children(&self, dir: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.0.join(dir))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Pack {
    /// Reads the pack in `root`.
    pub fn load(root: &Path) -> Result<Self, PackError> {
        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "workflow".into());
        Self::read(root, name, &Folder(root))
    }

    /// Reads an explicitly selected local pack without following paths outside its root.
    ///
    /// The returned pack retains the usual import containment rules. An existing manifest
    /// must be readable and valid, even if the pack would otherwise load by convention.
    pub fn load_local_checked(root: &Path) -> Result<Self, PackError> {
        let canonical = std::fs::canonicalize(root)
            .map_err(|error| PackError::Manifest(root.display().to_string(), error.to_string()))?;
        let folder = ScopedFolder(&canonical);
        folder.validate_agents()?;
        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "workflow".into());
        Self::read(&canonical, name, &folder)
    }

    /// The pack marked as configured by the user.
    pub fn trusted(mut self) -> Self {
        self.trusted = true;
        self
    }

    /// The declared Ratio package names and their normalized paths relative to this pack.
    pub fn ratio_packages(&self) -> &BTreeMap<String, String> {
        &self.ratio_packages
    }

    /// Reads a pack from `tree`, named `default_name` unless its manifest names it.
    pub(crate) fn read(
        root: &Path,
        default_name: String,
        tree: &dyn Tree,
    ) -> Result<Self, PackError> {
        let manifest = Manifest::read(root, tree)?;
        let version = version::plugin_version(tree);
        let version_name = version.as_deref().unwrap_or("unknown");
        let missing = manifest.missing_paths(tree);
        if !missing.is_empty() {
            return Err(PackError::MissingPaths {
                manifest: root.join(MANIFEST).display().to_string(),
                version: version_name.to_string(),
                paths: missing,
            });
        }
        let entry = manifest.entry.unwrap_or_else(|| "AGENTS.md".into());
        let index = tree
            .read(&entry)
            .ok_or_else(|| PackError::NoEntry(root.display().to_string(), entry.clone()))?;
        let (host_entry, claude_entry) = match manifest.hosts {
            Some(hosts) => (hosts.imperium, hosts.claude_code.or(hosts.claude)),
            None => (tree.is_file("CLAUDE.md").then(|| "CLAUDE.md".into()), None),
        };
        let host_entry = host_entry.filter(|host| host != &entry);
        let claude_entry =
            claude_entry.filter(|claude| claude != &entry && host_entry.as_ref() != Some(claude));
        let mut pack = Pack {
            name: manifest.name.unwrap_or(default_name),
            root: root.to_path_buf(),
            entry: entry.clone(),
            host_entry,
            claude_entry,
            ratio_packages: manifest.ratio.package_paths(root, tree).map_err(
                |error| match error {
                    PackError::Manifest(manifest, reason) => PackError::Manifest(
                        manifest,
                        format!("{reason} (pack version {version_name})"),
                    ),
                    other => other,
                },
            )?,
            roles: manifest.roles,
            candidates: Vec::new(),
            trusted: false,
            skills_prefix: manifest
                .skills_prefix
                .map(|prefix| prefix.trim().to_string())
                .filter(|prefix| !prefix.is_empty())
                .or_else(|| plugin_name(tree)),
            version,
            skills: read_skills(tree),
            warnings: Vec::new(),
            shared: BTreeSet::new(),
            root_refs: BTreeSet::new(),
            root_sections: BTreeSet::new(),
        };
        // Index entries are list items; links in prose paragraphs are references, not triggers.
        let items = index.lines().filter(|line| {
            let line = line.trim_start();
            line.starts_with("- ") || line.starts_with("* ")
        });
        let base = parent(&entry);
        let mut rows = Vec::new();
        for line in items {
            for link in links(line) {
                if link.target.starts_with('#') {
                    continue;
                }
                let Some(target) = text::resolve_link(base, &entry, &link.target) else {
                    continue;
                };
                let path = target.split('#').next().unwrap_or_default();
                if !tree.is_file(path) {
                    continue;
                }
                if let Some(role) = role_of(path) {
                    let files = pack.roles.entry(role).or_default();
                    if !files.contains(&path.to_string()) {
                        files.push(path.to_string());
                    }
                }
                let lead = link
                    .lead
                    .trim()
                    .trim_start_matches(['-', '*', ';', ',', '.'])
                    .trim();
                let label = format!("{} {}", lead.trim_end_matches(':'), link.text)
                    .trim()
                    .to_string();
                let root_only = label.to_lowercase().starts_with("root only");
                pack.push(target, label, root_only);
            }
        }
        // Trigger tables: the entry index's serve every role, a role file's serve its role
        // (the root's only the root, every other role's all roles).
        let mut tables = 0;
        let mut indexes: Vec<(String, String, bool)> = vec![(entry.clone(), index.clone(), false)];
        let mut seen = BTreeSet::from([entry.clone()]);
        for (role, files) in &pack.roles {
            for file in files {
                if seen.insert(file.clone())
                    && let Some(text) = tree.read(file)
                {
                    indexes.push((file.clone(), text, role == "root"));
                }
            }
        }
        for (file, text, root_only) in indexes {
            for row in table_rows(&text) {
                tables += 1;
                rows.push((file.clone(), row, root_only));
            }
        }
        for (file, row, root_only) in rows {
            pack.add_row(&file, &row, root_only, tree);
        }
        pack.finish(tree, tables > 0);
        Ok(pack)
    }

    /// Adds a list-item candidate unless one has its reference already.
    fn push(&mut self, reference: String, label: String, root_only: bool) {
        let reference = self.normalise(&reference);
        if self.candidates.iter().any(|c| c.reference == reference) {
            return;
        }
        self.candidates.push(Candidate {
            terms: terms(&label),
            reference,
            label,
            root_only,
        });
    }

    /// The candidates of one trigger-table row in `file`.
    fn add_row(&mut self, file: &str, row: &Row, root_only: bool, tree: &dyn Tree) {
        if row.load.trim_start().to_lowercase().starts_with("never") {
            return;
        }
        let base = parent(file);
        let mut references = Vec::new();
        let mut names = Vec::new();
        let mut words = vec![row.trigger.clone()];
        for link in links(&row.load) {
            let Some(target) = text::resolve_link(base, file, &link.target) else {
                continue;
            };
            if !tree.is_file(target.split('#').next().unwrap_or_default()) {
                continue;
            }
            names.push(link.text.clone());
            words.push(link.text);
            references.push(self.normalise(&target));
        }
        for mention in text::skill_mentions(&row.load) {
            let Some(skill) = self.skill_named(&mention.name) else {
                continue;
            };
            let skill = skill.clone();
            names.push(mention.name.clone());
            words.push(skill.name.clone());
            for (file, anchor) in qualify(&skill, mention.qualifier.as_deref()) {
                references.push(self.skill_reference(
                    &skill.name,
                    file.as_deref(),
                    anchor.as_deref(),
                ));
            }
        }
        if references.is_empty() {
            return;
        }
        let label = format!(
            "{}: {}",
            row.trigger.trim_end_matches(':'),
            names.join(", ")
        );
        let wanted = terms(&words.join(" "));
        for cell in std::iter::once(&row.load).chain(&row.notes) {
            for noted in noted_root_sections(cell) {
                for reference in &references {
                    let base = reference.split('#').next().unwrap_or_default();
                    let Some(text) = self.target_text(base, tree) else {
                        continue;
                    };
                    for section in text::sections(&text) {
                        let heading = terms(&section.heading);
                        if section.level >= 2 && text::overlap(&noted, &heading) == noted.len() {
                            self.root_sections
                                .insert(format!("{base}#{}", section.anchor));
                        }
                    }
                }
            }
        }
        for reference in references {
            if self
                .candidates
                .iter()
                .any(|c| c.reference == reference && c.label == label)
            {
                continue;
            }
            self.candidates.push(Candidate {
                reference,
                label: label.clone(),
                terms: wanted.clone(),
                root_only,
            });
        }
    }

    /// Settles which candidates only the root is offered, and warns about a pack that looks
    /// like the Doctrine layout but yields no triggered items.
    fn finish(&mut self, tree: &dyn Tree, tables: bool) {
        let role_files: BTreeSet<String> = self.roles.values().flatten().cloned().collect();
        let is_role =
            |reference: &str| role_files.contains(reference.split('#').next().unwrap_or_default());
        // A candidate pointing into a role file is that role's; it is offered to no one else.
        for candidate in &self.candidates {
            if is_role(&candidate.reference) {
                continue;
            }
            if candidate.root_only {
                self.root_refs.insert(candidate.reference.clone());
            } else {
                self.shared.insert(candidate.reference.clone());
            }
        }
        let decided: Vec<bool> = self
            .candidates
            .iter()
            .map(|candidate| {
                let base = candidate.reference.split('#').next().unwrap_or_default();
                let text = self.target_text(base, tree);
                self.root_only(&candidate.reference, text.as_deref())
                    .is_some()
            })
            .collect();
        for (candidate, root_only) in self.candidates.iter_mut().zip(decided) {
            candidate.root_only = root_only;
        }
        let stubs = self.candidates.iter().any(|candidate| {
            !candidate.reference.starts_with("skill:")
                && tree
                    .read(candidate.reference.split('#').next().unwrap_or_default())
                    .is_some_and(|text| text.contains("Moved to skill `"))
        });
        let shaped = !self.skills.is_empty() || tables || stubs;
        let triggered = self
            .candidates
            .iter()
            .any(|candidate| !is_role(&candidate.reference));
        if shaped && !triggered {
            self.warnings.push(format!(
                "workflow pack {} looks like the Imperium Doctrine layout (a skills folder, \
                 trigger tables or moved-to-skill stubs) but its index yields only role files, so \
                 no instructions are matched to tasks; check its entry index and role files \
                 against the IWC 1.1 layout",
                self.name
            ));
        }
    }

    /// Why `reference` is for the root agent only, if it is. `text` is the text of the file or
    /// skill file it points into, when it can be read.
    ///
    /// The reference is first put in the form the index keeps ([`Self::normalise`]), and every
    /// comparison ignores case, so another spelling of the same file or section (the skill's
    /// `SKILL.md` named after it, the skill's folder path in the pack, another case) is judged as
    /// the index's own. A reference is for the root only when it is marked so; when the index
    /// offers exactly it to the root only; or when the index offers the file or skill it is part
    /// of to the root only, and does not offer exactly it to every role.
    pub(crate) fn root_only(&self, reference: &str, text: Option<&str>) -> Option<&'static str> {
        let reference = self.normalise(reference);
        let (base, anchor) = reference
            .split_once('#')
            .unwrap_or((reference.as_str(), ""));
        if !anchor.is_empty() {
            let marked = holds(&self.root_sections, &reference)
                || text.is_some_and(|text| {
                    text::sections(text).iter().any(|section| {
                        section.anchor.eq_ignore_ascii_case(anchor) && text::root_section(section)
                    })
                });
            if marked {
                return Some("the section is marked for the root agent only");
            }
        }
        if holds(&self.shared, &reference) {
            return None;
        }
        // The reference itself, then its file (no anchor), then the skill it is in.
        let skill = base
            .strip_prefix("skill:")
            .map(|rest| format!("skill:{}", rest.split('/').next().unwrap_or_default()));
        // A skill's other file that declares itself shared is not the root's with its skill.
        let shared_file = skill.as_deref().is_some_and(|skill| skill != base)
            && text.is_some_and(text::shared_file);
        let parts = std::iter::once(reference.as_str())
            .chain((base != reference).then_some(base))
            .chain(
                skill
                    .as_deref()
                    .filter(|skill| *skill != base && !shared_file),
            );
        for (at, part) in parts.enumerate() {
            if holds(&self.root_refs, part) && (at == 0 || !holds(&self.shared, part)) {
                return Some("only the root agent's index lists it");
            }
        }
        let has = |files: &Vec<String>| files.iter().any(|file| file.eq_ignore_ascii_case(base));
        let other_roles = self
            .roles
            .iter()
            .filter(|(role, _)| role.as_str() != "root")
            .any(|(_, files)| has(files));
        if self.roles.get("root").is_some_and(has) && !other_roles {
            return Some("it is the root agent's role file");
        }
        if text.is_some_and(text::root_file) {
            return Some("the file is for the root agent only");
        }
        None
    }

    /// Whether a section of the text `base` (a reference without anchor) points at is for the
    /// root agent only: marked so, noted so by an index row, or listed by the root's index alone
    /// (and not offered to every role). Such sections are left out of what another role is
    /// served.
    pub(crate) fn root_section_of(&self, base: &str, section: &text::Section) -> bool {
        let reference = format!("{}#{}", self.normalise(base), section.anchor);
        text::root_section(section)
            || holds(&self.root_sections, &reference)
            || (holds(&self.root_refs, &reference) && !holds(&self.shared, &reference))
    }

    /// A reference (without the pack's name) in the form the index keeps: a skill's `SKILL.md`
    /// named after the skill (`skill:<name>/SKILL.md`) is the skill (`skill:<name>`), and a path
    /// into a skill's folder is that skill's reference (`skills/<dir>/SKILL.md#a` is
    /// `skill:<name>#a`, `skills/<dir>/<file>` is `skill:<name>/<file>`). Backslashes are
    /// slashes, and empty or `.` path parts are dropped.
    pub(crate) fn normalise(&self, reference: &str) -> String {
        let (base, anchor) = reference.split_once('#').unwrap_or((reference, ""));
        let tidy = |path: &str| {
            path.split(['/', '\\'])
                .filter(|part| !part.is_empty() && *part != ".")
                .collect::<Vec<_>>()
                .join("/")
        };
        let base = match base.strip_prefix("skill:") {
            Some(rest) => {
                let rest = tidy(rest);
                match rest.split_once('/') {
                    Some((name, file)) if file.eq_ignore_ascii_case("SKILL.md") => {
                        format!("skill:{name}")
                    }
                    _ => format!("skill:{rest}"),
                }
            }
            None => {
                let path = tidy(base);
                let in_skill = self.skills.iter().find_map(|skill| {
                    let dir = path.get(..skill.dir.len())?;
                    let file = path.get(skill.dir.len()..)?.strip_prefix('/')?;
                    dir.eq_ignore_ascii_case(&skill.dir)
                        .then_some((skill, file))
                });
                match in_skill {
                    Some((skill, file)) => self.skill_reference(
                        &skill.name,
                        (!file.eq_ignore_ascii_case("SKILL.md")).then_some(file),
                        None,
                    ),
                    None => path,
                }
            }
        };
        if anchor.is_empty() {
            base
        } else {
            format!("{base}#{anchor}")
        }
    }

    pub(crate) fn claude_entry(&self, path: &str) -> bool {
        self.claude_entry
            .as_deref()
            .is_some_and(|entry| path.eq_ignore_ascii_case(entry))
    }

    /// The text a reference (no anchor) points at, from the pack's files: a file, a skill's
    /// `SKILL.md`, or a skill's supporting file.
    pub(crate) fn target_text(&self, base: &str, tree: &dyn Tree) -> Option<String> {
        match base.strip_prefix("skill:") {
            Some(rest) => {
                let (name, file) = match rest.split_once('/') {
                    Some((name, file)) => (name, Some(file)),
                    None => (rest, None),
                };
                let skill = self.skill_named(name)?;
                match file {
                    None => Some(skill.text.clone()),
                    Some(file) => tree.read(&format!("{}/{file}", skill.dir)),
                }
            }
            None => tree.read(base),
        }
    }

    /// The text a reference (no anchor) points at, read from the pack's folder.
    pub(crate) fn read_target(&self, base: &str) -> Option<String> {
        self.target_text(base, &Folder(&self.root))
    }

    /// Reads a target from the pack with containment checks, including a skill's main file.
    pub(crate) fn read_local_target(&self, base: &str) -> Option<String> {
        let root = std::fs::canonicalize(&self.root).ok()?;
        let folder = ScopedFolder(&root);
        if base.starts_with("skill:") && !base.contains('/') {
            self.target_text(&format!("{base}/SKILL.md"), &folder)
        } else {
            self.target_text(base, &folder)
        }
    }

    /// The pack's skill a full name (`<prefix>:<name>`, or a bare name when the pack has no
    /// prefix) names, case ignored (so a name in another case is still judged as the skill's).
    pub(crate) fn skill_named(&self, name: &str) -> Option<&PackSkill> {
        let bare = match (&self.skills_prefix, name.split_once(':')) {
            (Some(prefix), Some((given, bare))) if given.eq_ignore_ascii_case(prefix) => bare,
            (None, None) => name,
            _ => return None,
        };
        self.skills
            .iter()
            .find(|skill| skill.name == bare)
            .or_else(|| {
                self.skills
                    .iter()
                    .find(|skill| skill.name.eq_ignore_ascii_case(bare))
            })
    }

    /// A skill's full name: `<prefix>:<name>`, or the bare name.
    pub fn skill_full_name(&self, bare: &str) -> String {
        match &self.skills_prefix {
            Some(prefix) => format!("{prefix}:{bare}"),
            None => bare.to_string(),
        }
    }

    /// `skill:<full name>[/<file>][#anchor]`.
    fn skill_reference(&self, bare: &str, file: Option<&str>, anchor: Option<&str>) -> String {
        let mut reference = format!("{SKILL}:{}", self.skill_full_name(bare));
        if let Some(file) = file {
            reference.push('/');
            reference.push_str(file);
        }
        if let Some(anchor) = anchor {
            reference.push('#');
            reference.push_str(anchor);
        }
        reference
    }

    /// Whether a section of `path` is a stub, and the skill reference it stands for: a whole
    /// file whose only content is `Moved to skill ...` is served as the skill, a section as the
    /// skill's section with the same heading (or the whole skill when it has none).
    pub(crate) fn stub_target(&self, text: &str, anchor: &str) -> Option<String> {
        let stub = if anchor.is_empty() {
            text.to_string()
        } else {
            text::sections(text)
                .into_iter()
                .find(|section| section.anchor == anchor)?
                .text
        };
        let (name, file) = text::moved_to(&stub)?;
        let skill = self.skill_named(&name)?;
        if file.is_some() || anchor.is_empty() {
            let file = file.filter(|file| skill.files.contains(file));
            return Some(self.skill_reference(&skill.name, file.as_deref(), None));
        }
        let has = text::sections(&skill.text)
            .iter()
            .any(|section| section.anchor == anchor);
        Some(self.skill_reference(&skill.name, None, has.then_some(anchor)))
    }
}

/// Whether `set` holds `key`, case ignored: on a filesystem that ignores case, another case
/// reads the same file.
fn holds(set: &BTreeSet<String>, key: &str) -> bool {
    set.contains(key)
        || set
            .iter()
            .any(|item| item.to_lowercase() == key.to_lowercase())
}

/// The folder of a `/`-separated path, `""` at the pack root.
fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The folder of the Imperium adapter pack, bundled beside the default pack.
pub const ADAPTER: &str = "imperium-adapter";

/// The bundled packs, from the default pack's folder: that pack, then the Imperium adapter pack
/// beside it when that folder has an entry index. Both stand in together when nothing is listed
/// or pinned.
pub fn bundled_with_adapter(pack: PathBuf) -> Vec<PathBuf> {
    let adapter = pack
        .parent()
        .map(|parent| parent.join(ADAPTER))
        .filter(|adapter| adapter.join("AGENTS.md").is_file());
    let mut packs = vec![pack];
    packs.extend(adapter);
    packs
}

/// Roles the convention recognises: `workflows/AGENTS.leaf.md` is the `leaf` role's file.
/// Other `AGENTS.<name>.md` files (such as debugging) are ordinary triggered workflows.
pub const ROLES: [&str; 3] = ["root", "manager", "leaf"];

fn role_of(path: &str) -> Option<String> {
    let file = Path::new(path).file_name()?.to_str()?;
    let role = file.strip_prefix("AGENTS.")?.strip_suffix(".md")?;
    ROLES.contains(&role).then(|| role.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample_pack() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("workflows")).unwrap();
        std::fs::create_dir_all(root.join("guides")).unwrap();
        std::fs::write(
            root.join("AGENTS.md"),
            "# Agent instructions\n\n## Workflows\n\n\
             - Root: [Responsibilities and reporting](workflows/AGENTS.root.md).\n\
             - Bounded delegated execution: [Leaf](workflows/AGENTS.leaf.md).\n\
             - Incorrect behavior or incidents: [Debugging](workflows/AGENTS.debugging.md).\n\
             - Acceptance evidence: [Validation](guides/validation.md#shared-validation-rules).\n\
             - Local edits/Git mutations: [Git usage](guides/git-usage.md); pushes/PRs/merges: [Publication](guides/git-publication.md).\n\
             - Missing: [Gone](guides/missing.md). External: [Site](https://example.com).\n",
        )
        .unwrap();
        for file in ["AGENTS.root.md", "AGENTS.leaf.md", "AGENTS.debugging.md"] {
            std::fs::write(
                root.join("workflows").join(file),
                format!("# {file}\n\nbody\n"),
            )
            .unwrap();
        }
        std::fs::write(
            root.join("guides/validation.md"),
            "# Validation\n\nintro\n\n## Shared validation rules\n\nRun the checks.\n\n## Other\n\nmore\n",
        )
        .unwrap();
        std::fs::write(root.join("guides/git-usage.md"), "# Git usage\n").unwrap();
        std::fs::write(root.join("guides/git-publication.md"), "# Publication\n").unwrap();
        dir
    }

    /// The synthetic Doctrine-shaped pack under `tests/fixtures/policy/doctrine` (trimmed copies of
    /// Imperium Doctrine files, MIT).
    pub(crate) fn doctrine_fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/policy/doctrine")
    }

    #[test]
    fn convention_packs_index_links_and_roles() {
        let dir = sample_pack();
        let pack = Pack::load(dir.path()).unwrap();
        assert_eq!(pack.entry, "AGENTS.md");
        assert_eq!(pack.roles["root"], ["workflows/AGENTS.root.md"]);
        assert_eq!(pack.roles["leaf"], ["workflows/AGENTS.leaf.md"]);
        let labels: Vec<_> = pack.candidates.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Root Responsibilities and reporting",
                "Bounded delegated execution Leaf",
                "Incorrect behavior or incidents Debugging",
                "Acceptance evidence Validation",
                "Local edits/Git mutations Git usage",
                "pushes/PRs/merges Publication",
            ]
        );
        assert_eq!(
            pack.candidates[3].reference,
            "guides/validation.md#shared-validation-rules"
        );
        assert!(pack.warnings.is_empty() && pack.skills.is_empty());
    }

    #[test]
    fn manifests_name_the_pack_and_add_roles() {
        let dir = sample_pack();
        std::fs::write(
            dir.path().join("imperium-workflow.toml"),
            "iwc = \"1.0\"\nname = \"acw\"\n[roles]\ntester = [\"guides/validation.md\"]\n",
        )
        .unwrap();
        let pack = Pack::load(dir.path()).unwrap();
        assert_eq!(pack.name, "acw");
        assert_eq!(pack.roles["tester"], ["guides/validation.md"]);
        assert!(Pack::load(&dir.path().join("workflows")).is_err());
    }

    fn candidate<'a>(pack: &'a Pack, reference: &str) -> Vec<&'a Candidate> {
        pack.candidates
            .iter()
            .filter(|c| c.reference == reference)
            .collect()
    }

    #[test]
    fn table_rows_become_candidates_with_normalised_links_and_skills() {
        let pack = Pack::load(&doctrine_fixture()).unwrap();
        assert_eq!(pack.skills_prefix.as_deref(), Some("doctrine"));
        assert_eq!(pack.roles["root"], ["workflows/AGENTS.root.md"]);
        assert_eq!(pack.roles["leaf"], ["workflows/AGENTS.leaf.md"]);
        // A leaf-index link relative to workflows/ is normalised to the pack root.
        let validation = candidate(&pack, "guides/validation.md#shared-validation-rules");
        assert!(
            validation.iter().any(|c| c.label
                == "Running checks or reporting results: shared validation rules"
                && !c.root_only),
            "{validation:?}"
        );
        // A skill in a Load cell is a skill reference; the label is the trigger and the name.
        let debugging = candidate(&pack, "skill:doctrine:debugging");
        assert_eq!(debugging.len(), 1, "{:?}", pack.candidates);
        assert_eq!(
            debugging[0].label,
            "Incorrect behavior or incidents: doctrine:debugging"
        );
        assert!(debugging[0].terms.contains("debugging") && !debugging[0].root_only);
        // Parenthesised sections become anchors: several, and by the heading the words start with.
        assert!(!candidate(&pack, "skill:doctrine:ci-and-hardware#ci-first-checks").is_empty());
        assert!(!candidate(&pack, "skill:doctrine:ci-and-hardware#parallel-ci").is_empty());
        assert!(!candidate(&pack, "skill:doctrine:research/dispatch.md").is_empty());
        let root_only = |reference: &str| {
            let found = candidate(&pack, reference);
            assert!(!found.is_empty(), "{reference}: {:?}", pack.candidates);
            found.iter().all(|c| c.root_only)
        };
        // The leaf's Load cell that says Never offers nothing: only the root's row names it.
        assert!(root_only("skill:doctrine:git-publication"));
        // Owner-index rows are the root's; a section both indexes list is everyone's.
        assert!(root_only("workflows/root-dispatch.md#agent-pool"));
        assert!(root_only("skill:doctrine:recovery#context-recovery"));
        assert!(!root_only("skill:doctrine:recovery#stalls-and-recovery"));
        // A row note marks the skill's ceiling section root only.
        assert!(
            pack.root_sections
                .contains("skill:doctrine:security-assessment#specialized-capability-ceiling")
        );
        assert!(pack.warnings.is_empty(), "{:?}", pack.warnings);
    }

    #[test]
    fn a_doctrine_shaped_pack_with_only_role_candidates_is_warned_about() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("workflows")).unwrap();
        std::fs::create_dir_all(root.join("skills/debugging")).unwrap();
        std::fs::write(
            root.join("AGENTS.md"),
            "# Index\n\n- Leaf: [leaf entrance](workflows/AGENTS.leaf.md)\n",
        )
        .unwrap();
        std::fs::write(
            root.join("workflows/AGENTS.leaf.md"),
            "# Leaf\n\n| When | What |\n| --- | --- |\n| Bugs | skill `x:debugging` |\n",
        )
        .unwrap();
        std::fs::write(
            root.join("skills/debugging/SKILL.md"),
            "---\nname: debugging\ndescription: Debug.\n---\n# Debugging\n",
        )
        .unwrap();
        let pack = Pack::load(root).unwrap();
        assert_eq!(pack.warnings.len(), 1, "{:?}", pack.candidates);
        assert!(pack.warnings[0].contains("yields only role files"));
    }

    #[test]
    fn stubs_point_at_their_skill_or_its_section() {
        let pack = Pack::load(&doctrine_fixture()).unwrap();
        let text = pack.read_target("guides/validation.md").unwrap();
        assert_eq!(
            pack.stub_target(&text, "shared-hardware-tests").as_deref(),
            Some("skill:doctrine:ci-and-hardware#shared-hardware-tests")
        );
        assert_eq!(pack.stub_target(&text, "shared-validation-rules"), None);
        assert_eq!(pack.stub_target(&text, ""), None);
        let whole = pack.read_target("workflows/AGENTS.debugging.md").unwrap();
        assert_eq!(
            pack.stub_target(&whole, "").as_deref(),
            Some("skill:doctrine:debugging")
        );
    }
}
