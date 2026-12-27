// The approval card for what local dictation is missing. Nothing is fetched until Install.

import { useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { RuntimeWhisperResult } from "@imperium/protocol";
import { Notice } from "@imperium/ui";

import { callGated, wideningCaller } from "../daemon/userCall";
import { installSize, type NeedsInstall } from "./speechInstall";

/** Installs `needs`, and for a model makes it the one dictation uses. */
export async function installSpeech(client: DaemonClient, model: string | null): Promise<void> {
  const result = await callGated<RuntimeWhisperResult>(client, "runtime.whisper_install", {
    approved: true,
    ...(model ? { model } : {}),
  });
  const path = result.models?.find((row) => row.id === model)?.path;
  if (path) await wideningCaller(client).call("config.set", { key: "voice.local.model", value: path });
}

export function SpeechInstallCard({ client, needs, onClose }: { client: DaemonClient; needs: NeedsInstall; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const install = async () => {
    setBusy(true);
    setError(null);
    try {
      await installSpeech(client, needs.model);
      onClose();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
      setBusy(false);
    }
  };
  return (
    <div role="group" aria-label={`Install ${needs.name}`}>
      <p>
        Dictation on this computer needs <strong>{needs.name}</strong> ({installSize(needs.bytes)}) from {needs.source}.
      </p>
      {error && <Notice tone="danger">{error}</Notice>}
      <button type="button" disabled={busy} onClick={() => void install()}>
        {busy ? "Installing..." : "Install"}
      </button>
      <button type="button" disabled={busy} onClick={onClose}>
        Cancel
      </button>
    </div>
  );
}
