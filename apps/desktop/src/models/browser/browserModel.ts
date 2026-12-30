// The model browser's data and rules, free of React so tests drive them without a window
// (test/modelBrowser.test.ts): the Hub search the filter bar asks for, the KV cache of a variant at
// the context length and cache type the user picks (recomputed here from the per-token figures the
// daemon reports, so moving the slider needs no daemon call), the total and the fit badge, the
// variant to recommend, the downloads list as progress reports arrive, and the model card's text.
//
// Everything that comes from the Hub (names, tags, the card) is untrusted text: it is shown as
// text, never as HTML, and never acted on.

import type {
  DownloadJob,
  HardwareInfo,
  HfCardResult,
  HfFilesResult,
  HfModelSummary,
  HfSearchParams,
  HfSearchResult,
  HfVariant,
  LocalModelListResult,
  ModelRecommendResult,
  ModelRecommendation,
} from "@imperium/protocol";

/** Calls a daemon method; the app's `DaemonClient.call` fits. */
export type Call = <T>(method: string, params?: unknown) => Promise<T>;

// ---- Search ---------------------------------------------------------------------------------------

export type Library = NonNullable<HfSearchParams["library"]>;
export type Sort = NonNullable<HfSearchParams["sort"]>;

/** What the filter bar holds. An empty query shows the recommendations instead of a search. */
export type Filters = { query: string; library: Library; task: string; sort: Sort };

export const DEFAULT_FILTERS: Filters = { query: "", library: "gguf", task: "", sort: "trending" };

/** How many results one search asks for. */
export const SEARCH_LIMIT = 40;

export const LIBRARY_OPTIONS: { value: Library; label: string }[] = [
  { value: "gguf", label: "GGUF (llama.cpp)" },
  { value: "safetensors", label: "Safetensors (vLLM)" },
];

/** Hub tasks (`pipeline_tag`) worth filtering a model search by; "" is any task. */
export const TASK_OPTIONS: { value: string; label: string }[] = [
  { value: "", label: "Any task" },
  { value: "text-generation", label: "Text generation" },
  { value: "image-text-to-text", label: "Vision (image and text)" },
  { value: "feature-extraction", label: "Embeddings" },
];

/**
 * The sort choices. The Hub has no relevance order the daemon passes on, so *Best match* is the
 * Hub's trending score (what people use now, among the names that match), and says so.
 */
export const SORT_OPTIONS: { value: Sort; label: string; description?: string }[] = [
  { value: "trending", label: "Best match", description: "Matching names, trending on the Hub first" },
  { value: "downloads", label: "Most downloads" },
  { value: "likes", label: "Most likes" },
  { value: "updated", label: "Recently updated" },
];

/** Whether the filter bar asks for a search (some words typed) rather than the recommendations. */
export const isSearch = (filters: Filters): boolean => filters.query.trim() !== "";

/** The `models.hf_search` parameters for the filter bar: blank fields are left out. */
export function searchParams(filters: Filters): HfSearchParams {
  const params: HfSearchParams = { library: filters.library, sort: filters.sort, limit: SEARCH_LIMIT };
  const query = filters.query.trim();
  if (query) params.query = query;
  if (filters.task) params.task = filters.task;
  return params;
}

/** The daemon calls the browser makes, over an injected `call`. */
export function browserApi(call: Call) {
  return {
    search: (filters: Filters) => call<HfSearchResult>("models.hf_search", searchParams(filters)).then((result) => result.models),
    recommend: (context: number) => call<ModelRecommendResult>("models.recommend", { need: "chat", limit: 10, context }),
    files: (repo: string) => call<HfFilesResult>("models.hf_files", { repo, revision: null }),
    card: (repo: string) => call<HfCardResult>("models.hf_card", { repo }),
    download: (files: Pick<HfFilesResult, "repo" | "revision">, variant: string, mmproj: boolean) =>
      call<DownloadJob>("models.download", { repo: files.repo, revision: files.revision, quant: variant, file: null, mmproj }),
    downloads: () => call<{ jobs: DownloadJob[] }>("models.downloads").then((result) => result.jobs),
    cancel: (jobId: string) => call("models.download_cancel", { job_id: jobId }),
  };
}

