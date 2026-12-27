// Resources: live CPU, RAM, GPU and VRAM usage, the local models loaded (in use or cached), and the
// hosted endpoints sessions use. The daemon samples only while a client subscribes, so this panel
// subscribes while it is mounted and the window is visible.

import { Boxes, Cpu, Globe, Gpu, MemoryStick, PowerOff, Server } from "lucide-react";
import { useEffect, useState, type ComponentType, type ReactNode } from "react";
import type { ResourceSnapshot } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { PoolGroup } from "../pool/PoolGroup";
import { Badge, EmptyState, Notice } from "@imperium/ui";
import { callGated } from "../daemon/userCall";
import { IconButton } from "../components/IconButton";
import { LoadingState } from "../components/LoadingState";
import { DetailTip } from "../components/DetailTip";
import { modelName, modelTitle, useModelNames } from "../models/modelNames";

/** Samples kept for the sparklines: two minutes at one every two seconds. */
const HISTORY = 60;
/** The watchdog's latest events shown above the meters. */
const EVENTS_SHOWN = 3;
const GIB = 1024 ** 3;

const gib = (bytes: number): string => `${(bytes / GIB).toFixed(1)} GiB`;
const share = (used: number, total: number): number => (total > 0 ? (used / total) * 100 : 0);
const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

function countdown(ms: number): string {
  const s = Math.round(ms / 1000);
  return s >= 60 ? `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s` : `${s}s`;
}

/** Each core's load, four cores to a line, for the CPU meter's details. */
export function coreLines(perCore: readonly number[]): string[] {
  const cores = perCore.map((core, index) => `core ${index}: ${core.toFixed(0)}%`);
  return Array.from({ length: Math.ceil(cores.length / 4) }, (_, row) => cores.slice(row * 4, row * 4 + 4).join(" · "));
}

/** What the `ctx` and `pool` figures of a loaded model mean. */
const POOL_NOTE = "ctx: tokens one session may use · pool: KV pool reserved by running calls / its size";

/** The sessions using something, one line; none when the list is empty. */
const sessionsLine = (sessions: readonly string[]): string | null => (sessions.length > 0 ? `Sessions: ${sessions.join(", ")}` : null);

type History = Record<string, number[]>;

/** Appends this snapshot's percentages to each series, keeping the last {@link HISTORY}. */
function extend(history: History, snapshot: ResourceSnapshot): History {
  const next: History = { ...history };
  const push = (key: string, value: number) => {
    next[key] = [...(history[key] ?? []), value].slice(-HISTORY);
  };
  push("cpu", snapshot.cpu.total_percent);
  push("ram", share(snapshot.memory.ram_used_bytes, snapshot.memory.ram_total_bytes));
  for (const gpu of snapshot.gpus) {
    push(`gpu${gpu.index}`, gpu.utilization_percent ?? 0);
    push(`vram${gpu.index}`, share(gpu.vram_used_bytes, gpu.vram_total_bytes));
  }
  return next;
}

