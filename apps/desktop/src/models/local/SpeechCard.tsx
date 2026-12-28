// The speech group of the Local models page: the whisper.cpp server, its catalogue models (with
// checksum and size before any download) and one row per voice server.

import { useCallback, useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { RuntimeWhisperResult } from "@imperium/protocol";
import { Badge, Notice } from "@imperium/ui";

import { DetailTip } from "../../components/DetailTip";
import { callGated } from "../../daemon/userCall";
import { SpeechInstallCard } from "../../sessions/SpeechInstallCard";
import { installSize, type NeedsInstall } from "../../sessions/speechInstall";

const SERVER_NAMES: Record<string, string> = { speech: "Speech-to-text server", kokoro: "Kokoro speech server" };
const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

export function SpeechCard({ client }: { client: DaemonClient }) {
  const [status, setStatus] = useState<RuntimeWhisperResult | null>(null);
  const [asking, setAsking] = useState<NeedsInstall | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    client
      .call<RuntimeWhisperResult>("runtime.whisper_status", {})
      .then(setStatus, (failure) => setError(message(failure)));
  }, [client]);
  useEffect(load, [load]);

  /** Asks the daemon for the source and size first; nothing is fetched by this. */
  const ask = async (name: string, model: string | null) => {
    setError(null);
    try {
      const offer = await callGated<RuntimeWhisperResult>(client, "runtime.whisper_install", {
        approved: false,
        ...(model ? { model } : {}),
      });
      setAsking({ name, model, source: offer.source ?? "", bytes: offer.bytes ?? null });
    } catch (failure) {
      setError(message(failure));
    }
  };

  if (!status) return error ? <Notice tone="danger">{error}</Notice> : null;
  return (
    <section aria-label="Speech">
      <h3>Speech</h3>
      {error && <Notice tone="danger">{error}</Notice>}
      <p>
        whisper-server: {status.installed ?? status.binary ?? "not installed"}
        {status.unsupported && ` (${status.unsupported})`}{" "}
        {!status.unsupported && (
          <button type="button" onClick={() => void ask("whisper-server", null)}>
            {status.installed ? "Reinstall" : "Install"}
          </button>
        )}
      </p>
      <ul>
        {(status.models ?? []).map((row) => (
          <li key={row.id}>
            {row.id} <DetailTip details={[row.sha256]}>
              <code>{row.sha256.slice(0, 12)}</code>
            </DetailTip>{" "}
            {row.installed ? (
              <Badge>Installed</Badge>
            ) : (
              <button type="button" onClick={() => void ask(row.id, row.id)}>
                Download
              </button>
            )}
          </li>
        ))}
      </ul>
      <ul>
        {(status.servers ?? []).map((row) => (
          <li key={row.server}>
            {SERVER_NAMES[row.server] ?? row.server}: {row.state}
            {row.state !== "stopped" && `, ${installSize(row.memory_bytes)}, ${row.device.toUpperCase()}`}
          </li>
        ))}
      </ul>
      {asking && (
        <SpeechInstallCard
          client={client}
          needs={asking}
          onClose={() => {
            setAsking(null);
            load();
          }}
        />
      )}
    </section>
  );
}