// ---- KV cache, total and fit ----------------------------------------------------------------------

export type KvType = "f16" | "q8_0" | "q4_0";

export const KV_TYPES: { value: KvType; label: string; description: string }[] = [
  { value: "f16", label: "f16", description: "Full precision (llama.cpp's default)" },
  { value: "q8_0", label: "q8_0", description: "About half the memory, near-identical output" },
  { value: "q4_0", label: "q4_0", description: "About a quarter of the memory, some loss" },
];

/** Context lengths the slider offers, in tokens. */
export const CONTEXT_STEPS = [2048, 4096, 8192, 16384, 32768, 65536, 131072];

/** The context the slider starts at: what the daemon reported its estimate for. */
export const DEFAULT_CONTEXT = 8192;

/**
 * The context lengths the slider offers for a repository: up to the context the model was trained
 * for (`context_trained`, the smallest any variant reports), with that length itself as the last
 * step. Without it, a reported estimate below 8192 is the trained context (the daemon reports at
 * the smaller of the two); failing that every step is offered.
 */
export function contextSteps(files: Pick<HfFilesResult, "variants">): number[] {
  const known = (values: (number | undefined)[]) => values.filter((tokens): tokens is number => tokens != null && tokens > 0);
  const trained = known(files.variants.map((variant) => variant.context_trained));
  const reported = known(files.variants.map((variant) => variant.kv_context));
  const limit = trained.length > 0 ? Math.min(...trained) : reported.length > 0 && Math.min(...reported) < DEFAULT_CONTEXT ? Math.min(...reported) : null;
  if (limit === null) return CONTEXT_STEPS;
  const below = CONTEXT_STEPS.filter((step) => step < limit);
  return [...below, limit];
}

/**
 * The context the slider opens at for `repo`: the one `models.recommend` worked its ranking out at
 * when it recommends the repository (so the lines agree with the recommendation), else the
 * default. The slider snaps it to its steps and stops at the trained context.
 */
export function startContext(repo: string, recommended: Pick<ModelRecommendResult, "context" | "recommendations"> | null): number {
  return recommended && recommended.context > 0 && recommended.recommendations.some((rec) => rec.repo === repo) ? recommended.context : DEFAULT_CONTEXT;
}

/** Compute buffers and runtime state beyond weights and KV cache: the daemon's planner uses the same. */
export const RUNTIME_OVERHEAD_BYTES = 512 * 1024 ** 2;

type KvShape = Pick<HfVariant, "kv_bytes_per_token" | "kv_window" | "kv_window_bytes_per_token">;

/**
 * The KV cache of a variant at `context` tokens with a `type` cache, from the per-token figures:
 * `full × context + window × min(context, kv_window)`. Null when the daemon could not work them out.
 */
export function kvBytes(variant: KvShape, context: number, type: KvType): number | null {
  const full = variant.kv_bytes_per_token;
  if (!full) return null;
  const windowed = variant.kv_window_bytes_per_token && variant.kv_window != null ? variant.kv_window_bytes_per_token[type] * Math.min(context, variant.kv_window) : 0;
  return full[type] * context + windowed;
}

export type Fit = HfVariant["fit"];

/** Memory a model may use with nothing else loaded. */
export type Budget = { vram: number; ram: number; unified: boolean };

/**
 * The budget from the machine's hardware: every GPU's VRAM, and the RAM less the headroom the
 * daemon keeps for everything else (the difference between what is free and what it allows).
 */
