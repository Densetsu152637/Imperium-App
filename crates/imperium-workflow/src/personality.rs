//! Root personalities (docs/08-agent-policy.md#personalities): Markdown files that set the tone
//! of the root agent's replies to the user. Subagents never get one.
//!
//! A personality id is a file stem, such as `marcus_aurelius`. It is looked up, first match
//! wins, in the user's local folder (`<config>/personalities/<id>.md`), then in each workflow
//! pack's `personalities/` folder, then in the built-in copy (the bundled pack, and failing that
//! the default personality compiled into the binary), so the default always resolves.

use std::path::{Path, PathBuf};

/// The personality used when `policy.personality` is unset, or names one that is not found.
pub const DEFAULT_PERSONALITY: &str = "marcus_aurelius";

/// The default personality's text, so it resolves without any pack on disk.
const BUILT_IN_DEFAULT: &str =
    include_str!("../../../policy/imperium-doctrine/personalities/marcus_aurelius.md");

/// The folder, inside a pack and inside the config folder, that holds personalities.
pub const FOLDER: &str = "personalities";

/// The largest voice profile that is read.
const VOICE_FILE_MAX: u64 = 16 * 1024;

/// Where a personality was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// `<config>/personalities/`, written by the user.
    Local,
    /// A workflow pack's `personalities/` folder; the pack's folder name.
    Pack(String),
    /// The bundled pack, or the copy compiled into the binary.
    BuiltIn,
}

impl Origin {
    /// `local`, `pack`, or `builtin`.
    pub fn kind(&self) -> &'static str {
        match self {
            Origin::Local => "local",
            Origin::Pack(_) => "pack",
            Origin::BuiltIn => "builtin",
        }
    }
}

/// A personality as listed: its id, display name, and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonalityInfo {
    pub id: String,
    /// The file's first heading, without a `Personality Profile:` prefix; the id otherwise.
    pub name: String,
    pub origin: Origin,
    /// A local personality that hides a pack or built-in one with the same id.
    pub overrides: bool,
}

/// A loaded personality.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Personality {
    pub info: PersonalityInfo,
    pub text: String,
}

impl Personality {
    /// The block appended to the root agent's system prompt, after its reply rules: the
    /// personality changes tone, never those rules or what is delivered.
    pub fn instructions(&self) -> String {
        format!(
            "Personality: Imperium has selected {name} as your voice with the user; it is \
             described below, so do not look for or load another personality from the workflow. \
             It sets only the tone of your replies to the user. The reply rules above still \
             hold, and code, commands, paths, commit messages, pull requests, documentation, and \
             tool inputs stay plain and professional. State a warning about a destructive action \
             or a security risk plainly first. Never pass the personality to subagents or put it \
             in a brief.\n\n<personality name=\"{name}\">\n{text}\n</personality>",
            name = self.info.name,
            text = self.text.trim(),
        )
    }
}

impl Personality {
    /// [`Personality::instructions`], then `voice` (the pack's voice-strength rules) as a last
    /// section. The frame's warnings-first and plain-deliverables rules come before it and
    /// still win. Blank `voice` adds nothing.
    pub fn instructions_with_voice(&self, voice: Option<&str>) -> String {
        let mut block = self.instructions();
        if let Some(voice) = voice.map(str::trim).filter(|voice| !voice.is_empty()) {
            block.push_str(
                "\n\nVoice strength: the rules below set how strongly the personality shows in \
                 your replies. They never override the warnings-first and plain-deliverables \
                 rules above.\n\n<voice-strength>\n",
            );
            block.push_str(voice);
            block.push_str("\n</voice-strength>");
        }
        block
    }
}

/// The result of resolving a `policy.personality` setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// `None` when personalities are turned off.
    pub personality: Option<Personality>,
    /// Why the setting was not used as written, such as an id that was not found.
    pub warning: Option<String>,
}

/// Whether a `policy.personality` value turns personalities off: empty or `none`.
pub fn is_off(setting: &str) -> bool {
    let setting = setting.trim();
    setting.is_empty() || setting.eq_ignore_ascii_case("none")
}

