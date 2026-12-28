// The calls behind the built-in lookup in Connectors and first run. Nothing is downloaded or
// removed without a press of a button here; install, remove and the switch are the user's own.

import { useCallback, useEffect, useMemo, useState } from "react";
import type { LookupPack, LookupPacksResult, McpBuiltinState } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Notice, useConfirm } from "@imperium/ui";

import { callAsUser } from "../daemon/userCall";
import { message } from "./common";
import { LookupEntry } from "./LookupEntry";
import { LookupPackList } from "./LookupPackList";
import { coreToInstall, installCore, installPack, LOOKUP_SETTING, removePack, sizeText, type PackCall } from "./lookup";

function useLookupPacks(client: DaemonClient) {
  const [packs, setPacks] = useState<LookupPack[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const call = useMemo<PackCall>(
    () => (method, params) =>
      method === "lookup.packs" ? client.call<LookupPacksResult>(method, params) : callAsUser<LookupPacksResult>(client, method, params),
    [client],
  );

  /** Runs a change and shows the packs as they then are. */
  const change = useCallback(async (run: () => Promise<LookupPacksResult | null>) => {
    setBusy(true);
    setError(null);
    try {
      const result = await run();
      if (result) setPacks(result.packs);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  }, []);

  useEffect(() => void change(() => call("lookup.packs", {})), [call, change]);
  return { packs, error, busy, call, change };
}

export function LookupConnector({
  client,
  state,
  serverMode,
  onChanged,
}: {
  client: DaemonClient;
  state: McpBuiltinState;
  serverMode: boolean;
  /** Reads `mcp.list` again, for the row's new state. */
  onChanged: () => Promise<void>;
}) {
  const { packs, error, busy, call, change } = useLookupPacks(client);
  const [question, confirm] = useConfirm();
  const changePacks = (run: () => Promise<LookupPacksResult | null>) => void change(run).then(onChanged);
  const accept = (pack: LookupPack) =>
    confirm({
      title: `Install ${pack.id}?`,
      body: (
        <>
          <p>This pack is not part of the core set. Accept its licence to download it.</p>
          <p>
            {pack.url}
            <br />
            {sizeText(pack.bytes)}, SHA-256 {pack.digest}
            <br />
            Licence: {pack.licence}
            <br />
            {pack.attribution}
          </p>
        </>
      ),
      confirmLabel: "Accept and install",
    });
  return (
    <>
      <LookupEntry
        state={state}
        packs={packs}
        error={error}
        busy={busy}
        serverMode={serverMode}
        onToggle={(value) =>
          changePacks(async () => {
            await callAsUser(client, "config.set", { key: LOOKUP_SETTING, value });
            return null;
          })
        }
        onInstallCore={() => changePacks(() => installCore(call))}
        onInstall={(pack) => changePacks(() => installPack(call, pack, accept))}
        onRemove={(pack) => changePacks(() => removePack(call, pack))}
      />
      {question}
    </>
  );
}

/** The first-run step: the packs, and one button for the core set. Next works whatever happens. */
export function LookupFirstRun({ client }: { client: DaemonClient }) {
  const { packs, error, busy, call, change } = useLookupPacks(client);
  const serverMode = client.daemon?.server === true;
  return (
    <div className="lookup-first-run">
      {error && <Notice tone="warn">{error} You can install the packs later in Connectors.</Notice>}
      {packs && <LookupPackList packs={packs} />}
      {packs && !serverMode && (
        <button disabled={busy || coreToInstall(packs).length === 0} onClick={() => void change(() => installCore(call))}>
          {busy ? "Installing…" : "Install the core packs"}
        </button>
      )}
    </div>
  );
}