export function budgetOf(hardware: HardwareInfo | null | undefined): Budget | null {
  if (!hardware) return null;
  // The daemon's own total budget (Budget::total: only the GPUs it plans on, RAM less the configured
  // headroom), the one `models.hf_files` and `models.recommend` fit against. An older daemon that
  // does not report it gets the previous approximation.
  if (hardware.budget_total_vram_bytes != null && hardware.budget_total_ram_bytes != null) {
    return { vram: hardware.budget_total_vram_bytes, ram: hardware.budget_total_ram_bytes, unified: hardware.unified_memory };
  }
  const headroom = Math.max(0, hardware.ram_available_bytes - hardware.budget_ram_bytes);
  return {
    vram: hardware.gpus.reduce((sum, gpu) => sum + gpu.vram_total_bytes, 0),
    ram: Math.max(0, hardware.ram_total_bytes - headroom),
    unified: hardware.unified_memory,
  };
}

/** Whether the app runs on Linux, from the webview's user agent (Android is not Linux here). */
export const isLinux = (userAgent: string): boolean => /linux/i.test(userAgent) && !/android/i.test(userAgent);

/** The KV cache the daemon assumes when it cannot work one out: a fifth of the weights. */
export const UNKNOWN_KV_FRACTION = 0.2;

/** The layer count the daemon assumes for a model not on disk yet, to split it by. */
export const ASSUMED_LAYERS = 32;

/** A mixture-of-experts model's expert tensors: one layer's share, and the layers that have them. */
export type Experts = { perLayer: number; first: number; layers: number };

/** The experts of a variant, or null for a dense model. One layer's share is `expert_bytes / expert_layers`. */
export function expertsOf(variant: Pick<HfVariant, "expert_bytes" | "expert_first_layer" | "expert_layers">): Experts | null {
  const { expert_bytes: bytes, expert_layers: layers } = variant;
  if (!bytes || !layers) return null;
  return { perLayer: Math.floor(bytes / layers), first: variant.expert_first_layer ?? 0, layers };
}

/** Expert bytes kept in RAM by `--n-cpu-moe moe`: those of the expert layers among layers `0..moe`. */
const expertBytesInFirst = (experts: Experts | null, moe: number): number =>
  experts ? experts.perLayer * Math.min(Math.max(0, moe - experts.first), experts.layers) : 0;

/** How a variant would load: the fit and, with `gpu_experts_in_ram`, the layers whose experts stay in RAM. */
export type Placement = { fit: Fit; moeLayers: number };

/**
 * The daemon's placement of a model not on disk yet (`planner::place` over `Footprint::estimate`):
 * every layer on the GPU (with the experts of the first `moe` layers in RAM when `moe` > 0), else
 * the layers split between GPU and RAM, else all on the CPU, else nothing.
 */
function place(weights: number, kv: number, budget: Budget, experts: Experts | null, autoMoe: boolean, overhead: number = RUNTIME_OVERHEAD_BYTES): { all: boolean; gpuLayers: number; moe: number } | null {
  const required = weights + kv + overhead;
  if (budget.unified || budget.vram === 0) {
    return required <= budget.ram ? { all: budget.unified, gpuLayers: budget.unified ? ASSUMED_LAYERS : 0, moe: 0 } : null;
  }
  const wholeFits = (moe: number) => {
    const inRam = expertBytesInFirst(experts, moe);
    return required - Math.min(inRam, required) <= budget.vram && inRam <= budget.ram;
  };
  let moe = 0;
  if (autoMoe && experts) {
    const last = experts.first + experts.layers;
    for (let candidate = 0; candidate <= last; candidate++) {
      if (wholeFits(candidate)) {
        moe = candidate;
        break;
      }
    }
  }
  if (wholeFits(moe)) return { all: true, gpuLayers: ASSUMED_LAYERS, moe };
  const inRam = expertBytesInFirst(experts, moe);
  const perLayer = Math.max(1, Math.ceil((Math.max(0, weights - inRam) + kv) / ASSUMED_LAYERS));
  const room = Math.max(0, budget.vram - overhead);
  const gpuLayers = Math.min(Math.floor(room / perLayer), ASSUMED_LAYERS - 1);
  const vram = gpuLayers === 0 ? 0 : gpuLayers * perLayer + overhead;
  const ram = (ASSUMED_LAYERS - gpuLayers) * perLayer + (gpuLayers === 0 ? overhead : 0) + inRam;
  return ram <= budget.ram && vram <= budget.vram ? { all: false, gpuLayers, moe } : null;
}