/// Whether `id` can name a personality file: letters, digits, `_`, and `-` only, so it never
/// reaches outside a personalities folder.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The places personalities are looked up, in precedence order.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    /// The user's config folder; its `personalities/` subfolder holds local personalities.
    pub config_dir: Option<PathBuf>,
    /// Workflow pack folders, in order; each may have a `personalities/` subfolder.
    pub packs: Vec<PathBuf>,
    /// The bundled pack, when it is on disk.
    pub built_in: Option<PathBuf>,
    /// Packs pinned from an update source, by source name, after `packs`. Their files must
    /// resolve inside the pack's folder, so a link in a pack cannot read another file.
    pub confined: Vec<(String, PathBuf)>,
}

/// Reads `path`; with a `root`, only if it resolves inside it.
fn read_text(path: &Path, root: Option<&Path>) -> std::io::Result<String> {
    let Some(root) = root else {
        return std::fs::read_to_string(path);
    };
    let real = path.canonicalize()?;
    if !real.starts_with(root.canonicalize()?) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the file resolves outside its pack",
        ));
    }
    std::fs::read_to_string(real)
}

impl Sources {
    /// Every personality folder with the origin it gives, in precedence order.
    fn folders(&self) -> Vec<(PathBuf, Origin, Option<PathBuf>)> {
        let mut folders = Vec::new();
        if let Some(config) = &self.config_dir {
            folders.push((config.join(FOLDER), Origin::Local, None));
        }
        for pack in &self.packs {
            let name = pack
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "workflow".into());
            folders.push((pack.join(FOLDER), Origin::Pack(name), None));
        }
        for (name, pack) in &self.confined {
            folders.push((
                pack.join(FOLDER),
                Origin::Pack(name.clone()),
                Some(pack.clone()),
            ));
        }
        if let Some(built_in) = &self.built_in {
            folders.push((built_in.join(FOLDER), Origin::BuiltIn, None));
        }
        folders
    }

    /// Every personality that can be selected, each id once (the one that wins), sorted by
    /// name. The default is always among them.
    pub fn list(&self) -> Vec<PersonalityInfo> {
        self.list_with_warnings(&mut Vec::new())
    }

    /// [`Sources::list`], pushing a warning for each local file that exists but cannot be read
    /// as UTF-8 text (it is still listed, under its id).
    pub fn list_with_warnings(&self, warnings: &mut Vec<String>) -> Vec<PersonalityInfo> {
        let mut found: Vec<PersonalityInfo> = Vec::new();
        for (folder, origin, root) in self.folders() {
            for id in ids_in(&folder, root.as_deref(), warnings) {
                if let Some(winner) = found.iter_mut().find(|info| info.id == id) {
                    if winner.origin == Origin::Local {
                        winner.overrides = true;
                    }
                    continue;
                }
                let path = folder.join(format!("{id}.md"));
                let name = match read_text(&path, root.as_deref()) {
                    Ok(text) => display_name(&text, &id),
                    Err(error) => {
                        if root.is_some() {
                            // A confined pack's file that resolves elsewhere is not offered.
                            continue;
                        }
                        if origin == Origin::Local {
                            warnings.push(unreadable_warning(&path, &error));
                        }
                        id.clone()
                    }
                };
                found.push(PersonalityInfo {
                    id,
                    name,
                    origin: origin.clone(),
                    overrides: false,
                });
            }
        }
        match found.iter_mut().find(|info| info.id == DEFAULT_PERSONALITY) {
            // A local file overrides the compiled-in default too.
            Some(info) if info.origin == Origin::Local => info.overrides = true,
            Some(_) => {}
            None => found.push(built_in_default().info),
        }
        found.sort_by_key(|info| info.name.to_lowercase());
        found
    }

    /// The pack's voice-strength rules: `personalities/voice.md` of the first workflow pack (in
    /// precedence order, the bundled one last) that has a readable, non-empty one. `None` when
    /// no pack does; that is not an error. A user's `<config>/personalities/` folder is not
    /// consulted: the rules belong to the pack.
    pub fn voice(&self) -> Option<String> {
        self.folders()
            .into_iter()
            .filter(|(_, origin, _)| *origin != Origin::Local)
            .find_map(|(folder, _, root)| {
                let text = read_text(&folder.join("voice.md"), root.as_deref()).ok()?;
                (!text.trim().is_empty()).then_some(text)
            })
    }

    /// The text of `<id>.voice.toml` from the first personality folder that has one, confined
    /// as the personality files are; `Err` says why the file found is not used.
    pub fn voice_file(&self, id: &str) -> Option<Result<String, String>> {
        if !is_valid_id(id) {
            return None;
        }
        for (folder, _, root) in self.folders() {
            let path = folder.join(format!("{id}.voice.toml"));
            let size = match std::fs::metadata(&path) {
                Ok(found) => found.len(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Some(Err(error.to_string())),
            };
            if size > VOICE_FILE_MAX {
                return Some(Err("the file is larger than 16 KiB".into()));
            }
            return Some(read_text(&path, root.as_deref()).map_err(|error| error.to_string()));
        }
        None
    }

    /// The personality with this id, from the first folder that has it.
    pub fn find(&self, id: &str) -> Option<Personality> {
        self.find_with_warnings(id, &mut Vec::new())
    }

    /// [`Sources::find`], pushing a warning when the local file for `id` exists but cannot be
    /// read as UTF-8 text, instead of silently falling through to a pack or built-in copy.
    pub fn find_with_warnings(&self, id: &str, warnings: &mut Vec<String>) -> Option<Personality> {
        if !is_valid_id(id) {
            return None;
        }
        let mut found: Option<Personality> = None;
        for (folder, origin, root) in self.folders() {
            // A reserved or unlinked file is not a personality in this folder.
            if !is_selectable(id, &linked_in(&folder, root.as_deref(), &mut Vec::new())) {
                continue;
            }
            let path = folder.join(format!("{id}.md"));
            let text = match read_text(&path, root.as_deref()) {
                Ok(text) => text,
                Err(error) => {
                    if origin == Origin::Local && error.kind() != std::io::ErrorKind::NotFound {
                        warnings.push(unreadable_warning(&path, &error));
                    }
                    continue;
                }
            };
            match &mut found {
                Some(winner) => {
                    if winner.info.origin == Origin::Local {
                        winner.info.overrides = true;
                    }
                    break;
                }
                None => {
                    found = Some(Personality {
                        info: PersonalityInfo {
                            id: id.to_string(),
                            name: display_name(&text, id),
                            origin,
                            overrides: false,
                        },
                        text,
                    });
                }
            }
        }
        match found {
            Some(personality) if personality.info.origin == Origin::Local => {
                // A local file overrides the compiled-in default too.
                let mut personality = personality;
                if id == DEFAULT_PERSONALITY {
                    personality.info.overrides = true;
                }
                Some(personality)
            }
            None if id == DEFAULT_PERSONALITY => Some(built_in_default()),
            other => other,
        }
    }

    /// Resolves a `policy.personality` value: off for empty or `none`; otherwise that
    /// personality, or the default with a warning when it is not found.
    pub fn select(&self, setting: &str) -> Selection {
        if is_off(setting) {
            return Selection {
                personality: None,
                warning: None,
            };
        }
        let id = setting.trim();
        let mut warnings = Vec::new();
        if let Some(personality) = self.find_with_warnings(id, &mut warnings) {
            return Selection {
                personality: Some(personality),
                warning: join_warnings(warnings),
            };
        }
        let fallback = self
            .find_with_warnings(DEFAULT_PERSONALITY, &mut warnings)
            .unwrap_or_else(built_in_default);
        warnings.insert(
            0,
            format!(
                "policy.personality \"{id}\" is not a listed personality (not found in {}/ or a workflow pack, or not linked by its catalogue); using {}",
                FOLDER, fallback.info.name
            ),
        );
        Selection {
            warning: join_warnings(warnings),
            personality: Some(fallback),
        }
    }
}

