//! The frame gate of a thought candidate (docs/03-agent-engine.md#evaluating-a-thought): an
//! overlay whose tuned values are read only by harnesses that can do nothing but think, so that
//! its evaluation needs no sandbox. Anything that cannot be proven from the checked program is
//! refused.

use ::ratio::checker::EffectClass;
use ::ratio::ir::{Expr, ExprKind, ItemId, ItemKind, Program, RecordPart};
use ::ratio::names::ModuleId;
use ::ratio::overlay::Overlay;
use ::ratio::{QualifiedName, StdRegistry};

use super::candidates::{CandidateTargets, Record};
use super::program::{items, references};

const INPUTS: [&str; 4] = ["name", "values", "hypothesis", "predicted_effect"];

fn refuse(why: impl std::fmt::Display) -> String {
    format!("not a model-only thought, so it is evaluated as HL-AI/S5 does: {why}")
}

/// Checks that `record` is a thought candidate: an overlay that changes only tune values, each
/// read only by a harness of the effect class `model` whose declared frame has `tools: []`,
/// `permissions: { mode: plan }` and `context: fresh`.
///
/// # Errors
///
/// Why it is not one; a tool, patch or harness proposal never is.
pub fn thought_gate(targets: &dyn CandidateTargets, record: &Record) -> Result<(), String> {
    if record.tool != "propose_overlay" {
        return Err(refuse("a tool, patch or harness proposal is not a thought"));
    }
    let inputs = record
        .inputs
        .as_object()
        .ok_or_else(|| refuse("no inputs"))?;
    if inputs.keys().any(|key| !INPUTS.contains(&key.as_str())) {
        return Err(refuse("it changes more than tune values"));
    }
    let values = inputs
        .get("values")
        .and_then(serde_json::Value::as_object)
        .filter(|values| !values.is_empty())
        .ok_or_else(|| refuse("it has no tune values"))?;
    let registry = targets.registry(&record.package)?;
    let name = QualifiedName::parse(&record.package).map_err(refuse)?;
    let loaded = ::ratio::Loader::new(registry.as_ref(), &StdRegistry::embedded()).load(&name);
    let checked = ::ratio::check(&loaded);
    if !loaded.is_clean() || !checked.is_clean() {
        return Err(refuse("the package does not check"));
    }
    let program = ::ratio::lower(&loaded, &checked).map_err(refuse)?;
    let package = program
        .packages
        .iter()
        .find(|p| p.name == record.package)
        .ok_or_else(|| refuse("the package is missing"))?;
    let closure = package.closure_hash_hex();
    if record.base_closure.as_deref() != Some(closure.as_str()) {
        return Err("the package changed since this proposal".into());
    }
    let document = serde_json::json!({
        "package": record.package,
        "base_closure_hash": closure,
        "values": values,
    });
    Overlay::load(&program, &document.to_string())
        .map_err(|e| refuse(format!("the values do not fit the package: {e:?}")))?;
    for tune in values.keys() {
        let declared: Vec<ItemId> = items(&program)
            .filter(|(id, item)| {
                package.modules.contains(&id.module)
                    && item.name == *tune
                    && matches!(item.kind, ItemKind::Const { tune: Some(_), .. })
            })
            .map(|(id, _)| id)
            .collect();
        let mut read = false;
        for (id, item) in items(&program) {
            // The debug form names every item an item refers to, whatever the expression.
            if !references(&format!("{:?}", item.kind)).any(|r| declared.contains(&r)) {
                continue;
            }
            read = true;
            let ItemKind::Harness {
                config: Some(config),
                ..
            } = &item.kind
            else {
                return Err(refuse(format!(
                    "`{}` reads `{tune}` and declares no frame of its own",
                    item.name
                )));
            };
            let class = checked.effect_class(ModuleId(id.module as usize), id.item as usize);
            if class != Some(EffectClass::Model) {
                return Err(refuse(format!(
                    "`{}` reads `{tune}` and is not `effects: model`",
                    item.name
                )));
            }
            if !model_only_frame(&program, config) {
                return Err(refuse(format!(
                    "`{}` reads `{tune}` without `tools: []`, plan mode and a fresh context",
                    item.name
                )));
            }
        }
        if !read {
            return Err(refuse(format!("nothing is proven to read `{tune}`")));
        }
    }
    Ok(())
}

fn field<'a>(record: &'a Expr, name: &str) -> Option<&'a Expr> {
    let ExprKind::Record { parts, .. } = &record.kind else {
        return None;
    };
    parts.iter().find_map(|part| match part {
        RecordPart::Field(field, value) if field == name => Some(value),
        _ => None,
    })
}

fn variant_is(program: &Program, value: Option<&Expr>, name: &str) -> bool {
    let Some(ExprKind::Variant {
        enum_,
        index,
        payload: None,
    }) = value.map(|v| &v.kind)
    else {
        return false;
    };
    program
        .enums
        .get(*enum_ as usize)
        .and_then(|e| e.variants.get(*index as usize))
        .is_some_and(|variant| variant.name == name)
}

fn no_tools(value: &Expr) -> bool {
    match &value.kind {
        ExprKind::ToolSet(inner) => no_tools(inner),
        ExprKind::List(items) => items.is_empty(),
        _ => false,
    }
}

fn model_only_frame(program: &Program, config: &Expr) -> bool {
    field(config, "tools").is_some_and(no_tools)
        && variant_is(
            program,
            field(config, "permissions").and_then(|p| field(p, "mode")),
            "plan",
        )
        && variant_is(program, field(config, "context"), "fresh")
}

#[cfg(test)]
#[path = "thought_tests.rs"]
mod tests;