/**
 * How a variant of `weights` bytes with a `kv`-byte cache would load within the total budget,
 * by the daemon's rules (`suggest::fit_moe`): GGUF (llama.cpp) all on the GPU, else on the GPU
 * with the experts of the fewest first layers in RAM (a mixture-of-experts model), else split
 * across GPU and RAM, else on the CPU; safetensors (vLLM, Cursus) only on Linux and only all on the
 * GPU. `linux`: the app runs on Linux.
 */
export function fitOf(weights: number, kv: number, budget: Budget, runtime: HfVariant["runtime"], linux: boolean, experts: Experts | null = null, overhead: number = RUNTIME_OVERHEAD_BYTES): Placement {
  const total = weights + kv + overhead;
  if (runtime !== "llamacpp") {
    const room = budget.unified ? budget.ram : budget.vram;
    return { fit: linux && total <= room ? "gpu" : "none", moeLayers: 0 };
  }
  const plainPlaced = place(weights, kv, budget, null, false, overhead);
  const plain: Fit = !plainPlaced ? "none" : plainPlaced.all ? "gpu" : plainPlaced.gpuLayers > 0 ? "partial" : "cpu";
  if (plain === "gpu" || !experts || budget.unified) return { fit: plain, moeLayers: 0 };
  const moe = place(weights, kv, budget, experts, true, overhead);
  return moe && moe.all && moe.moe > 0 ? { fit: "gpu_experts_in_ram", moeLayers: moe.moe } : { fit: plain, moeLayers: 0 };
}

/** Fits from best to worst: a longer context or a larger cache type never moves a variant up. */
export const FIT_ORDER: Fit[] = ["gpu", "gpu_experts_in_ram", "partial", "cpu", "none"];

export type VariantEstimate = {
  /** The KV cache at the chosen context and type; null when unknown. */
  kv: number | null;
  /** Weights, KV cache (a fifth of the weights when unknown) and runtime overhead. */
  total: number;
  /** The runtime overhead at this context (`overheadOf`). */
  overhead: number;
  fit: Fit;
  /** With `gpu_experts_in_ram`, the layers whose experts stay in RAM (`--n-cpu-moe`). */
  moeLayers: number;
  /** The KV figure is an estimate (an attention kind counted as full attention) or missing. */
  estimate: boolean;
};

/**
 * A variant at the chosen context and cache type. Every fit is worked out here against the one
 * total budget the daemon uses for downloads (`budgetOf`), by the daemon's rules for the
 * variant's runtime, so a badge moves only with the context and cache type; an unknown KV cache
 * counts as a fifth of the weights, as the daemon counts it. Without a budget the daemon's fit
 * stands.
 */
export function estimateVariant(variant: HfVariant, context: number, type: KvType, budget: Budget | null, linux: boolean): VariantEstimate {
  const known = kvBytes(variant, context, type);
  const kv = known ?? Math.floor(variant.size_bytes * UNKNOWN_KV_FRACTION);
  const overhead = overheadOf(variant, context);
  const total = variant.size_bytes + kv + overhead;
  const placed: Placement = budget
    ? // With an unknown KV cache the daemon falls back to its plain fit (no expert split): so does this.
      fitOf(variant.size_bytes, kv, budget, variant.runtime, linux, known === null ? null : expertsOf(variant), overhead)
    : { fit: variant.fit, moeLayers: variant.cpu_moe_layers ?? 0 };
  return { kv: known, total, overhead, ...placed, estimate: known === null || variant.kv_estimate === "estimate" };
}

/**
 * The runtime overhead the daemon plans with at `context` tokens (`planner::runtime_overhead`):
 * `max(512 MiB, overhead_base_bytes + overhead_bytes_per_token × context)`, or the flat 512 MiB when
 * the daemon could not read the model's embedding width or vocabulary.
 */
