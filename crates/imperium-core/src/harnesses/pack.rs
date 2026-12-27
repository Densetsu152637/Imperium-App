//! `pack:<pack>/<package>`: the Ratio packages a workflow pack lists under `ratio.packages`
//! (WF-ENG/PACK).
//!
//! A pack package is compiled from the pack alone: its `user:<sibling>` imports resolve to the
//! same pack's package of that name, never to the user's folder or a shipped one. It runs only
//! once the user has approved its closure hash (the hash of everything it compiled from), kept
//! in the daemon's data folder; a changed file is a new hash and asks again. Nothing a pack, a
//! project or an environment says can approve it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use imperium_engine::ratio::lang::{
    self, PackageId, PackageName, Registry, RegistryError, RelPath, Source,
};
use imperium_workflow::Pack;

use super::{DiskPackage, Resolved, Sources, compiled, is_link};

/// The approvals file, under the guarded workflow-runs folder of the daemon's data folder
/// (`imperium workflow approve` writes it).
pub const APPROVALS_FILE: &str = "workflow-runs/pack-approvals.json";

/// One pack's Ratio packages: name to the entry file, relative to the pack's folder.
#[derive(Debug, Clone)]
pub struct PackSource {
    pub pack: String,
    pub root: PathBuf,
    pub packages: BTreeMap<String, String>,
}

impl From<&Pack> for PackSource {
    fn from(pack: &Pack) -> Self {
        PackSource {
            pack: pack.name.clone(),
            root: pack.root.clone(),
            packages: pack.ratio_packages().clone(),
        }
    }
}

/// What the user approved: `(pack, package, closure hash)`.
pub type Approvals = BTreeSet<(String, String, String)>;

/// The approvals in `data_dir`. A missing or unreadable file approves nothing.
pub fn approvals(data_dir: &Path) -> Approvals {
    let read = || -> Option<Approvals> {
        let text = std::fs::read_to_string(data_dir.join(APPROVALS_FILE)).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        let entries = value.get("approvals")?.as_array()?;
        Some(
            entries
                .iter()
                .filter_map(|entry| {
                    let field = |name: &str| entry.get(name)?.as_str().map(str::to_owned);
                    Some((field("pack")?, field("package")?, field("closureHash")?))
                })
                .collect(),
        )
    };
    read().unwrap_or_default()
}

/// The Ratio package name of a pack's package name: `triage-ci` is `triage_ci`, as a Ratio
/// package name holds identifiers only. A manifest and `pack:<pack>/<package>` keep the pack's
/// own spelling.
fn ratio_name(name: &str) -> String {
    name.replace('-', "_")
}

/// The entry file of the package whose Ratio name is `name`; none when two of the pack's names
/// spell it, so that neither stands in for the other.
fn entry<'a>(pack: &'a PackSource, name: &str) -> Option<&'a str> {
    let mut found = pack
        .packages
        .iter()
        .filter(|(listed, _)| ratio_name(listed) == name);
    let (_, entry) = found.next()?;
    found.next().is_none().then_some(entry.as_str())
}

/// The folder and entry file of `package`; refused when a link leads out of the pack.
fn disk(pack: &PackSource, name: &PackageName) -> Result<Option<DiskPackage>, RegistryError> {
    let Some(entry) = entry(pack, name.as_str()) else {
        return Ok(None);
    };
    let (folder, file) = entry.rsplit_once('/').unwrap_or(("", entry));
    let mut root = pack.root.clone();
    for part in folder.split('/').filter(|part| !part.is_empty()) {
        if part == "." || part == ".." || part.contains(['\\', ':']) {
            return Err(RegistryError::Link);
        }
        root.push(part);
        if is_link(&root) {
            return Err(RegistryError::Link);
        }
    }
    Ok(Some(DiskPackage {
        id: PackageId::new(Source::User, name.clone()),
        root,
        entry: RelPath::parse(file).map_err(|_| RegistryError::NotFound)?,
    }))
}

/// The registry of one pack: its own packages as `user:` ones, and nothing else.
struct PackRegistry<'a>(&'a PackSource);

impl Registry for PackRegistry<'_> {
    fn find(&self, source: &Source, name: &PackageName) -> Result<Option<RelPath>, RegistryError> {
        if *source != Source::User {
            return Ok(None);
        }
        Ok(disk(self.0, name)?.map(|disk| disk.entry))
    }

    fn read(
        &self,
        package: &PackageId,
        path: &RelPath,
        max_bytes: usize,
    ) -> Result<Vec<u8>, RegistryError> {
        if package.source != Source::User {
            return Err(RegistryError::NotFound);
        }
        match disk(self.0, &package.name)? {
            Some(disk) => disk.open(path, max_bytes),
            None => Err(RegistryError::NotFound),
        }
    }
}

