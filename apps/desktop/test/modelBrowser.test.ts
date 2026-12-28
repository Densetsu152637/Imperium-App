// The model browser (src/models/browser): the Hub search the filter bar asks for, the KV cache,
// total and fit the variants table shows at the chosen context and cache type, the recommended
// variant, downloads as their progress arrives, the reason and the enable action while local
// models are off, and the model card kept as untrusted text. The daemon calls are mocked.

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

import type { LocalModelRow } from "@imperium/protocol";

import {
  CONTEXT_STEPS,
  DEFAULT_FILTERS,
  RUNTIME_OVERHEAD_BYTES,
  browserApi,
  budgetOf,
  cardBody,
  contextSteps,
  countText,
  downloadBlock,
  estimateVariant,
  FIT_ORDER,
  expertsOf,
  fitOf,
  fitText,
  isLinux,
  isSearch,
  kvBytes,
  mergeJob,
  percentOf,
  recommendedVariant,
  runningJob,
  searchParams,
  shownJobs,
  updatedText,
  type Call,
  compatibility,
  hubUrl,
  memoryStrip,
  moveIndex,
  recommendationItems,
  searchItems,
  splitRepo,
  startContext,
  cardFacts,
  cardLabel,
  closesMenu,
  menuKey,
  updatedShort,
  variantStatus,
  overheadOf,
} from "../src/models/browser/browserModel.ts";
import { localDescription, localSpec } from "../src/models/modelOptions.ts";
import { isLocalModel } from "../src/models/telemetry.ts";

import { appSource } from "./appSource.ts";

const src = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), "utf8");
/** The browser's components and hooks as one text: the sheet is split across files by responsibility (not the tested rules in browserModel.ts). */
const browserSource = () =>
  readdirSync(new URL("../src/models/browser/", import.meta.url))
    .filter((name) => /\.tsx?$/.test(name) && name !== "browserModel.ts")
    .sort()
    .map((name) => src(`models/browser/${name}`))
    .join("\n");

const GIB = 1024 ** 3;

/** A call that records what it was asked and answers from `answers` by method. */
function mockCall(answers: Record<string, unknown>) {
  const calls: { method: string; params: unknown }[] = [];
  const call: Call = async <T,>(method: string, params?: unknown) => {
    calls.push({ method, params });
    if (!(method in answers)) throw new Error(`unexpected ${method}`);
    return answers[method] as T;
  };
  return { call, calls };
}

const variant = (over: Record<string, unknown> = {}) =>
  ({
    name: "Q4_K_M",
    runtime: "llamacpp",
    model_id: "m-Q4_K_M",
    files: ["m-Q4_K_M.gguf"],
    size_bytes: 4 * GIB,
    fit: "gpu",
    kv_bytes: 1 * GIB,
    kv_context: 8192,
    kv_bytes_per_token: { f16: 131072, q8_0: 69632, q4_0: 36864 },
    kv_estimate: "exact",
    ...over,
  }) as never;

const files = (variants: unknown[], over: Record<string, unknown> = {}) =>
  ({ repo: "org/m-GGUF", revision: "main", variants, default: "Q4_K_M", projectors: [], files: [], download_dir: "D:/models", ...over }) as never;

test("an empty search box shows the recommendations; typed words search with the filters, blanks left out", () => {
  assert.equal(isSearch(DEFAULT_FILTERS), false);
  assert.equal(isSearch({ ...DEFAULT_FILTERS, query: "   " }), false);
  assert.deepEqual(searchParams({ query: "  qwen  ", library: "gguf", task: "", sort: "trending" }), {
    query: "qwen",
    library: "gguf",
    sort: "trending",
    limit: 40,
  });
  assert.deepEqual(searchParams({ query: "llava", library: "safetensors", task: "image-text-to-text", sort: "likes" }), {
    query: "llava",
    library: "safetensors",
    task: "image-text-to-text",
    sort: "likes",
    limit: 40,
  });
});

test("the browser's daemon calls use the protocol's methods and parameters", async () => {
  const job = { job_id: "j1", repo: "org/m-GGUF", variant: "Q4_K_M", state: "running" };
  const { call, calls } = mockCall({
    "models.hf_search": { models: [{ repo: "org/m-GGUF" }] },
    "models.recommend": { context: 8192, recommendations: [], skipped: [] },
    "models.hf_files": files([]),
    "models.hf_card": { repo: "org/m-GGUF", text: "# Card", truncated: false },
    "models.download": job,
    "models.downloads": { jobs: [job] },
    "models.download_cancel": {},
  });
  const api = browserApi(call);
  assert.deepEqual(await api.search({ ...DEFAULT_FILTERS, query: "m" }), [{ repo: "org/m-GGUF" }]);
  await api.recommend(8192);
  await api.files("org/m-GGUF");
  await api.card("org/m-GGUF");
  assert.equal((await api.download({ repo: "org/m-GGUF", revision: "abc" }, "Q4_K_M", true)).job_id, "j1");
  assert.equal((await api.downloads()).length, 1);
  await api.cancel("j1");
  assert.deepEqual(calls, [
    { method: "models.hf_search", params: { query: "m", library: "gguf", sort: "trending", limit: 40 } },
    { method: "models.recommend", params: { need: "chat", limit: 10, context: 8192 } },
    { method: "models.hf_files", params: { repo: "org/m-GGUF", revision: null } },
    { method: "models.hf_card", params: { repo: "org/m-GGUF" } },
    { method: "models.download", params: { repo: "org/m-GGUF", revision: "abc", quant: "Q4_K_M", file: null, mmproj: true } },
    { method: "models.downloads", params: undefined },
    { method: "models.download_cancel", params: { job_id: "j1" } },
  ]);
});