export function overheadOf(variant: Pick<HfVariant, "overhead_base_bytes" | "overhead_bytes_per_token">, context: number): number {
  const { overhead_base_bytes: base, overhead_bytes_per_token: perToken } = variant;
  if (base == null || perToken == null) return RUNTIME_OVERHEAD_BYTES;
  return Math.max(RUNTIME_OVERHEAD_BYTES, base + perToken * context);
}

/** The fit in words: the badge never relies on colour alone. */
export const FIT_LABEL: Record<Fit, string> = {
  gpu: "GPU",
  gpu_experts_in_ram: "GPU + experts in RAM",
  partial: "partial GPU",
  cpu: "CPU",
  none: "too large",
};

/** The badge's words: "GPU + experts in RAM (12 layers)" names the layers. */
export function fitText(fit: Fit, moeLayers = 0): string {
  return fit === "gpu_experts_in_ram" && moeLayers > 0 ? `${FIT_LABEL[fit]} (${moeLayers} layer${moeLayers === 1 ? "" : "s"})` : FIT_LABEL[fit];
}

export const FIT_TONE: Record<Fit, "ok" | "accent" | "neutral" | "danger"> = {
  gpu: "ok",
  gpu_experts_in_ram: "ok",
  partial: "accent",
  cpu: "neutral",
  none: "danger",
};

/**
 * The variant to recommend in a repository: the one `models.recommend` chose for it, else the
 * daemon's default pick (`hf_files.default`) when that fits, else the first that fits on the GPU.
 */
export function recommendedVariant(files: HfFilesResult, recommendations: ModelRecommendation[]): string | null {
  const names = files.variants.map((variant) => variant.name);
  const chosen = recommendations.find((rec) => rec.repo === files.repo && names.includes(rec.variant));
  if (chosen) return chosen.variant;
  const byName = (name: string | null) => files.variants.find((variant) => variant.name === name);
  const fallback = byName(files.default);
  if (fallback && fallback.fit !== "none") return fallback.name;
  return files.variants.find((variant) => variant.fit === "gpu")?.name ?? null;
}

// ---- Downloads ------------------------------------------------------------------------------------

/** The downloads list with `job` added or replaced (progress reports arrive one job at a time). */
export function mergeJob(jobs: DownloadJob[], job: DownloadJob): DownloadJob[] {
  const index = jobs.findIndex((other) => other.job_id === job.job_id);
  return index < 0 ? [...jobs, job] : jobs.map((other, i) => (i === index ? job : other));
}

/**
 * The downloads a list shows: every running one, and the finished ones (failed, cancelled, done)
 * the user has not dismissed. With `finished: false` only running and failed ones, as the model
 * browser shows them.
 */
export function shownJobs(jobs: DownloadJob[], dismissed: ReadonlySet<string>, finished = true): DownloadJob[] {
  return jobs.filter(
    (job) => job.state === "running" || (!dismissed.has(job.job_id) && (finished || job.state === "failed")),
  );
}

/** How far a download has got, 0 to 100. */
export const percentOf = (job: Pick<DownloadJob, "done_bytes" | "total_bytes" | "state">): number =>
  job.state === "done" ? 100 : job.total_bytes > 0 ? Math.floor((job.done_bytes / job.total_bytes) * 100) : 0;

/** The running download of `variant` in `repo`, if any. */
export const runningJob = (jobs: DownloadJob[], repo: string, variant: string): DownloadJob | undefined =>
  jobs.find((job) => job.repo === repo && job.variant.toLowerCase() === variant.toLowerCase() && job.state === "running");

/**
 * Why downloads are not possible now, or null when they are: local models are off
 * (`models.local.enabled`), and the browser offers to turn them on.
 */
export function downloadBlock(listing: Pick<LocalModelListResult, "local_enabled"> | null): string | null {
  if (listing && listing.local_enabled === false) {
    return "Local models are off, so nothing is downloaded. Turn them on to download models; you can still search and compare.";
  }
  return null;
}