export function ResourcesPanel({ client }: { client: DaemonClient | null }) {
  const [snapshot, setSnapshot] = useState<ResourceSnapshot | null>(null);
  const [history, setHistory] = useState<History>({});
  const [error, setError] = useState<string | null>(null);
  const [unloading, setUnloading] = useState<string | null>(null);
  const aliases = useModelNames();

  useEffect(() => {
    if (!client) return;
    const take = (next: ResourceSnapshot) => {
      setSnapshot(next);
      setHistory((all) => extend(all, next));
      setError(null);
    };
    const stopListening = client.onNotification((notification) => {
      if (notification.method === "system.resources_changed") take(notification.params as ResourceSnapshot);
    });
    const subscribe = (on: boolean) =>
      client.call("system.resources_subscribe", { on }).catch((reason: unknown) => {
        if (on) setError(message(reason));
      });
    // A hidden window (minimised, or behind another tab) needs no samples.
    const follow = () => void subscribe(document.visibilityState === "visible");
    client.call<ResourceSnapshot>("system.resources").then(take, (reason: unknown) => setError(message(reason)));
    follow();
    document.addEventListener("visibilitychange", follow);
    return () => {
      stopListening();
      document.removeEventListener("visibilitychange", follow);
      void subscribe(false);
    };
  }, [client]);

  const unload = (model: string) => {
    if (!client) return;
    setUnloading(model);
    callGated(client, "models.unload", { model })
      .catch((reason: unknown) => setError(message(reason)))
      .finally(() => setUnloading(null));
  };

  if (!client) return <EmptyState className="compact" title="Not connected" body="Resources appear once Imperium Core is connected." />;
  if (!snapshot) return error ? <Notice tone="danger">{error}</Notice> : <LoadingState label="Reading resources…" />;
  const { cpu, memory } = snapshot;
  const daemon = snapshot.processes.find((process) => process.role === "daemon");
  return (
    <div className="resources">
      {error && <Notice tone="warn">{error}</Notice>}
      {(snapshot.watchdog_events ?? []).slice(-EVENTS_SHOWN).map((event) => (
        <Notice key={event.id} tone="warn">
          <time dateTime={new Date(event.at_ms).toISOString()}>{new Date(event.at_ms).toLocaleTimeString()}</time> {event.message}
        </Notice>
      ))}
      <section className="meters" aria-label="Machine usage">
        <Meter
          icon={Cpu}
          label="CPU"
          percent={cpu.total_percent}
          detail={`${cpu.per_core.length} cores`}
          details={coreLines(cpu.per_core)}
          history={history.cpu}
        />
        <Meter
          icon={MemoryStick}
          label="RAM"
          percent={share(memory.ram_used_bytes, memory.ram_total_bytes)}
          detail={`${gib(memory.ram_used_bytes)} / ${gib(memory.ram_total_bytes)}`}
          details={[`Swap ${gib(memory.swap_used_bytes)} / ${gib(memory.swap_total_bytes)}`]}
          history={history.ram}
        />
        {snapshot.gpus.map((gpu) => (
          <div className="gpu" key={gpu.index}>
            <Meter
              icon={Gpu}
              label={`GPU ${gpu.index}`}
              percent={gpu.utilization_percent}
              detail={gpu.temperature_c === null ? gpu.name : `${gpu.name} · ${gpu.temperature_c.toFixed(0)} °C`}
              history={history[`gpu${gpu.index}`]}
            />
            <Meter
              label="VRAM"
              percent={share(gpu.vram_used_bytes, gpu.vram_total_bytes)}
              detail={`${gib(gpu.vram_used_bytes)} / ${gib(gpu.vram_total_bytes)}`}
              history={history[`vram${gpu.index}`]}
            />
          </div>
        ))}
        {snapshot.gpus.length === 0 && <p className="muted">No GPU reported (NVIDIA, AMD, Intel and Apple Silicon GPUs are read through their tools or drivers).</p>}
      </section>

      <PoolGroup client={client} Section={Section} />
      <Section icon={Server} title="Local models">
        {snapshot.local_models.length === 0 ? (
          <EmptyState className="compact" title="No local model is loaded" />
        ) : (
          <table className="table compact resource-table">
            <thead>
              <tr>
                <th>Model</th>
                <th>Placement</th>
                <th>Memory</th>
                <th>State</th>
                <th>Sessions</th>
                <th aria-label="Actions" />
              </tr>
            </thead>
            <tbody>
              {snapshot.local_models.map((model) => {
                const process = model.pid === null ? undefined : snapshot.processes.find((p) => p.pid === model.pid);
                const placement = model.cpu_pinned ? "CPU lane" : model.placement === "partial" ? `partial · ${model.gpu_layers} layers` : model.placement;
                // While it unloads the row's state says so, in the place the state has: no words arrive
                // beside the button, so the button stays where it was pressed.
                const state =
                  unloading === model.model ? (
                    <span role="status">
                      <Badge tone="accent">Unloading…</Badge>
                    </span>
                  ) : model.slots_in_use > 0 ? (
                    <Badge tone="accent">
                      {model.slots_in_use}/{model.slots} busy{model.queued > 0 ? ` · ${model.queued} queued` : ""}
                    </Badge>
                  ) : model.queued > 0 || model.claimed ? (
                    <Badge tone="accent" title="An agent is mid-turn on it, so it stays loaded">
                      {model.queued > 0 ? `${model.queued} queued` : "held by a turn"}
                    </Badge>
                  ) : (
                    <Badge>idle{model.unload_in_ms === null ? "" : ` · unloads in ${countdown(model.unload_in_ms)}`}</Badge>
                  );
                const name = `${model.runtime}:${model.model}`;
                // What the row has to say beyond its cells, on the model's name: hover, keyboard focus or a tap.
                const details = [
                  modelTitle(aliases, name),
                  process
                    ? `pid ${process.pid} · CPU ${process.cpu_percent.toFixed(1)}% · RAM ${gib(process.ram_bytes)}` +
                      (process.vram_bytes === null ? "" : ` · VRAM ${gib(process.vram_bytes)}`)
                    : null,
                  POOL_NOTE,
                  sessionsLine(model.sessions),
                ];
                return (
                  <tr key={model.model}>
                    <td>
                      <DetailTip details={details}>{modelName(aliases, name)}</DetailTip>
                      <span className="cell-sub cell-sub-narrow">
                        {placement} · ctx {model.context} · pool {model.pool_reserved_tokens}/{model.pool_tokens}
                      </span>
                      <span className="cell-sub cell-sub-mid">
                        {state} · {model.sessions.length} {model.sessions.length === 1 ? "session" : "sessions"}
                      </span>
                    </td>
                    <td>
                      {placement}
                      <span className="muted">
                        {" "}
                        · ctx {model.context} · pool {model.pool_reserved_tokens}/{model.pool_tokens}
                      </span>
                    </td>
                    <td>
                      {model.vram_bytes > 0 && `${gib(model.vram_bytes)} VRAM`}
                      {model.vram_bytes > 0 && model.ram_bytes > 0 && " · "}
                      {model.ram_bytes > 0 && `${gib(model.ram_bytes)} RAM`}
                    </td>
                    <td>{state}</td>
                    <td>{model.sessions.length}</td>
                    <td className="resource-actions">
                      {/* While it unloads the button stays (aria-disabled, presses ignored), so keyboard focus
                          keeps its place; the row's state says what it is doing. */}
                      {model.can_unload && (
                        <IconButton
                          icon={PowerOff}
                          size="sm"
                          label={`Unload ${model.model}`}
                          tooltip={unloading === model.model ? `Unloading ${model.model}…` : `Unload ${model.model} now`}
                          aria-disabled={unloading === model.model}
                          onClick={() => unloading !== model.model && unload(model.model)}
                        />
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </Section>

      {(snapshot.units ?? []).length > 0 && (
        <Section icon={Boxes} title="Processes Imperium started">
          <table className="table compact resource-table">
            <thead>
              <tr>
                <th>Program</th>
                <th>Kind</th>
                <th>Memory / cap</th>
                <th>Processes</th>
              </tr>
            </thead>
            <tbody>
              {snapshot.units.map((unit, i) => {
                const kind = `${unit.class}${unit.lingering ? " · lingering" : unit.background ? " · background" : ""}`;
                const memory = unit.memory_cap_bytes === null ? gib(unit.memory_bytes) : `${gib(unit.memory_bytes)} / ${gib(unit.memory_cap_bytes)}`;
                return (
                  <tr key={i}>
                    <td>
                      <DetailTip details={[unit.session_id ? `Session ${unit.session_id}` : null]}>{unit.name}</DetailTip>
                      <span className="cell-sub cell-sub-narrow">{kind}</span>
                    </td>
                    <td>{kind}</td>
                    <td>{memory}</td>
                    <td>{unit.processes}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </Section>
      )}

      <Section icon={Globe} title="Endpoints · last 15 min">
        {snapshot.endpoints.length === 0 ? (
          <EmptyState className="compact" title="No hosted endpoint in use" body="Endpoints appear here while a session uses one." />
        ) : (
          <table className="table compact resource-table">
            <thead>
              <tr>
                <th>Model</th>
                <th>Sessions</th>
                <th>Requests</th>
                <th>Tokens</th>
                <th>Latency</th>
                <th>Errors</th>
              </tr>
            </thead>
            <tbody>
              {snapshot.endpoints.map((endpoint) => (
                <tr key={endpoint.spec}>
                  <td>
                    <DetailTip
                      details={[
                        endpoint.host ? `${endpoint.endpoint} · ${endpoint.host}` : endpoint.endpoint,
                        sessionsLine(endpoint.sessions),
                        endpoint.last_error ? `Last error: ${endpoint.last_error}` : null,
                      ]}
                    >
                      {endpoint.spec}
                    </DetailTip>
                    <span className="cell-sub cell-sub-narrow">
                      {endpoint.sessions.length} {endpoint.sessions.length === 1 ? "session" : "sessions"}
                    </span>
                    <span className="cell-sub cell-sub-mid">
                      {(endpoint.prompt_tokens + endpoint.completion_tokens).toLocaleString()} tokens ·{" "}
                      {endpoint.last_latency_ms === null ? "—" : `${(endpoint.last_latency_ms / 1000).toFixed(1)} s`}
                    </span>
                  </td>
                  <td>{endpoint.sessions.length}</td>
                  <td>{endpoint.requests}</td>
                  <td>{(endpoint.prompt_tokens + endpoint.completion_tokens).toLocaleString()}</td>
                  <td>{endpoint.last_latency_ms === null ? "—" : `${(endpoint.last_latency_ms / 1000).toFixed(1)} s`}</td>
                  <td className={endpoint.errors > 0 ? "errors" : undefined}>{endpoint.errors}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </Section>

      {daemon && (
        <p className="muted daemon-usage">
          imperium-core · CPU {daemon.cpu_percent.toFixed(1)}% · RAM {gib(daemon.ram_bytes)}
        </p>
      )}
    </div>
  );
}

function Section({ icon: Icon, title, children }: { icon: ComponentType<{ "aria-hidden"?: boolean }>; title: string; children: ReactNode }) {
  return (
    <section className="resource-section">
      <h3>
        <Icon aria-hidden={true} /> {title}
      </h3>
      {children}
    </section>
  );
}

/** One usage figure: a bar with its percentage and a sparkline of recent samples. */
function Meter({
  icon: Icon,
  label,
  percent,
  detail,
  details = [],
  history = [],
}: {
  icon?: ComponentType<{ "aria-hidden"?: boolean }>;
  label: string;
  percent: number | null;
  detail: string;
  /** More than the row shows (each core, swap): the label's tooltip, on hover, keyboard focus or a tap. */
  details?: string[];
  history?: number[];
}) {
  const value = percent === null ? null : Math.max(0, Math.min(100, percent));
  return (
    <div className="meter">
      <DetailTip className="meter-label" details={details}>
        {Icon && <Icon aria-hidden={true} />}
        {label}
      </DetailTip>
      <span
        className="meter-bar"
        role="meter"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={value ?? undefined}
        data-level={value === null ? undefined : value >= 90 ? "high" : value >= 70 ? "busy" : undefined}
      >
        <span style={{ width: `${value ?? 0}%` }} />
      </span>
      <span className="meter-value">{value === null ? "—" : `${value.toFixed(0)}%`}</span>
      <Sparkline values={history} />
      <span className="meter-detail muted">{detail}</span>
    </div>
  );
}

function Sparkline({ values }: { values: number[] }) {
  if (values.length < 2) return <svg className="sparkline" aria-hidden="true" />;
  const step = 100 / (HISTORY - 1);
  const start = HISTORY - values.length;
  const points = values.map((v, i) => `${((start + i) * step).toFixed(1)},${(20 - (Math.min(100, v) / 100) * 20).toFixed(1)}`);
  return (
    <svg className="sparkline" viewBox="0 0 100 20" preserveAspectRatio="none" aria-hidden="true">
      <polyline points={points.join(" ")} vectorEffect="non-scaling-stroke" />
    </svg>
  );
}