test("the KV cache follows the context and cache type, sliding-window layers capped at the window", () => {
  const full = variant();
  assert.equal(kvBytes(full, 8192, "f16"), 131072 * 8192);
  assert.equal(kvBytes(full, 32768, "q8_0"), 69632 * 32768);
  assert.equal(kvBytes(full, 4096, "q4_0"), 36864 * 4096);
  const windowed = variant({ kv_window: 4096, kv_window_bytes_per_token: { f16: 1000, q8_0: 500, q4_0: 250 } });
  assert.equal(kvBytes(windowed, 2048, "f16"), 131072 * 2048 + 1000 * 2048);
  assert.equal(kvBytes(windowed, 32768, "f16"), 131072 * 32768 + 1000 * 4096);
  assert.equal(kvBytes(variant({ kv_bytes_per_token: undefined, kv_reason: "header unreadable" }), 8192, "f16"), null);
});

test("the fit is worked out against the total budget at every context and cache type; without a budget the daemon's stands", () => {
  const budget = { vram: 8 * GIB, ram: 16 * GIB, unified: false };
  const v = variant({ fit: "gpu" });
  const atDefault = estimateVariant(v, 8192, "f16", budget, false);
  assert.equal(atDefault.kv, 1 * GIB);
  assert.equal(atDefault.total, 4 * GIB + 1 * GIB + RUNTIME_OVERHEAD_BYTES);
  assert.equal(atDefault.fit, "gpu");
  assert.equal(atDefault.estimate, false);
  // 128K of f16 cache is 16 GiB: it no longer fits the GPU, but does split across GPU and RAM.
  assert.equal(estimateVariant(v, 131072, "f16", budget, false).fit, "partial");
  // A quarter of that with a q4_0 cache.
  assert.equal(estimateVariant(v, 32768, "q4_0", budget, false).fit, "gpu");
  // Without a budget, or without a KV figure, the daemon's fit stands.
  assert.equal(estimateVariant(v, 131072, "f16", null, false).fit, "gpu");
  const unknown = estimateVariant(variant({ kv_bytes_per_token: undefined }), 131072, "f16", budget, false);
  assert.equal(unknown.kv, null);
  assert.equal(unknown.fit, "gpu");
  assert.equal(unknown.estimate, true);
  assert.equal(estimateVariant(variant({ kv_estimate: "estimate" }), 8192, "f16", budget, false).estimate, true);
});

test("fit badges for GGUF: GPU, partial, CPU and too large, by the daemon's placement", () => {
  const budget = { vram: 8 * GIB, ram: 16 * GIB, unified: false };
  const fit = (weights: number, kv: number, b = budget) => fitOf(weights, kv, b, "llamacpp", false).fit;
  assert.equal(fit(5 * GIB, 1 * GIB), "gpu");
  assert.equal(fit(10 * GIB, 1 * GIB), "partial");
  assert.equal(fit(10 * GIB, 1 * GIB, { ...budget, vram: 0 }), "cpu");
  assert.equal(fit(30 * GIB, 4 * GIB), "none");
  assert.equal(fit(20 * GIB, 0, { vram: 24 * GIB, ram: 24 * GIB, unified: true }), "gpu");
  assert.equal(fit(30 * GIB, 0, { vram: 24 * GIB, ram: 24 * GIB, unified: true }), "none");
});