// ---- Words ----------------------------------------------------------------------------------------

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

/** "4.7 GiB", or "512 MiB" below one GiB. */
export const bytesText = (bytes: number): string => (bytes >= GIB ? `${(bytes / GIB).toFixed(1)} GiB` : `${Math.round(bytes / MIB)} MiB`);

/** 1234 → "1.2K", 1234567 → "1.2M". */
export function countText(count: number): string {
  if (count >= 1e6) return `${(count / 1e6).toFixed(1).replace(/\.0$/, "")}M`;
  if (count >= 1e3) return `${(count / 1e3).toFixed(1).replace(/\.0$/, "")}K`;
  return String(count);
}

/** 8_030_000_000 → "8B", 494_000_000 → "494M". */
export function parametersText(parameters: number | null | undefined): string | null {
  if (!parameters) return null;
  if (parameters >= 1e9) return `${(parameters / 1e9).toFixed(1).replace(/\.0$/, "")}B`;
  return `${Math.round(parameters / 1e6)}M`;
}

/** 8192 → "8K". */
export const contextText = (tokens: number): string => (tokens >= 1024 ? `${Math.round(tokens / 1024)}K` : String(tokens));

/** When a repository last changed, in words relative to `now`: "today", "3 days ago", "2 months ago". */
export function updatedText(iso: string | undefined, now: number = Date.now()): string | null {
  if (!iso) return null;
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return null;
  const days = Math.floor((now - then) / 86_400_000);
  if (days < 1) return "today";
  if (days < 31) return `${days} day${days === 1 ? "" : "s"} ago`;
  const months = Math.floor(days / 30);
  if (months < 12) return `${months} month${months === 1 ? "" : "s"} ago`;
  const years = Math.floor(days / 365);
  return `${years} year${years === 1 ? "" : "s"} ago`;
}

/** A result's one-line facts: uploader, downloads, likes, parameters, last change. */
export function summaryFacts(model: HfModelSummary, now?: number): string {
  return [
    model.author,
    `${countText(model.downloads)} downloads`,
    `${countText(model.likes)} likes`,
    parametersText(model.parameters),
    updatedText(model.updated, now),
  ]
    .filter(Boolean)
    .join(" · ");
}

/**
 * The card's text to show: the YAML front matter (metadata for the Hub's own page) is left out.
 * It stays untrusted text: the caller renders it as Markdown without HTML, images or live links.
 */
export function cardBody(text: string): string {
  const match = /^﻿?---\r?\n[\s\S]*?\r?\n---\r?\n?/.exec(text);
  return (match ? text.slice(match[0].length) : text).trim();
}

// ---- The list, the download options and the memory strip ------------------------------------------

/** One card of the results list: from a search result or from a recommendation. */
export type ListItem = {
  repo: string;
  /** The repository's name without its owner, in bold. */
  name: string;
  owner: string;
  /** Why it is recommended (the recommendation's reason), for the card's tooltip; null for a search result. */
  reason: string | null;
  parameters: string | null;
  downloads: number | null;
  likes: number | null;
  /** When it last changed, in words ("3 days ago") and short for the card ("3 d", "1 mo"). */
  updated: string | null;
  updatedShort: string | null;
  gated: boolean;
  /** Why it reads as a model whose refusals were removed; null when nothing says so. */
  refusalsRemoved: string | null;
  /** Recommended for this machine. */
  recommended: boolean;
};

/** "Qwen/Qwen3-8B-GGUF" → name "Qwen3-8B-GGUF", owner "Qwen". */
export function splitRepo(repo: string): { name: string; owner: string } {
  const slash = repo.indexOf("/");
  return slash < 0 ? { name: repo, owner: "" } : { name: repo.slice(slash + 1), owner: repo.slice(0, slash) };
}