/// Compiles one package of `pack`, approved or not.
fn compile_package(pack: &PackSource, name: &str) -> Result<Resolved, String> {
    let spec = format!("pack:{}/{name}", pack.pack);
    if !pack.packages.contains_key(name) {
        return Err(format!("no package `{spec}`"));
    }
    let word = ratio_name(name);
    let parsed = PackageName::parse(&word).map_err(|e| format!("`{spec}`: {e:?}"))?;
    let folder = disk(pack, &parsed)
        .map_err(|_| format!("`{spec}` is reached through a link or outside its pack"))?
        .ok_or_else(|| format!("no package `{spec}`"))?
        .root;
    compiled(
        &PackRegistry(pack),
        &format!("user:{word}"),
        "pack",
        Some(folder),
    )
    .map_err(|error| format!("`{spec}` does not pass `ratio check`: {error}"))
}

/// `pack:<pack>/<package>`, only when the user approved the hash it compiles to now.
pub(super) fn resolve(spec: &str, rest: &str, sources: &Sources) -> Result<Resolved, String> {
    let (pack_name, name) = rest
        .split_once('/')
        .ok_or_else(|| format!("`{spec}` needs the form `pack:<pack>/<package>`"))?;
    let pack = sources
        .packs
        .iter()
        .find(|pack| pack.pack == pack_name)
        .ok_or_else(|| format!("no package `{spec}`: no workflow pack `{pack_name}` is in use"))?;
    let resolved = compile_package(pack, name)?;
    let hash = &resolved.program.closure_hash;
    let key = (pack.pack.clone(), name.to_owned(), hash.clone());
    if !sources.approvals.contains(&key) {
        return Err(format!(
            "`{spec}` is not approved: run `imperium workflow approve {spec}` to read its hash \
             ({hash}) and trust sites and approve it"
        ));
    }
    Ok(resolved)
}

/// Every pack package, compiled now: `(name, approved, result)`.
pub(super) fn every(sources: &Sources) -> Vec<(String, Result<Resolved, String>)> {
    let mut all = Vec::new();
    for pack in &sources.packs {
        for name in pack.packages.keys() {
            all.push((
                format!("pack:{}/{name}", pack.pack),
                compile_package(pack, name),
            ));
        }
    }
    all
}

/// Why packages of `packs` are not listed, for the session's notices.
pub(crate) fn problems(packs: &[Pack]) -> Vec<String> {
    let sources = Sources::none().with_packs(packs.iter().map(PackSource::from), Approvals::new());
    every(&sources)
        .into_iter()
        .filter_map(|(_, result)| result.err())
        .collect()
}

/// The trust sites of an approved pack package, for `ratio.trust`.
pub(super) fn trust_sites(
    resolved: &Resolved,
    sources: &Sources,
) -> Result<super::TrustSites, String> {
    let name = &resolved.program.name;
    let pack = sources
        .packs
        .iter()
        .find(|pack| {
            resolved
                .path
                .as_ref()
                .is_some_and(|path| path.starts_with(&pack.root))
        })
        .ok_or_else(|| format!("{name}: its pack is no longer in use"))?;
    let qualified = lang::QualifiedName::parse(name).map_err(|e| format!("{name}: {e:?}"))?;
    let checked = lang::harnesses_check(
        &PackRegistry(pack),
        &lang::StdRegistry::embedded(),
        &qualified,
    );
    let same = compiled(&PackRegistry(pack), name, "pack", None)
        .is_ok_and(|now| now.program.closure_hash == resolved.program.closure_hash);
    if !same {
        return Err(format!("{name} changed since it was compiled"));
    }
    Ok(super::TrustSites {
        sites: checked
            .trust_sites
            .iter()
            .map(|site| imperium_protocol::methods::EvalTrustSite {
                package: site.package.clone(),
                file: site.file.clone(),
                line: site.line,
                kind: site.kind.name().to_owned(),
                reason: site.reason.clone(),
            })
            .collect(),
        complete: checked.complete,
    })
}