fn unreadable_warning(path: &Path, error: &std::io::Error) -> String {
    format!(
        "local personality file {} could not be read as UTF-8 text ({error}); ignoring it",
        path.display()
    )
}

fn join_warnings(mut warnings: Vec<String>) -> Option<String> {
    warnings.dedup();
    (!warnings.is_empty()).then(|| warnings.join("; "))
}

/// The default personality as compiled into the binary.
fn built_in_default() -> Personality {
    Personality {
        info: PersonalityInfo {
            id: DEFAULT_PERSONALITY.into(),
            name: display_name(BUILT_IN_DEFAULT, DEFAULT_PERSONALITY),
            origin: Origin::BuiltIn,
            overrides: false,
        },
        text: BUILT_IN_DEFAULT.into(),
    }
}

/// Folder files that are never personalities.
const RESERVED_STEMS: [&str; 3] = ["readme", "catalogue", "voice"];

/// Decodes `%XX` escapes in a link target.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The lowercase file stems a `catalogue.md` links, as `[text](stem.md)` Markdown links. A
/// link may carry a title (`x.md "T"`), angle brackets (`<x.md>`), percent-encoding, and an
/// anchor. Links to other folders (`../x.md`, absolute paths, URLs) are ignored.
fn catalogue_stems(text: &str) -> Vec<String> {
    let mut stems = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("](") {
        rest = &rest[at + 2..];
        let (target, consumed) = match rest.strip_prefix('<') {
            Some(inner) => match inner.find('>') {
                Some(end) => (&inner[..end], end + 2),
                None => break,
            },
            None => match rest.find(')') {
                Some(end) => (rest[..end].split_whitespace().next().unwrap_or(""), end),
                None => break,
            },
        };
        let target = percent_decode(target.split(['#', '?']).next().unwrap_or(""));
        let target = target.strip_prefix("./").unwrap_or(&target);
        if !target.contains(['/', '\\', ':'])
            && target.len() > 3
            && target[target.len() - 3..].eq_ignore_ascii_case(".md")
        {
            let stem = &target[..target.len() - 3];
            if is_valid_id(stem) {
                stems.push(stem.to_ascii_lowercase());
            }
        }
        rest = &rest[consumed.min(rest.len())..];
    }
    stems
}