/** The cards of a search, recommended ones marked. */
export function searchItems(models: HfModelSummary[], recommendations: ModelRecommendation[], now?: number): ListItem[] {
  return models.map((model) => {
    return {
      repo: model.repo,
      ...splitRepo(model.repo),
      owner: model.author || splitRepo(model.repo).owner,
      reason: null,
      parameters: parametersText(model.parameters),
      downloads: model.downloads,
      likes: model.likes,
      updated: updatedText(model.updated, now),
      updatedShort: updatedShort(model.updated, now),
      gated: model.gated,
      refusalsRemoved: model.refusals_removed ?? null,
      recommended: recommendations.some((rec) => rec.repo === model.repo),
    };
  });
}

/** The cards of "Recommended for this machine", one per repository. */
export function recommendationItems(recommendations: ModelRecommendation[]): ListItem[] {
  const seen = new Set<string>();
  return recommendations.flatMap((rec) => {
    if (seen.has(rec.repo)) return [];
    seen.add(rec.repo);
    return [
      {
        repo: rec.repo,
        ...splitRepo(rec.repo),
        reason: rec.reason,
        parameters: parametersText(rec.parameters),
        downloads: null,
        likes: null,
        updated: null,
        updatedShort: null,
        gated: false,
        refusalsRemoved: rec.refusals_removed ?? null,
        recommended: true,
      },
    ];
  });
}

/** When a repository last changed, short for a card: "today", "3 d", "1 mo", "2 y". */
export function updatedShort(iso: string | undefined, now: number = Date.now()): string | null {
  if (!iso) return null;
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return null;
  const days = Math.floor((now - then) / 86_400_000);
  if (days < 1) return "today";
  if (days < 31) return `${days} d`;
  if (days < 365) return `${Math.floor(days / 30)} mo`;
  return `${Math.floor(days / 365)} y`;
}

/** A card's second line: owner · parameters · downloads · likes · updated (the counts carry icons on screen). */
export function cardFacts(item: ListItem): { owner: string; parameters: string | null; downloads: string | null; likes: string | null; updated: string | null } {
  return {
    owner: item.owner,
    parameters: item.parameters,
    downloads: item.downloads === null ? null : countText(item.downloads),
    likes: item.likes === null ? null : countText(item.likes),
    updated: item.updatedShort,
  };
}

/** A card's accessible name, everything it shows in words: "Qwen3-8B-GGUF by unsloth, 8.2B parameters, 123,456 downloads, …". */
export function cardLabel(item: ListItem): string {
  return [
    item.owner ? `${item.name} by ${item.owner}` : item.name,
    item.parameters ? `${item.parameters} parameters` : null,
    item.downloads === null ? null : `${item.downloads.toLocaleString("en-US")} downloads`,
    item.likes === null ? null : `${item.likes.toLocaleString("en-US")} likes`,
    item.updated ? `updated ${item.updated}` : null,
    item.gated ? "gated" : null,
    item.refusalsRemoved ? `refusals removed: ${item.refusalsRemoved}` : null,
    item.recommended ? "recommended for this machine" : null,
    item.reason,
  ]
    .filter(Boolean)
    .join(", ");
}

/**
 * What a key does in the Download options menu (its listbox): move the highlight, choose the
 * highlighted quantisation (and close, focus back on the chevron), or close: Esc with focus back on
 * the chevron (and the key kept from the dialog, which would otherwise close), Tab letting focus go
 * on. Null for a key the menu leaves alone.
 */
export type MenuAction =
  | { kind: "move"; active: number }
  | { kind: "choose"; index: number }
  | { kind: "close"; focusChevron: boolean; consume: boolean };

export function menuKey(key: string, active: number, length: number): MenuAction | null {
  switch (key) {
    case "ArrowDown":
    case "ArrowUp":
      return { kind: "move", active: moveIndex(active, key === "ArrowDown" ? 1 : -1, length) };
    case "Home":
      return { kind: "move", active: length > 0 ? 0 : -1 };
    case "End":
      return { kind: "move", active: length - 1 };
    case "Enter":
    case " ":
      return active >= 0 && active < length ? { kind: "choose", index: active } : null;
    case "Escape":
      return { kind: "close", focusChevron: true, consume: true };
    case "Tab":
      return { kind: "close", focusChevron: false, consume: false };
    default:
      return null;
  }
}