/// What `workflows.list` says of a pack package: whether it is approved, its hash and the
/// trust sites the user is approving.
pub(crate) fn describe(name: &str, sources: &Sources) -> Option<serde_json::Value> {
    let (pack_name, package) = name.strip_prefix("pack:")?.split_once('/')?;
    let pack = sources.packs.iter().find(|pack| pack.pack == pack_name)?;
    let resolved = compile_package(pack, package).ok()?;
    let hash = resolved.program.closure_hash.clone();
    let approved =
        sources
            .approvals
            .contains(&(pack_name.to_owned(), package.to_owned(), hash.clone()));
    let registry = PackRegistry(pack);
    let (trust, complete) = match lang::QualifiedName::parse(&resolved.program.name) {
        Ok(qualified) => {
            let checked =
                lang::harnesses_check(&registry, &lang::StdRegistry::embedded(), &qualified);
            let trust: Vec<String> = checked
                .trust_sites
                .iter()
                .map(|site| {
                    format!(
                        "{} {}:{} ({}): {:?}",
                        site.package,
                        site.file,
                        site.line,
                        site.kind.name(),
                        site.reason
                    )
                })
                .collect();
            (trust, checked.complete)
        }
        Err(_) => (Vec::new(), false),
    };
    Some(serde_json::json!({
        "pack": pack_name,
        "package": package,
        "root": pack.root.display().to_string(),
        "approved": approved,
        "closureHash": hash,
        "trustSites": trust,
        "trustSitesComplete": complete,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harnesses::resolve_in;

    fn bundled(relative: &str) -> String {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
        std::fs::read_to_string(root.join(relative)).expect("a bundled pack file")
    }

    fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().expect("a parent")).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn pack(root: &Path) -> PackSource {
        for file in [
            "ratio/wf_support/main.ratio",
            "orchestrations/triage-ci/main.ratio",
        ] {
            write(root.join(file), &bundled(file));
        }
        write(root.join("orchestrations/broken/main.ratio"), "not ratio {");
        PackSource {
            pack: "demo".to_owned(),
            root: root.to_path_buf(),
            packages: [
                ("wf_support", "ratio/wf_support/main.ratio"),
                ("triage-ci", "orchestrations/triage-ci/main.ratio"),
                ("broken", "orchestrations/broken/main.ratio"),
            ]
            .map(|(name, entry)| (name.to_owned(), entry.to_owned()))
            .into(),
        }
    }

    const SPEC: &str = "pack:demo/triage-ci";

    fn approve(data: &Path, hash: &str) {
        write(
            data.join(APPROVALS_FILE),
            &serde_json::json!({ "approvals": [
                { "pack": "demo", "package": "triage-ci", "closureHash": hash }
            ]})
            .to_string(),
        );
    }

    #[test]
    fn a_pack_package_runs_only_at_the_hash_the_user_approved() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("pack");
        let data = home.path().join("data");
        let source = pack(&root);
        // A broken user package of the same name as the sibling is never reached.
        write(
            home.path().join("config/harnesses/wf_support/main.ratio"),
            "not ratio {",
        );
        let config = home.path().join("config");
        let sources = |root_source: &PackSource| {
            Sources::none().with_packs([root_source.clone()], approvals(&data))
        };

        // A file inside the pack approves nothing.
        approve(&root, "anything");
        let refused = resolve_in(SPEC, &config, &sources(&source)).unwrap_err();
        assert!(refused.contains("not approved"), "{refused}");
        let listed = describe(SPEC, &sources(&source)).unwrap();
        assert_eq!(listed["approved"], false);

        approve(&data, listed["closureHash"].as_str().unwrap());
        let resolved = resolve_in(SPEC, &config, &sources(&source)).unwrap();
        assert!(resolved.program.has_task());

        let support = root.join("ratio/wf_support/main.ratio");
        let changed = std::fs::read_to_string(&support)
            .unwrap()
            .replace("1.0.0", "1.0.1");
        write(support, &changed);
        let again = resolve_in(SPEC, &config, &sources(&source)).unwrap_err();
        assert!(again.contains("not approved"), "{again}");
    }

    #[test]
    fn a_package_that_fails_the_check_is_reported_and_has_no_description() {
        let home = tempfile::tempdir().unwrap();
        let sources = Sources::none().with_packs([pack(home.path())], Approvals::new());
        let failed: Vec<String> = every(&sources)
            .into_iter()
            .filter_map(|(_, result)| result.err())
            .collect();
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert!(failed[0].contains("pack:demo/broken"), "{}", failed[0]);
        assert!(describe("pack:demo/broken", &sources).is_none());
    }

    #[test]
    fn every_name_the_bundled_pack_lists_is_a_package_that_is_checked() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
        let manifest = bundled("imperium-workflow.toml");
        let packages: BTreeMap<String, String> = manifest
            .split_once("[ratio.packages]")
            .expect("the bundled pack lists packages")
            .1
            .lines()
            .skip(1)
            .take_while(|line| !line.starts_with('['))
            .filter_map(|line| line.split_once('='))
            .map(|(name, entry)| {
                let bare = |text: &str| text.trim().trim_matches('"').to_owned();
                (bare(name), bare(entry))
            })
            .collect();
        assert!(packages.contains_key("triage-ci"), "{packages:?}");
        let source = PackSource {
            pack: "imperium-doctrine".to_owned(),
            root,
            packages,
        };
        let failed: Vec<String> = every(&Sources::none().with_packs([source], Approvals::new()))
            .into_iter()
            .filter_map(|(_, result)| result.err())
            .collect();
        // Each name reaches its source: what still fails does so in the Ratio check, not on
        // the name. (The pinned `research` source itself does not pass Ratio 0.12.0.)
        assert!(
            failed
                .iter()
                .all(|why| why.contains("does not pass `ratio check`")),
            "{failed:#?}"
        );
    }
}
