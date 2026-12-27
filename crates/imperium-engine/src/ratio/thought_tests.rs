use ::ratio::{MemoryRegistry, PackageId, PackageName, Registry, RelPath, Source};

use super::*;

struct One(String);

impl CandidateTargets for One {
    fn registry(&self, _: &str) -> Result<Box<dyn Registry>, String> {
        let mut registry = MemoryRegistry::new();
        let package = PackageId::new(Source::User, PackageName::parse("t").unwrap());
        let path = RelPath::parse("main.ratio").unwrap();
        registry.set_entry(&package, path.clone());
        registry.add_file(&package, path, self.0.as_bytes().to_vec());
        Ok(Box::new(registry))
    }
}

const FRAME: &str =
    "effects: model\n  with { tools: [], permissions: { mode: plan }, context: fresh }";

fn source(header: &str) -> String {
    format!(
        "meta {{ canary: \"t\" }}\n\n\
         tune(evolvable) ROUNDS: Int in 2..=5 = 3\n\n\
         pub harness thought(q: Untrusted<Str>) -> Untrusted<Str>\n  {header}\n{{\n  \
         let samples = think.self_consistency(ROUNDS, || model.generate(prompt {{ data q as \"q\" }}), \
         key: |a| a)\n  samples.winner\n}}\n"
    )
}

fn gate(source: String, tool: &str, extra: bool) -> Result<(), String> {
    let targets = One(source);
    let program =
        crate::ratio::program::compile(targets.registry("user:t").unwrap().as_ref(), "user:t")
            .expect("the test package compiles");
    let mut inputs = serde_json::json!({"name": "user:t", "values": {"ROUNDS": 4},
        "hypothesis": "h", "predicted_effect": "e"});
    if extra {
        inputs["ops"] = serde_json::json!([]);
    }
    let record = Record {
        version: 1,
        package: "user:t".into(),
        tool: tool.into(),
        inputs,
        base_closure: Some(program.closure_hash),
        source_hash: None,
        hypothesis: "h".into(),
        predicted_effect: "e".into(),
        session: "s".into(),
        used: 0,
        promoted: false,
    };
    thought_gate(&targets, &record)
}

#[test]
fn only_a_framed_model_only_thought_passes() {
    assert_eq!(gate(source(FRAME), "propose_overlay", false), Ok(()));
    for tool in ["propose_patch", "propose_tool"] {
        assert!(
            gate(source(FRAME), tool, false)
                .unwrap_err()
                .contains("HL-AI/S5")
        );
    }
    assert!(gate(source(FRAME), "propose_overlay", true).is_err());
    for header in [
        "",
        "effects: model",
        "with { tools: [], permissions: { mode: plan }, context: fresh }",
        "effects: model\n  with { permissions: { mode: plan }, context: fresh }",
        "effects: model\n  with { tools: [read_file], permissions: { mode: plan }, context: fresh }",
        "effects: model\n  with { tools: [], context: fresh }",
        "effects: model\n  with { tools: [], permissions: { mode: plan }, context: fork }",
    ] {
        let refused = gate(source(header), "propose_overlay", false);
        assert!(refused.unwrap_err().contains("HL-AI/S5"), "{header}");
    }
}
