//! `imperium models check <id>`: the header, placement and smoke-test steps of `models.check`.
//! The smoke test loads the model; it asks before a loaded model is unloaded for it.

use std::io::{IsTerminal, Write};

use imperium_protocol::methods::{
    ModelCheckState, ModelCheckStep, ModelsCheck, ModelsCheckParams, ModelsCheckResult,
};

use crate::rpc::{block_on, connect};

pub(crate) fn run(model: String) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        for step in [
            ModelCheckStep::Header,
            ModelCheckStep::Preview,
            ModelCheckStep::Smoke,
        ] {
            let params = |evict| ModelsCheckParams {
                model: model.clone(),
                step,
                evict,
            };
            let mut result = client.call::<ModelsCheck>(params(false)).await?;
            if result.state == ModelCheckState::NeedsEviction
                && confirm(result.evicts.as_deref().unwrap_or("a loaded model"))?
            {
                result = client.call::<ModelsCheck>(params(true)).await?;
            }
            println!("{}", line(step, &result));
        }
        Ok(())
    })
}

/// Yes only from a user at a terminal.
fn confirm(evicts: &str) -> anyhow::Result<bool> {
    if !std::io::stdin().is_terminal() {
        return Ok(false);
    }
    print!("The smoke test needs to unload {evicts}. Unload it? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// One step's line: its state, its facts and its reason.
fn line(step: ModelCheckStep, result: &ModelsCheckResult) -> String {
    let (name, facts) = match step {
        ModelCheckStep::Header => (
            "header",
            result.header.as_ref().map(|header| {
                let yes = |value| if value { "yes" } else { "no" };
                format!(
                    "context {}, {}, {}, chat template {}, tools {}, format {}, thinking {}",
                    header.context.map_or("unknown".into(), |c| c.to_string()),
                    header
                        .architecture
                        .as_deref()
                        .unwrap_or("unknown architecture"),
                    header.quant.as_deref().unwrap_or("unknown quantisation"),
                    yes(header.chat_template),
                    yes(header.template_tools),
                    header.tool_format.as_deref().unwrap_or("not recognised"),
                    yes(header.thinking),
                )
            }),
        ),
        ModelCheckStep::Preview => (
            "placement",
            result.preview.as_ref().map(|preview| {
                let moe = preview
                    .cpu_moe_layers
                    .map_or(String::new(), |n| format!(", {n} expert layers in RAM"));
                format!("{} at context {}{moe}", preview.placement, preview.context)
            }),
        ),
        ModelCheckStep::Smoke => (
            "smoke test",
            result.smoke.as_ref().map(|smoke| {
                let speed = |tps: Option<u64>| tps.map_or("?".into(), |v| v.to_string());
                format!(
                    "tool call {}, {} tok/s decode, {} tok/s prefill",
                    if smoke.tool_call { "ok" } else { "failed" },
                    speed(smoke.decode_tps),
                    speed(smoke.prefill_tps),
                )
            }),
        ),
    };
    let state = match result.state {
        ModelCheckState::NotChecked => "not checked",
        ModelCheckState::Passed => "passed",
        ModelCheckState::Failed => "failed",
        ModelCheckState::NeedsEviction => "not run",
    };
    let mut text = format!("{name}: {state}");
    for more in [facts, result.reason.clone()].into_iter().flatten() {
        text.push_str(" - ");
        text.push_str(&more);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_says_the_state_and_the_reason() {
        let result = ModelsCheckResult {
            state: ModelCheckState::Failed,
            reason: Some("no answer".into()),
            ..ModelsCheckResult::default()
        };
        assert_eq!(
            line(ModelCheckStep::Smoke, &result),
            "smoke test: failed - no answer"
        );
    }
}