/// The personalities a folder's `catalogue.md` links, lowercase; `None` when there is no
/// catalogue, or when it links nothing parsable (then the folder is not hidden, with a
/// warning).
fn linked_in(
    folder: &Path,
    root: Option<&Path>,
    warnings: &mut Vec<String>,
) -> Option<Vec<String>> {
    let text = read_text(&folder.join("catalogue.md"), root).ok()?;
    let stems = catalogue_stems(&text);
    if stems.is_empty() {
        warnings.push(format!(
            "{} links no personality; listing every file in the folder",
            folder.join("catalogue.md").display()
        ));
        return None;
    }
    Some(stems)
}

/// Whether a file stem can be a personality: not README, catalogue or voice, and linked by the
/// folder's catalogue when it has one.
fn is_selectable(stem: &str, linked: &Option<Vec<String>>) -> bool {
    let lower = stem.to_ascii_lowercase();
    is_valid_id(stem)
        && !RESERVED_STEMS.contains(&lower.as_str())
        && linked.as_ref().is_none_or(|linked| linked.contains(&lower))
}

/// The ids of the personality files in `folder`: `*.md` files with a valid stem, except the
/// README, catalogue and voice files; when `catalogue.md` links personalities, only those.
fn ids_in(folder: &Path, root: Option<&Path>, warnings: &mut Vec<String>) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let linked = linked_in(folder, root, warnings);
    let mut ids: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "md") {
                return None;
            }
            let stem = path.file_stem()?.to_str()?.to_string();
            is_selectable(&stem, &linked).then_some(stem)
        })
        .collect();
    ids.sort();
    ids
}

