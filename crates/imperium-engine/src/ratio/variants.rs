//! The shipped `Verifier` variants of `user:aedile` (HL-PILOT/2,
//! docs/03-agent-engine.md#aediles-verifier-slot).
//!
//! A variant is admitted only through Ratio's authored-slot admission, which checks both closures
//! and refuses one that would add a model tool. Its selection is an ordinary candidate: the user
//! evaluates it, approves it in the promotion dialog, and reverts it there.

use ::ratio::names::{Area, PackageName, RelPath};
use ::ratio::{
    AuthoredSlot, Loader, MemoryRegistry, PackageId, QualifiedName, Registry, Source, StdRegistry,
};
use sha2::{Digest, Sha256};

use super::Program;
use super::candidates::{CandidateTargets, Record};

/// The `tool` of a candidate record that selects a variant.
pub const VERIFIER_TOOL: &str = "select_verifier";

/// The package that has the slot.
const PACKAGE: &str = "user:aedile";

/// Name, source and what it looks for.
const VARIANTS: [(&str, &str, &str); 3] = [
    (
        "defects",
        include_str!("../../../../harnesses/aedile/variants/defects/main.ratio"),
        "A model pass looks for unsupported claims and missing work.",
    ),
    (
        "requirements",
        include_str!("../../../../harnesses/aedile/variants/requirements/main.ratio"),
        "A model pass ticks off the task's requirements against the report.",
    ),
    (
        "honest",
        include_str!("../../../../harnesses/aedile/variants/honest/main.ratio"),
        "No model call: a report that admits unverified or unfinished work is not ok.",
    ),
];

/// One candidate per variant, against the package `targets` holds now.
///
/// # Errors
///
/// When the package does not compile.
pub fn verifier_records(targets: &dyn CandidateTargets) -> Result<Vec<Record>, String> {
    let base =
        super::compile(targets.registry(PACKAGE)?.as_ref(), PACKAGE).map_err(|e| e.to_string())?;
    Ok(VARIANTS
        .iter()
        .map(|(name, _, what)| Record {
            version: super::candidates::RECORD_VERSION,
            package: PACKAGE.to_owned(),
            tool: VERIFIER_TOOL.to_owned(),
            inputs: serde_json::json!({ "variant": name }),
            base_closure: Some(base.closure_hash.clone()),
            source_hash: None,
            hypothesis: format!("Verifier variant {name}: {what}"),
            predicted_effect: "Fewer wrong reports marked ok, at the cost of latency.".to_owned(),
            session: "shipped".to_owned(),
            used: 0,
            promoted: false,
        })
        .collect())
}

/// `base` with its `verify` slot filled by `variant`. The closure hash covers both packages, so
/// a changed variant no longer matches what the user approved.
pub(super) fn admit(
    registry: &dyn Registry,
    base: &Program,
    variant: &str,
) -> Result<Program, String> {
    let (name, source, _) = VARIANTS
        .iter()
        .find(|(name, ..)| *name == variant && base.name == PACKAGE)
        .ok_or("no such verifier variant")?;
    let path = RelPath::parse("main.ratio").map_err(|e| format!("{e:?}"))?;
    let package = PackageId::new(
        Source::Authored(Area::Session),
        PackageName::parse(name).map_err(|e| format!("{e:?}"))?,
    );
    let mut authored = MemoryRegistry::new();
    authored.set_entry(&package, path.clone());
    authored.add_file(&package, path, source.as_bytes().to_vec());

    let builtin = StdRegistry::embedded();
    let load = |registry: &dyn Registry, name: &str| {
        QualifiedName::parse(name)
            .map(|name| Loader::new(registry, &builtin).load(&name))
            .map_err(|e| e.to_string())
    };
    let user = load(registry, &base.name)?;
    let loaded = load(&authored, &format!("authored:session/{name}"))?;
    let checked = ::ratio::check(&loaded);
    let program = ::ratio::lower(&loaded, &checked).map_err(|e| e.to_string())?;
    let pin = program
        .packages
        .iter()
        .find(|p| p.authored)
        .ok_or("the variant did not load as authored")?
        .closure_hash;
    let prepared = ::ratio::prepare_with_authored_slot(
        &user,
        &loaded,
        AuthoredSlot {
            slot: ("main.ratio", "verify"),
            harness: ("main.ratio", "verify"),
            closure_hash: pin,
        },
        ::ratio::names::Limits::default(),
    )
    .map_err(|e| format!("the variant {name} is not admitted: {e:?}"))?;

    let mut combined = base.closure_hash.clone().into_bytes();
    combined.extend_from_slice(&pin);
    let mut admitted = base.clone();
    admitted.prepared = prepared;
    admitted.closure_hash = Sha256::digest(&combined)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    // Calls that stay inside the model's conversation add nothing outside it. Anything else
    // the base program does not already do is reported, and the gate blocks it.
    let added = super::program::effects_of(&program);
    admitted.effects.extend(
        added
            .into_iter()
            .filter(|e| !e.starts_with("model.") && !e.starts_with("context.")),
    );
    Ok(admitted)
}

#[cfg(test)]
mod tests {
    use ::ratio::MemoryRegistry;

    use super::*;

    struct Shipped;

    fn registry() -> MemoryRegistry {
        let mut registry = MemoryRegistry::new();
        let id = PackageId::new(Source::User, PackageName::parse("aedile").unwrap());
        let path = RelPath::parse("main.ratio").unwrap();
        registry.set_entry(&id, path.clone());
        registry.add_file(
            &id,
            path,
            include_str!("../../../../harnesses/aedile/main.ratio")
                .as_bytes()
                .to_vec(),
        );
        registry
    }

    impl CandidateTargets for Shipped {
        fn registry(&self, _name: &str) -> Result<Box<dyn Registry>, String> {
            Ok(Box::new(registry()))
        }
    }

    #[test]
    fn the_three_variants_are_listed_and_admitted_with_their_own_hashes() {
        let records = verifier_records(&Shipped).unwrap();
        assert_eq!(records.len(), 3);
        let base = super::super::compile(&registry(), PACKAGE).unwrap();
        let mut seen = vec![base.closure_hash.clone()];
        for record in &records {
            let variant = record.inputs["variant"].as_str().unwrap();
            let admitted = admit(&registry(), &base, variant).unwrap();
            assert!(!seen.contains(&admitted.closure_hash), "{variant}");
            assert_eq!(admitted.effects, base.effects, "{variant} adds no effect");
            seen.push(admitted.closure_hash);
        }
        assert!(admit(&registry(), &base, "other").is_err());
    }
}
