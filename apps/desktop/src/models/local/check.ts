// What a Local models row says of `models.check`: the three steps' facts and reasons.
import type { ModelsCheckResult, ProtocolVersion } from "@imperium/protocol";

/** The first protocol minor whose daemon has `models.check`. */
const CHECK_MINOR = 131;

export const hasModelChecks = (protocol: ProtocolVersion | undefined): boolean =>
  protocol !== undefined && (protocol.major > 0 || protocol.minor >= CHECK_MINOR);

export function headerText(result: ModelsCheckResult | null): string {
  const header = result?.header;
  if (!header) return result?.reason ?? "not checked";
  const facts = [
    header.context != null ? `${header.context} context` : "context unknown",
    header.architecture ?? "architecture unknown",
    header.quant ?? "quantisation unknown",
    header.chat_template ? "chat template" : "no chat template",
    header.template_tools ? "mentions tools" : "no tools in the template",
    header.tool_format ? `${header.tool_format} tool calls` : "tool-call format not recognised",
    header.thinking ? "thinking" : "no thinking tags",
  ].join(", ");
  // A passed header may still carry a saved smoke-test reason, which the smoke line says.
  return result.state === "failed" ? `failed: ${result.reason ?? "unknown"} (${facts})` : facts;
}

export function previewText(result: ModelsCheckResult | null): string {
  const preview = result?.preview;
  if (result?.state === "failed") return `failed: ${result.reason ?? "unknown"}`;
  if (!preview) return result?.reason ?? "not checked";
  const moe = preview.cpu_moe_layers != null ? `, ${preview.cpu_moe_layers} expert layers in RAM` : "";
  return `${preview.placement} at ${preview.context} context${moe}`;
}

/**
 * The answer that says what the saved smoke test was. A header or placement answer carries it, but
 * its reason is the smoke test's only when that step itself passed.
 */
export function savedSmoke(...answers: (ModelsCheckResult | null)[]): ModelsCheckResult | null {
  const passed = answers.find((answer) => answer?.smoke && answer.state === "passed");
  if (passed) return passed;
  const smoke = answers.find((answer) => answer?.smoke)?.smoke;
  return smoke ? { state: "not_checked", smoke } : null;
}

/** The saved or just run smoke test: the smoke step's answer, or `savedSmoke`'s. */
export function smokeText(result: ModelsCheckResult | null): string {
  const smoke = result?.smoke;
  if (!smoke) return result?.state === "failed" && result.reason ? `failed: ${result.reason}` : "not checked";
  const speed = (tps: number | undefined | null) => (tps != null ? `${tps}` : "?");
  const speeds = `${speed(smoke.decode_tps)} tok/s decode, ${speed(smoke.prefill_tps)} tok/s prefill`;
  if (smoke.tool_call) return `tool call passed, ${speeds}`;
  const reason = result?.reason?.replace(/^smoke test: /, "");
  return `failed${reason ? `: ${reason}` : ""}`;
}