test("a mixture-of-experts GGUF fits on the GPU with the experts of the fewest first layers in RAM", () => {
  const budget = { vram: 16 * GIB, ram: 64 * GIB, unified: false };
  // 20 GiB of weights, 16 GiB of them experts over 48 layers from layer 0: a third of a GiB a layer.
  const experts = expertsOf({ expert_bytes: 16 * GIB, expert_first_layer: 0, expert_layers: 48 });
  assert.ok(experts);
  const placed = fitOf(20 * GIB, 1 * GIB, budget, "llamacpp", false, experts);
  assert.equal(placed.fit, "gpu_experts_in_ram");
  // 21.5 GiB needs 5.5 GiB off the GPU: 17 layers' experts (16/48 GiB each) are the fewest.
  assert.equal(placed.moeLayers, Math.ceil((5.5 * GIB) / Math.floor((16 * GIB) / 48)));
  assert.equal(fitText(placed.fit, placed.moeLayers), `GPU + experts in RAM (${placed.moeLayers} layers)`);
  // The experts start later: the first layers before them hold none, so more layers are named.
  const later = fitOf(20 * GIB, 1 * GIB, budget, "llamacpp", false, { ...experts, first: 3 });
  assert.equal(later.moeLayers, placed.moeLayers + 3);
  // A dense model of the same size splits instead; one that fits whole needs no experts moved.
  assert.equal(fitOf(20 * GIB, 1 * GIB, budget, "llamacpp", false, null).fit, "partial");
  assert.deepEqual(fitOf(10 * GIB, 1 * GIB, budget, "llamacpp", false, experts), { fit: "gpu", moeLayers: 0 });
  // In the variants table, at the slider's context and cache type.
  const moe = variant({ size_bytes: 20 * GIB, expert_bytes: 16 * GIB, expert_first_layer: 0, expert_layers: 48, fit: "gpu_experts_in_ram", cpu_moe_layers: 17 });
  const small = estimateVariant(moe, 2048, "q4_0", budget, false);
  const large = estimateVariant(moe, 131072, "f16", budget, false);
  assert.equal(small.fit, "gpu_experts_in_ram");
  assert.ok(large.moeLayers > small.moeLayers || large.fit !== "gpu_experts_in_ram", "a bigger cache keeps more experts in RAM");
});

test("one budget for every fit: a longer context or a larger cache type never improves the badge", () => {
  const budgets = [
    { vram: 8 * GIB, ram: 16 * GIB, unified: false },
    { vram: 16 * GIB, ram: 64 * GIB, unified: false },
    { vram: 0, ram: 32 * GIB, unified: false },
  ];
  const variants = [
    variant(),
    variant({ size_bytes: 12 * GIB }),
    variant({ size_bytes: 20 * GIB, expert_bytes: 16 * GIB, expert_first_layer: 1, expert_layers: 40 }),
    variant({ name: "safetensors", runtime: "vllm", size_bytes: 6 * GIB }),
  ];
  const rank = (fit: string) => FIT_ORDER.indexOf(fit as never);
  for (const budget of budgets) {
    for (const v of variants) {
      for (const linux of [false, true]) {
        const fit = (context: number, type: "q4_0" | "q8_0" | "f16") => rank(estimateVariant(v, context, type, budget, linux).fit);
        const types = ["q4_0", "q8_0", "f16"] as const;
        // Along the slider for each cache type, and across the cache types at each context.
        for (const type of types) {
          CONTEXT_STEPS.slice(1).forEach((context, i) => assert.ok(fit(context, type) >= fit(CONTEXT_STEPS[i], type), `${context} ${type}`));
        }
        for (const context of CONTEXT_STEPS) {
          types.slice(1).forEach((type, i) => assert.ok(fit(context, type) >= fit(context, types[i]), `${context} ${type}`));
        }
      }
    }
  }
  // At the daemon's own figures the fit is worked out the same way: the daemon's answer does not override it.
  const optimistic = variant({ fit: "gpu", size_bytes: 30 * GIB });
  assert.equal(estimateVariant(optimistic, 8192, "f16", budgets[0], false).fit, "none");
});

test("safetensors (vLLM) fit as the daemon has it: never off Linux, and only all on the GPU on Linux", () => {
  const budget = { vram: 24 * GIB, ram: 64 * GIB, unified: false };
  assert.equal(fitOf(5 * GIB, 1 * GIB, budget, "vllm", false).fit, "none");
  assert.equal(fitOf(5 * GIB, 1 * GIB, budget, "vllm", true).fit, "gpu");
  assert.equal(fitOf(28 * GIB, 1 * GIB, budget, "vllm", true).fit, "none", "no split across RAM");
  assert.equal(fitOf(5 * GIB, 1 * GIB, { ...budget, vram: 0 }, "cursus", true).fit, "none");
  // Moving the slider or the cache type never turns a vLLM variant into one that fits off Linux.
  const refused = variant({ name: "safetensors", runtime: "vllm", fit: "none", size_bytes: 2 * GIB });
  for (const context of [2048, 4096, 16384]) {
    for (const type of ["f16", "q8_0", "q4_0"] as const) assert.equal(estimateVariant(refused, context, type, budget, false).fit, "none");
  }
  assert.equal(isLinux("Mozilla/5.0 (X11; Linux x86_64)"), true);
  assert.equal(isLinux("Mozilla/5.0 (Windows NT 10.0; Win64; x64)"), false);
  assert.equal(isLinux("Mozilla/5.0 (Linux; Android 14)"), false);
});