/// A personality's display name: its first `#` heading without a `Personality Profile:` or
/// `Personality:` prefix, else the id.
fn display_name(text: &str, id: &str) -> String {
    text.lines()
        .find_map(|line| line.strip_prefix("# "))
        .map(|heading| {
            let heading = heading.trim();
            heading
                .strip_prefix("Personality Profile:")
                .or_else(|| heading.strip_prefix("Personality:"))
                .unwrap_or(heading)
                .trim()
                .to_string()
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, id: &str, text: &str) {
        std::fs::create_dir_all(dir.join(FOLDER)).unwrap();
        std::fs::write(dir.join(FOLDER).join(format!("{id}.md")), text).unwrap();
    }

    fn voice_pack(voice: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "alpha", "# Alpha\n\nBe brief.\n");
        if let Some(voice) = voice {
            write(dir.path(), "voice", voice);
        }
        dir
    }

    fn sources_over(dirs: &[&tempfile::TempDir]) -> Sources {
        Sources {
            packs: dirs.iter().map(|dir| dir.path().to_path_buf()).collect(),
            ..Sources::default()
        }
    }

    #[test]
    fn the_voice_rules_come_from_the_first_pack_that_has_them() {
        let none = voice_pack(None);
        let first = voice_pack(Some("FIRST rules\n"));
        let second = voice_pack(Some("SECOND rules\n"));
        let sources = sources_over(&[&none, &first, &second]);
        assert_eq!(sources.voice().as_deref(), Some("FIRST rules\n"));
        assert_eq!(sources_over(&[&none]).voice(), None);
        assert_eq!(Sources::default().voice(), None);
        let blank = voice_pack(Some("  \n"));
        assert_eq!(sources_over(&[&blank]).voice(), None);
    }

    #[test]
    fn the_voice_rules_follow_the_frame_and_never_replace_it() {
        let pack = voice_pack(Some("# Voice\n\nVOICE-MARKER\n"));
        let sources = sources_over(&[&pack]);
        let personality = sources.find("alpha").unwrap();
        let block = personality.instructions_with_voice(sources.voice().as_deref());
        let frame = block.find("State a warning").expect("the frame");
        let text = block.find("Be brief.").expect("the personality");
        let voice = block.find("VOICE-MARKER").expect("the voice rules");
        assert!(frame < text && text < voice, "{block}");
        assert!(block.starts_with(&personality.instructions()));
        assert_eq!(
            personality.instructions_with_voice(None),
            personality.instructions()
        );
    }

    #[test]
    fn a_voice_file_is_not_a_personality() {
        let pack = voice_pack(Some("VOICE-MARKER\n"));
        let ids: Vec<String> = sources_over(&[&pack])
            .list()
            .into_iter()
            .map(|info| info.id)
            .collect();
        assert!(!ids.contains(&"voice".to_string()), "{ids:?}");
    }

    #[test]
    fn a_catalogue_limits_the_list_to_linked_personalities() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "alpha",
            "# Alpha
",
        );
        write(
            dir.path(),
            "beta",
            "# Beta
",
        );
        write(
            dir.path(),
            "stray",
            "# Stray
",
        );
        write(
            dir.path(),
            "README",
            "# Readme
",
        );
        write(
            dir.path(),
            "voice",
            "# Voice
",
        );
        write(
            dir.path(),
            "catalogue",
            "# Catalogue

- [Alpha](alpha.md)
- [Beta](./beta.md)
- [Voice](voice.md)
",
        );
        let sources = Sources {
            packs: vec![dir.path().to_path_buf()],
            ..Sources::default()
        };
        let ids: Vec<String> = sources.list().into_iter().map(|i| i.id).collect();
        assert!(ids.contains(&"alpha".into()) && ids.contains(&"beta".into()));
        for gone in ["stray", "catalogue", "voice", "README", "readme"] {
            assert!(!ids.contains(&gone.into()), "{gone} listed: {ids:?}");
        }
    }

    fn catalogue_pack(rows: &str, files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for file in files {
            write(
                dir.path(),
                file,
                &format!(
                    "# {file}
"
                ),
            );
        }
        write(dir.path(), "catalogue", rows);
        dir
    }

    fn ids_of(dir: &tempfile::TempDir) -> Vec<String> {
        ids_in(&dir.path().join(FOLDER), None, &mut Vec::new())
    }

    #[test]
    fn the_upstream_table_format_is_parsed() {
        let dir = catalogue_pack(
            "# Personality catalogue

| Personality | Archetype | Source |
| ----------- | --------- | ------ |
| [C-3PO](c_3po.md) | Anxious pessimist | Star Wars |
| [Captain Jack Sparrow](jack_sparrow.md) | Chaotic rogue | Pirates of the Caribbean |
",
            &["c_3po", "jack_sparrow", "gandalf", "voice"],
        );
        assert_eq!(ids_of(&dir), vec!["c_3po", "jack_sparrow"]);
    }

    #[test]
    fn catalogue_links_take_titles_brackets_encoding_anchors_and_any_case() {
        let dir = catalogue_pack(
            "[a](alpha.md \"Title\")
[b](<beta.md>)
[c](g%61mma.md)
[d](Delta.MD#top)
[e](#anchor)
[f](../outside.md)
[g](/abs.md)
[h](https://example.com/web.md)
",
            &[
                "alpha", "beta", "gamma", "delta", "outside", "abs", "web", "stray",
            ],
        );
        assert_eq!(ids_of(&dir), vec!["alpha", "beta", "delta", "gamma"]);
    }

    #[test]
    fn a_linked_but_missing_file_is_not_listed() {
        let dir = catalogue_pack(
            "[a](alpha.md)
[m](missing.md)
",
            &["alpha"],
        );
        assert_eq!(ids_of(&dir), vec!["alpha"]);
    }

    #[test]
    fn an_empty_catalogue_hides_nothing_and_warns() {
        let dir = catalogue_pack(
            "# Catalogue

Nothing yet.
",
            &["alpha", "beta", "voice"],
        );
        let mut warnings = Vec::new();
        let ids = ids_in(&dir.path().join(FOLDER), None, &mut warnings);
        assert_eq!(ids, vec!["alpha", "beta"]);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    #[test]
    fn find_refuses_voice_catalogue_and_unlinked_stems() {
        let dir = catalogue_pack(
            "[a](alpha.md)
",
            &["alpha", "stray", "voice"],
        );
        let sources = Sources {
            packs: vec![dir.path().to_path_buf()],
            ..Sources::default()
        };
        assert!(sources.find("alpha").is_some());
        for id in ["stray", "voice", "catalogue", "README"] {
            assert!(sources.find(id).is_none(), "{id} was loaded");
        }
        let selection = sources.select("voice");
        assert_eq!(selection.personality.unwrap().info.id, DEFAULT_PERSONALITY);
        assert!(selection.warning.unwrap().contains("policy.personality"));
    }

    #[test]
    fn without_a_catalogue_catalogue_and_voice_names_are_still_skipped() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "alpha",
            "# Alpha
",
        );
        write(
            dir.path(),
            "voice",
            "# Voice
",
        );
        assert_eq!(
            ids_in(&dir.path().join(FOLDER), None, &mut Vec::new()),
            vec!["alpha".to_string()]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_confined_pack_cannot_serve_a_personality_through_a_link() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.md"), "# Leak\n\nsecret\n").unwrap();
        let pack = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(pack.path().join("personalities")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.md"),
            pack.path().join("personalities/leak.md"),
        )
        .unwrap();
        std::fs::write(pack.path().join("personalities/ok.md"), "# Ok\n\nfine\n").unwrap();
        let sources = Sources {
            confined: vec![("acw".into(), pack.path().to_path_buf())],
            ..Sources::default()
        };
        assert!(sources.find("leak").is_none());
        let ok = sources.find("ok").unwrap();
        assert_eq!(ok.info.origin, Origin::Pack("acw".into()));
    }

    #[test]
    fn a_packs_voice_file_is_found_and_cannot_leave_the_pack() {
        let pack = tempfile::tempdir().unwrap();
        write(pack.path(), "a.voice", "x");
        let folder = pack.path().join(FOLDER);
        std::fs::write(folder.join("a.voice.toml"), "rate = 1.0").unwrap();
        let sources = Sources {
            confined: vec![("p".into(), pack.path().to_path_buf())],
            ..Sources::default()
        };
        assert_eq!(sources.voice_file("a"), Some(Ok("rate = 1.0".into())));
        assert_eq!(sources.voice_file("../a"), None);
        assert_eq!(sources.voice_file("b"), None);
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret");
        std::fs::write(&secret, "secret").unwrap();
        let link = folder.join("b.voice.toml");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&secret, &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&secret, &link);
        // Windows needs a right the test account may not have.
        if made.is_ok() {
            assert!(matches!(sources.voice_file("b"), Some(Err(_))));
        }
    }

    #[test]
    fn with_no_sources_the_default_is_marcus_aurelius() {
        let selection = Sources::default().select(DEFAULT_PERSONALITY);
        let personality = selection.personality.unwrap();
        assert_eq!(personality.info.id, "marcus_aurelius");
        assert_eq!(personality.info.name, "Marcus Aurelius");
        assert_eq!(personality.info.origin, Origin::BuiltIn);
        assert!(personality.text.contains("Stoic"));
        assert!(selection.warning.is_none());
        let instructions = personality.instructions();
        assert!(instructions.contains("<personality name=\"Marcus Aurelius\">"));
        assert!(instructions.contains("reply rules above still hold"));
        let list = Sources::default().list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, DEFAULT_PERSONALITY);
    }

    #[test]
    fn a_selected_pack_personality_resolves() {
        let pack = tempfile::tempdir().unwrap();
        write(
            pack.path(),
            "luxion",
            "# Personality Profile: Luxion\n\nDeadpan.\n",
        );
        let sources = Sources {
            packs: vec![pack.path().to_path_buf()],
            ..Sources::default()
        };
        let personality = sources.select("luxion").personality.unwrap();
        assert_eq!(personality.info.name, "Luxion");
        assert!(matches!(personality.info.origin, Origin::Pack(_)));
        assert!(personality.text.contains("Deadpan"));
    }

    #[test]
    fn a_local_personality_overrides_pack_and_built_in_ones() {
        let config = tempfile::tempdir().unwrap();
        let pack = tempfile::tempdir().unwrap();
        write(pack.path(), "luxion", "# Luxion\n\nPack voice.\n");
        write(config.path(), "luxion", "# My Luxion\n\nLocal voice.\n");
        write(
            config.path(),
            "marcus_aurelius",
            "# Marcus\n\nMy own Marcus.\n",
        );
        write(config.path(), "mine", "No heading.\n");
        let sources = Sources {
            config_dir: Some(config.path().to_path_buf()),
            packs: vec![pack.path().to_path_buf()],
            built_in: None,
            confined: Vec::new(),
        };
        let luxion = sources.find("luxion").unwrap();
        assert_eq!(luxion.info.origin, Origin::Local);
        assert!(luxion.info.overrides);
        assert!(luxion.text.contains("Local voice"));
        let marcus = sources.find(DEFAULT_PERSONALITY).unwrap();
        assert!(marcus.text.contains("My own Marcus") && marcus.info.overrides);

        let list = sources.list();
        let ids: Vec<_> = list.iter().map(|info| info.id.as_str()).collect();
        assert_eq!(ids, ["marcus_aurelius", "mine", "luxion"]);
        assert!(list.iter().all(|info| info.origin == Origin::Local));
        assert!(list[2].overrides && !list[1].overrides);
        assert_eq!(list[1].name, "mine");
    }

    #[test]
    fn an_unreadable_local_file_warns_instead_of_falling_back_silently() {
        let config = tempfile::tempdir().unwrap();
        let pack = tempfile::tempdir().unwrap();
        write(
            pack.path(),
            "luxion",
            "# Luxion

Pack voice.
",
        );
        std::fs::create_dir_all(config.path().join(FOLDER)).unwrap();
        std::fs::write(
            config.path().join(FOLDER).join("luxion.md"),
            [0xff, 0xfe, 0x00],
        )
        .unwrap();
        let sources = Sources {
            config_dir: Some(config.path().to_path_buf()),
            packs: vec![pack.path().to_path_buf()],
            built_in: None,
            confined: Vec::new(),
        };
        let selection = sources.select("luxion");
        let personality = selection.personality.unwrap();
        assert!(personality.text.contains("Pack voice"));
        assert!(selection.warning.unwrap().contains("luxion.md"));
        let mut warnings = Vec::new();
        sources.list_with_warnings(&mut warnings);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn none_or_empty_turns_personalities_off() {
        for setting in ["none", "None", "", "  "] {
            let selection = Sources::default().select(setting);
            assert!(selection.personality.is_none(), "{setting:?}");
            assert!(selection.warning.is_none());
        }
    }

    #[test]
    fn an_unknown_or_unsafe_id_warns_and_falls_back_to_the_default() {
        for setting in ["nobody", "../secret", "a/b"] {
            let selection = Sources::default().select(setting);
            assert_eq!(
                selection.personality.unwrap().info.id,
                DEFAULT_PERSONALITY,
                "{setting}"
            );
            let warning = selection.warning.unwrap();
            assert!(warning.contains(setting) && warning.contains("Marcus Aurelius"));
        }
    }

    #[test]
    fn the_bundled_pack_lists_marcus_aurelius_as_built_in() {
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
        let sources = Sources {
            built_in: Some(bundled),
            ..Sources::default()
        };
        let list = sources.list();
        assert!(list.len() > 10);
        let marcus = list
            .iter()
            .find(|info| info.id == DEFAULT_PERSONALITY)
            .unwrap();
        assert_eq!(marcus.name, "Marcus Aurelius");
        assert_eq!(marcus.origin, Origin::BuiltIn);
        assert!(
            !list
                .iter()
                .any(|info| info.id.eq_ignore_ascii_case("readme"))
        );
    }
}