/**
 * Whether a mouse press outside the menu closes it: not on the menu, not on its chevron, and not in
 * a Select's list (drawn in the page's body, but part of the menu's controls).
 */
export function closesMenu(target: { closest(selector: string): unknown } | null, inMenu: boolean, onChevron: boolean): boolean {
  return !inMenu && !onChevron && !target?.closest(".select-list");
}

/** The list selection after an arrow key: one step, stopping at the ends; the first on the first press. */
export function moveIndex(index: number, delta: 1 | -1, length: number): number {
  if (length === 0) return -1;
  if (index < 0) return delta > 0 ? 0 : length - 1;
  return Math.min(length - 1, Math.max(0, index + delta));
}

/** The repository's Hugging Face page, or null for a name that is not `owner/name` (Hub text is untrusted). */
export function hubUrl(repo: string): string | null {
  return /^[A-Za-z0-9][\w.-]*\/[A-Za-z0-9][\w.-]*$/.test(repo) ? `https://huggingface.co/${repo}` : null;
}

/** A quantisation's compatibility line, its tone and its words: colour is never the only cue. */
export function compatibility(fit: Fit, moeLayers = 0): { tone: "ok" | "experts" | "warn" | "cpu" | "danger"; text: string } {
  switch (fit) {
    case "gpu":
      return { tone: "ok", text: "Full GPU offload possible" };
    case "gpu_experts_in_ram":
      return { tone: "experts", text: `Full GPU offload, experts in RAM (${moeLayers} layer${moeLayers === 1 ? "" : "s"})` };
    case "partial":
      return { tone: "warn", text: "Partial GPU offload possible" };
    case "cpu":
      return { tone: "cpu", text: "CPU only" };
    case "none":
      return { tone: "danger", text: "Likely too large for this machine" };
  }
}

/**
 * The memory strip of a quantisation: "Weights 16.5 GiB · KV cache 3.2 GiB at 64K (q8_0) · Runtime
 * 1.5 GiB · Total 21.2 GiB". An unknown KV cache says so (the total counts the daemon's stand-in).
 */
export function memoryStrip(weights: number, estimate: Pick<VariantEstimate, "kv" | "overhead" | "total" | "estimate">, context: number, type: KvType): string {
  const kv =
    estimate.kv === null
      ? `KV cache unknown at ${contextText(context)} (${type})`
      : `KV cache ${bytesText(estimate.kv)} at ${contextText(context)} (${type}${estimate.estimate ? ", estimate" : ""})`;
  return [`Weights ${bytesText(weights)}`, kv, `Runtime ${bytesText(estimate.overhead)}`, `Total ${bytesText(estimate.total)}`].join(" · ");
}

/** Where a quantisation's download stands: running, finished (here or found among the local models), failed, or not started. */
export type VariantStatus =
  | { kind: "idle" }
  | { kind: "running"; job: DownloadJob }
  | { kind: "failed"; job: DownloadJob }
  | { kind: "done" };

export function variantStatus(
  jobs: DownloadJob[],
  dismissed: ReadonlySet<string>,
  local: { id: string; repo: string | null }[],
  repo: string,
  variant: Pick<HfVariant, "name" | "model_id">,
): VariantStatus {
  const mine = jobs.filter((job) => job.repo === repo && job.variant.toLowerCase() === variant.name.toLowerCase());
  const running = mine.find((job) => job.state === "running");
  if (running) return { kind: "running", job: running };
  if (mine.some((job) => job.state === "done") || local.some((row) => row.id === variant.model_id && (row.repo === null || row.repo === repo))) {
    return { kind: "done" };
  }
  const failed = [...mine].reverse().find((job) => job.state === "failed" && !dismissed.has(job.job_id));
  return failed ? { kind: "failed", job: failed } : { kind: "idle" };
}