test("the budget is the daemon's own total when it reports one (only the GPUs it plans on)", () => {
  const hardware = {
    gpus: [{ vram_total_bytes: 2 * GIB }, { vram_total_bytes: 16 * GIB }],
    ram_total_bytes: 64 * GIB,
    ram_available_bytes: 40 * GIB,
    budget_ram_bytes: 30 * GIB,
    budget_total_vram_bytes: 16 * GIB,
    budget_total_ram_bytes: 62 * GIB,
    unified_memory: false,
  } as never;
  assert.deepEqual(budgetOf(hardware), { vram: 16 * GIB, ram: 62 * GIB, unified: false });
});

test("an older daemon without a total budget gets the approximation from every GPU", () => {
  const hardware = {
    gpus: [{ vram_total_bytes: 8 * GIB }, { vram_total_bytes: 4 * GIB }],
    ram_total_bytes: 32 * GIB,
    ram_available_bytes: 20 * GIB,
    budget_ram_bytes: 16 * GIB,
    unified_memory: false,
  } as never;
  assert.deepEqual(budgetOf(hardware), { vram: 12 * GIB, ram: 28 * GIB, unified: false });
  assert.equal(budgetOf(null), null);
});

test("the slider's range comes from the trained context, else a reported context below 8K, else every step", () => {
  assert.deepEqual(contextSteps(files([variant({ context_trained: 40960 })])), [2048, 4096, 8192, 16384, 32768, 40960]);
  assert.deepEqual(contextSteps(files([variant({ context_trained: 131072 })])), CONTEXT_STEPS);
  assert.deepEqual(contextSteps(files([variant({ context_trained: 262144 })])), [...CONTEXT_STEPS, 262144]);
  assert.deepEqual(contextSteps(files([variant()])), CONTEXT_STEPS);
  assert.deepEqual(contextSteps(files([variant({ kv_context: 4096 })])), [2048, 4096]);
  assert.deepEqual(contextSteps(files([variant({ kv_context: 6000 })])), [2048, 4096, 6000]);
  assert.deepEqual(contextSteps(files([variant({ kv_context: undefined })])), CONTEXT_STEPS);
});

test("the recommended variant: the recommendation's, else the daemon's default when it fits, else the first on the GPU", () => {
  const repo = files([variant({ name: "Q2_K" }), variant({ name: "Q4_K_M" }), variant({ name: "Q8_0", fit: "partial" })]);
  const rec = [{ repo: "org/m-GGUF", variant: "Q8_0" }] as never;
  assert.equal(recommendedVariant(repo, rec), "Q8_0");
  assert.equal(recommendedVariant(repo, [{ repo: "other/x", variant: "Q2_K" }] as never), "Q4_K_M");
  const tooBig = files([variant({ name: "Q2_K" }), variant({ name: "Q4_K_M", fit: "none" })]);
  assert.equal(recommendedVariant(tooBig, []), "Q2_K");
  assert.equal(recommendedVariant(files([variant({ fit: "none" })]), []), null);
});

test("downloads update in place as progress arrives, and the running one of a variant is found", () => {
  const a = { job_id: "a", repo: "org/m-GGUF", variant: "Q4_K_M", done_bytes: 0, total_bytes: 100, state: "running" } as never;
  const b = { job_id: "b", repo: "org/m-GGUF", variant: "Q8_0", done_bytes: 0, total_bytes: 100, state: "running" } as never;
  let jobs = mergeJob(mergeJob([], a), b);
  jobs = mergeJob(jobs, { ...(a as object), done_bytes: 42 } as never);
  assert.equal(jobs.length, 2);
  assert.equal(percentOf(jobs[0]), 42);
  assert.equal(runningJob(jobs, "org/m-GGUF", "q4_k_m")?.job_id, "a");
  jobs = mergeJob(jobs, { ...(a as object), done_bytes: 100, state: "done" } as never);
  assert.equal(runningJob(jobs, "org/m-GGUF", "Q4_K_M"), undefined);
  assert.equal(percentOf(jobs[0]), 100);
});

test("failed and finished downloads can be dismissed; running ones always show", () => {
  const job = (id: string, state: string) => ({ job_id: id, state }) as never;
  const jobs = [job("r", "running"), job("f", "failed"), job("c", "cancelled"), job("d", "done")];
  const ids = (list: { job_id: string }[]) => list.map((j) => j.job_id);
  assert.deepEqual(ids(shownJobs(jobs, new Set())), ["r", "f", "c", "d"]);
  assert.deepEqual(ids(shownJobs(jobs, new Set(["f", "d", "r"]))), ["r", "c"]);
  assert.deepEqual(ids(shownJobs(jobs, new Set(), false)), ["r", "f"], "the browser shows running and failed ones");
  assert.deepEqual(ids(shownJobs(jobs, new Set(["f"]), false)), ["r"]);
  assert.ok(browserSource().includes("onClick={() => onDismiss(status.job.job_id)}>Dismiss"), "a failed download of the chosen quantisation can be dismissed");
  assert.match(src("models/local/HfDownload.tsx"), /onDismiss=\{\(\) => setDismissed/);
});

test("while local models are off the browser says why nothing downloads and offers to turn them on", () => {
  assert.match(downloadBlock({ local_enabled: false }) ?? "", /Local models are off/);
  assert.equal(downloadBlock({ local_enabled: true }), null);
  assert.equal(downloadBlock(null), null);
  const browser = browserSource();
  assert.match(browser, /setLocalEnabled\(/, "the enable action writes models.local.enabled");
  assert.match(browser, /wideningCaller\(client\)\.call\(method, params\)/, "as the user, on a server too");
  assert.match(browser, /Turn on local models/);
  assert.match(browser, /disabled=\{blocked \|\|/, "Download is disabled while they are off");
});

test("the model card is untrusted text: front matter left out, no HTML, no images fetched, no live links", () => {
  assert.equal(cardBody("---\nlicense: mit\ntags: [a]\n---\n# Title\n\nBody"), "# Title\n\nBody");
  assert.equal(cardBody("# No front matter"), "# No front matter");
  const browser = browserSource();
  assert.match(browser, /<Markdown[^>]*\bskipHtml\b/);
  assert.match(browser, /img: \(\{ alt \}\)/);
  assert.match(browser, /a: \(\{ children, href \}\) => \(\s*<span/);
  assert.doesNotMatch(browser, /rehype-raw|dangerouslySetInnerHTML|<img\b|<a\b/);
});

test("numbers and dates read briefly", () => {
  assert.equal(countText(950), "950");
  assert.equal(countText(1250), "1.3K");
  assert.equal(countText(2_000_000), "2M");
  const now = Date.parse("2026-12-13T00:00:00Z");
  assert.equal(updatedText("2026-12-12T12:00:00Z", now), "today");
  assert.equal(updatedText("2026-12-10T00:00:00Z", now), "3 days ago");
  assert.equal(updatedText("2026-09-01T00:00:00Z", now), "3 months ago");
  assert.equal(updatedText("not a date", now), null);
});

test("the titlebar's tool group has the Model browser button, which opens the modal", () => {
  const app = appSource();
  const tools = app.slice(app.indexOf('<div className="titlebar-tools">'));
  const group = tools.slice(0, tools.indexOf("</div>"));
  assert.match(group, /label="Model browser"/);
  assert.match(group, /onClick=\{\(\) => setShowModelBrowser\(/);
  assert.match(app, /\{showModelBrowser && \(\s*<ModelBrowser\b/);
  // Done downloading, the browser hands over to the Local models page.
  assert.match(app, /onOpenLocalModels=\{\(\) => \{\s*setShowModelBrowser\(false\);\s*openLocalModels\(\);/);
});

test("the runtime overhead follows the daemon's terms and grows with the context", () => {
  const MIB = 1024 ** 2;
  assert.equal(overheadOf({}, 65536), RUNTIME_OVERHEAD_BYTES);
  // A small vocabulary stays at the 512 MiB floor at a short context.
  const small = { overhead_base_bytes: 256 * MIB + 512 * 32000 * 4, overhead_bytes_per_token: 2048 * 8 };
  assert.equal(overheadOf(small, 1024), RUNTIME_OVERHEAD_BYTES);
  // Qwen3-Coder's 151,936-token vocabulary is above the floor from the start.
  const terms = { overhead_base_bytes: 256 * MIB + 512 * 151936 * 4, overhead_bytes_per_token: 2048 * 8 };
  assert.equal(overheadOf(terms, 65536), terms.overhead_base_bytes + terms.overhead_bytes_per_token * 65536);
  // The badge moves with the overhead too: a model that fits at 8K with the flat figure
  // no longer fits whole at 64K once the overhead grows.
  const budget = { vram: 16 * GIB, ram: 64 * GIB, unified: false };
  const tight = variant({ size_bytes: 14 * GIB, kv_bytes_per_token: { f16: 16384, q8_0: 8704, q4_0: 4608 }, ...terms });
  assert.equal(estimateVariant(tight, 8192, "q8_0", budget, false).fit, "gpu");
  assert.notEqual(estimateVariant(tight, 65536, "q8_0", budget, false).fit, "gpu");
  assert.ok(overheadOf(terms, 65536) > overheadOf(terms, 8192));
});

// ---- The layout after a desktop model-search window ----------------------------------------------

test("result cards: two compact lines, the name, then owner · parameters · downloads · likes · updated, and a full accessible name", () => {
  const now = Date.parse("2026-12-13T00:00:00Z");
  const [card] = searchItems(
    [
      {
        repo: "unsloth/Qwen3-8B-GGUF",
        author: "unsloth",
        downloads: 123456,
        likes: 789,
        gated: false,
        updated: "2026-12-10T00:00:00Z",
        task: "text-generation",
        tags: ["gguf", "qwen3", "region:us", "license:apache-2.0", "base_model:Qwen/Qwen3-8B", "unsloth"],
        parameters: 8_190_000_000,
        chat: true,
      },
    ],
    [{ repo: "unsloth/Qwen3-8B-GGUF" }] as never,
    now,
  );
  assert.deepEqual(card, {
    repo: "unsloth/Qwen3-8B-GGUF",
    name: "Qwen3-8B-GGUF",
    owner: "unsloth",
    reason: null,
    parameters: "8.2B",
    downloads: 123456,
    likes: 789,
    updated: "3 days ago",
    updatedShort: "3 d",
    gated: false,
    refusalsRemoved: null,
    recommended: true,
  });
  assert.deepEqual(cardFacts(card), { owner: "unsloth", parameters: "8.2B", downloads: "123.5K", likes: "789", updated: "3 d" });
  assert.equal(
    cardLabel(card),
    "Qwen3-8B-GGUF by unsloth, 8.2B parameters, 123,456 downloads, 789 likes, updated 3 days ago, recommended for this machine",
  );
  assert.equal(updatedShort("2026-11-01T00:00:00Z", now), "1 mo");
  assert.equal(updatedShort("2026-12-12T20:00:00Z", now), "today");
  assert.equal(updatedShort("2024-12-01T00:00:00Z", now), "2 y");
  const browser = browserSource();
  assert.match(browser, /aria-label=\{cardLabel\(item\)\}/);
  assert.match(browser, /<span className="model-result-head" aria-hidden="true">/);
  assert.match(browser, /<span className="model-result-meta" aria-hidden="true">/);
  assert.doesNotMatch(browser, /model-result-line/, "no tags line on the cards");
  assert.deepEqual(splitRepo("loose"), { name: "loose", owner: "" });
});

test("recommended cards: one per repository, marked, with the reason in their tooltip and accessible name", () => {
  const items = recommendationItems([
    { repo: "Qwen/Qwen3-8B-GGUF", variant: "Q4_K_M", reason: "fits on the GPU", parameters: 8e9 },
    { repo: "Qwen/Qwen3-8B-GGUF", variant: "Q8_0", reason: "fits on the GPU" },
    { repo: "google/gemma-3-4b-it-GGUF", variant: "Q4_K_M", reason: "small and fast" },
  ] as never);
  assert.match(cardLabel(items[0]), /^Qwen3-8B-GGUF by Qwen, 8B parameters, recommended for this machine, fits on the GPU$/);
  assert.deepEqual(items.map((item) => [item.name, item.owner, item.reason, item.recommended]), [
    ["Qwen3-8B-GGUF", "Qwen", "fits on the GPU", true],
    ["gemma-3-4b-it-GGUF", "google", "small and fast", true],
  ]);
});

test("up and down move the list's selection and stop at the ends; Enter opens it", () => {
  assert.equal(moveIndex(-1, 1, 3), 0);
  assert.equal(moveIndex(-1, -1, 3), 2);
  assert.equal(moveIndex(0, -1, 3), 0);
  assert.equal(moveIndex(1, 1, 3), 2);
  assert.equal(moveIndex(2, 1, 3), 2);
  assert.equal(moveIndex(0, 1, 0), -1);
  const browser = browserSource();
  assert.match(browser, /role="listbox"\s+tabIndex=\{0\}\s+aria-labelledby=/);
  assert.match(browser, /aria-activedescendant=\{active >= 0/);
  assert.match(browser, /event\.key === "Enter"\) \{\s*event\.preventDefault\(\);\s*open\(active\);/);
  assert.match(browser, /placeholder="Search models on Hugging Face"/);
  assert.match(browser, /<Dialog label="Model browser" title="Model browser" bare className="model-browser-window"/);
});

test("each quantisation's compatibility line, by fit, in words and a tone", () => {
  assert.deepEqual(compatibility("gpu"), { tone: "ok", text: "Full GPU offload possible" });
  assert.deepEqual(compatibility("gpu_experts_in_ram", 12), { tone: "experts", text: "Full GPU offload, experts in RAM (12 layers)" });
  assert.deepEqual(compatibility("gpu_experts_in_ram", 1), { tone: "experts", text: "Full GPU offload, experts in RAM (1 layer)" });
  assert.deepEqual(compatibility("partial"), { tone: "warn", text: "Partial GPU offload possible" });
  assert.deepEqual(compatibility("cpu"), { tone: "cpu", text: "CPU only" });
  assert.deepEqual(compatibility("none"), { tone: "danger", text: "Likely too large for this machine" });
  // The lines follow the slider: a quantisation that fits whole at 8K is partial at 128K.
  const budget = { vram: 8 * GIB, ram: 16 * GIB, unified: false };
  const v = variant();
  assert.equal(compatibility(estimateVariant(v, 8192, "f16", budget, false).fit).text, "Full GPU offload possible");
  assert.equal(compatibility(estimateVariant(v, 131072, "f16", budget, false).fit).text, "Partial GPU offload possible");
});

test("the memory strip names weights, KV cache at the context and type, runtime and total", () => {
  const estimate = { kv: 3.2 * GIB, overhead: 1.5 * GIB, total: 21.2 * GIB, estimate: false };
  assert.equal(memoryStrip(16.5 * GIB, estimate, 65536, "q8_0"), "Weights 16.5 GiB · KV cache 3.2 GiB at 64K (q8_0) · Runtime 1.5 GiB · Total 21.2 GiB");
  assert.equal(
    memoryStrip(16.5 * GIB, { ...estimate, estimate: true }, 8192, "f16"),
    "Weights 16.5 GiB · KV cache 3.2 GiB at 8K (f16, estimate) · Runtime 1.5 GiB · Total 21.2 GiB",
  );
  assert.equal(memoryStrip(4 * GIB, { ...estimate, kv: null }, 4096, "q4_0").split(" · ")[1], "KV cache unknown at 4K (q4_0)");
  // From the real estimate: the strip's parts add up to the total.
  const v = variant();
  const e = estimateVariant(v, 8192, "q8_0", { vram: 8 * GIB, ram: 16 * GIB, unified: false }, false);
  assert.equal(e.total, 4 * GIB + (e.kv ?? 0) + e.overhead);
});

test("the Download options menu lists every quantisation with its size and fit, the recommended marked, keyboard and focus handled", () => {
  const browser = browserSource();
  assert.match(browser, /aria-label="Download options"\s+aria-haspopup="listbox"\s+aria-expanded=\{open\}/);
  assert.match(browser, /role="listbox"\s+tabIndex=\{0\}\s+aria-label="Quantizations"/);
  assert.match(browser, /<Compatibility estimate=\{estimateOf\(variant\)\} \/>/);
  assert.match(browser, /variant\.name === best && \(\s*<span className="model-result-marker">\s*<Sparkles aria-hidden="true" \/> Recommended/);
  // The keys go through menuKey (tested below); a consumed key is kept from the dialog.
  assert.match(browser, /const action = menuKey\(event\.key, active, variants\.length\);/);
  assert.match(browser, /if \(action\.kind !== "close" \|\| action\.consume\) \{\s*event\.preventDefault\(\);/);
  assert.match(browser, /else close\(action\.focusChevron\);/);
  assert.match(browser, /if \(focus\) chevron\.current\?\.focus\(\);/);
  assert.match(browser, /if \(closesMenu\(target, /);
  // The main button names the chosen quantisation and its size.
  assert.match(browser, /aria-label=\{`Download \$\{current\.name\}, \$\{bytesText\(current\.size_bytes\)\}`\}/);
});

test("a quantisation's download: progress with Cancel while running, Downloaded with Local models once done, failure dismissable", () => {
  const job = (id: string, state: string, variant = "Q4_K_M") => ({ job_id: id, repo: "org/m-GGUF", variant, state, done_bytes: 50, total_bytes: 100 }) as never;
  const v = { name: "Q4_K_M", model_id: "m-Q4_K_M" };
  assert.equal(variantStatus([], new Set(), [], "org/m-GGUF", v).kind, "idle");
  assert.equal(variantStatus([job("a", "running")], new Set(), [], "org/m-GGUF", v).kind, "running");
  assert.equal(variantStatus([job("a", "done")], new Set(), [], "org/m-GGUF", v).kind, "done");
  assert.equal(variantStatus([], new Set(), [{ id: "m-Q4_K_M", repo: "org/m-GGUF" }], "org/m-GGUF", v).kind, "done", "found among the local models");
  assert.equal(variantStatus([], new Set(), [{ id: "m-Q4_K_M", repo: "other/x" }], "org/m-GGUF", v).kind, "idle", "another repository's file of the same name");
  assert.equal(variantStatus([job("f", "failed")], new Set(), [], "org/m-GGUF", v).kind, "failed");
  assert.equal(variantStatus([job("f", "failed")], new Set(["f"]), [], "org/m-GGUF", v).kind, "idle");
  assert.equal(variantStatus([job("a", "running", "Q8_0")], new Set(), [], "org/m-GGUF", v).kind, "idle");
  const browser = browserSource();
  assert.match(browser, /<progress[\s\S]*?Cancel/);
  assert.match(browser, /if \(status\.kind === "running"\) return <DownloadProgress/);
  assert.match(browser, /Downloaded \{current\.name\}[\s\S]*?Open Local models/);
});

test("the Hugging Face link is built only for an owner/name repository", () => {
  assert.equal(hubUrl("Qwen/Qwen3-8B-GGUF"), "https://huggingface.co/Qwen/Qwen3-8B-GGUF");
  assert.equal(hubUrl("javascript:alert(1)"), null);
  assert.equal(hubUrl("a/b/c"), null);
  assert.equal(hubUrl("../x/y"), null);
});

test("the slider opens at the recommendation's context for a recommended repository, snapped to the trained context, and keeps the user's choice", () => {
  const recommended = { context: 65536, recommendations: [{ repo: "Qwen/Qwen3-8B-GGUF" }] } as never;
  assert.equal(startContext("Qwen/Qwen3-8B-GGUF", recommended), 65536);
  assert.equal(startContext("other/x-GGUF", recommended), 8192, "a searched repository the ranking does not name");
  assert.equal(startContext("Qwen/Qwen3-8B-GGUF", null), 8192, "before the recommendations arrive");
  // The slider's steps stop at the trained context: 64K on a 32K model opens at 32K.
  const steps = contextSteps(files([variant({ context_trained: 32768 })]));
  const found = steps.findIndex((step) => step >= 65536);
  assert.equal(steps[found < 0 ? steps.length - 1 : found], 32768);
  const browser = browserSource();
  assert.match(browser, /openContext=\{startContext\(selected, recommended\)\}/);
  assert.match(browser, /useState\(openContext\)/);
  assert.match(browser, /if \(!contextChosen\) setContext\(openContext\);/);
  assert.match(browser, /onContext=\{\(index\) => \{\s*setContextChosen\(true\);/);
});

// The desktop's tests run under node's runner with no DOM (no jsdom or browser in the unit tests),
// so the menu's behaviour is tested through the pure functions the component calls for every key
// and every outside press; the source checks above tie the component to them.
test("menu keys: arrows and Home/End move, Enter and Space choose, Esc closes and is kept from the dialog, Tab lets focus go", () => {
  assert.deepEqual(menuKey("ArrowDown", 0, 3), { kind: "move", active: 1 });
  assert.deepEqual(menuKey("ArrowDown", 2, 3), { kind: "move", active: 2 });
  assert.deepEqual(menuKey("ArrowUp", 0, 3), { kind: "move", active: 0 });
  assert.deepEqual(menuKey("Home", 2, 3), { kind: "move", active: 0 });
  assert.deepEqual(menuKey("End", 0, 3), { kind: "move", active: 2 });
  assert.deepEqual(menuKey("Enter", 1, 3), { kind: "choose", index: 1 });
  assert.deepEqual(menuKey(" ", 2, 3), { kind: "choose", index: 2 });
  assert.equal(menuKey("Enter", -1, 3), null);
  // Esc closes only the menu: consumed (the dialog's Esc sees it prevented) and focus back on the chevron.
  assert.deepEqual(menuKey("Escape", 1, 3), { kind: "close", focusChevron: true, consume: true });
  assert.deepEqual(menuKey("Tab", 1, 3), { kind: "close", focusChevron: false, consume: false });
  assert.equal(menuKey("a", 1, 3), null);
});

test("a press outside the menu closes it; on the menu, its chevron or a Select's list it does not", () => {
  const plain = { closest: () => null };
  const inSelectList = { closest: (selector: string) => (selector === ".select-list" ? {} : null) };
  assert.equal(closesMenu(plain, false, false), true);
  assert.equal(closesMenu(plain, true, false), false);
  assert.equal(closesMenu(plain, false, true), false);
  assert.equal(closesMenu(inSelectList, false, false), false);
  assert.equal(closesMenu(null, false, false), true);
});

test("a model whose refusals were removed says so, with the reason, on its card and in its details", () => {
  const model = { author: "acme", downloads: 0, likes: 0, gated: false, tags: [], chat: true };
  const [flagged, clean] = searchItems(
    [
      { ...model, repo: "acme/Qwen3.5-9B-GGUF", refusals_removed: 'a card tag says "uncensored"' },
      { ...model, repo: "acme/Qwen4-35B-GGUF" },
    ],
    [],
  );
  assert.equal(flagged.refusalsRemoved, 'a card tag says "uncensored"');
  assert.match(cardLabel(flagged), /refusals removed: a card tag says "uncensored"/);
  assert.equal(clean.refusalsRemoved, null);
  assert.doesNotMatch(cardLabel(clean), /refusals/);
  const badge = (value: string) => new RegExp(`\\{${value} && \\(\\s*<Badge tone="warn" title=\\{refusalsRemovedTitle\\(${value}\\)\\}>\\s*refusals removed`);
  assert.match(src("models/browser/ResultCard.tsx"), badge("item\\.refusalsRemoved"));
  assert.match(src("models/browser/RepoTitle.tsx"), badge("refusalsRemoved"));
});

test("the Cursus runtime is labelled, local, and named in the specs the desktop builds", () => {
  const listed = { id: "princeps", runtime: "cursus", quantization: null, context: null, vram_bytes: 0, ram_bytes: 0, gpu_layers: 0, loaded: false, problem: "x" } as unknown as LocalModelRow;
  assert.equal(localSpec(listed), "cursus:princeps");
  assert.ok(localDescription(listed).endsWith("Cursus"), localDescription(listed));
  assert.equal(isLocalModel(localSpec(listed), []), true);
});
