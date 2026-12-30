// The house-model card: Imperium's own model in the version that fits this computer
// (`models.house`). The new-session view and the Local models page draw the same card. It
// downloads and makes default only on the user's click.

import { errorMessage } from "../../shared/errorMessage.ts";
import { X } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { LocalModelListResult, LocalModelRow, ModelHouseStatus } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { IconButton, Notice } from "@imperium/ui";
import { wideningCaller } from "../../daemon/userCall.ts";
import { runtimesChanged } from "../../settings/runtimesPresent.ts";
import { localSpec } from "../modelOptions.ts";
import { MakeDefault } from "./MakeDefault.tsx";
import { makeDefault } from "./overview.ts";
import { canInstall, houseRowBlocked, houseState, installLabel, isHouseRow, offered } from "./princeps.ts";

export type House = {
  /** Undefined until the daemon has answered; null when it offers nothing. */
  status: ModelHouseStatus | null | undefined;
  /** Why the last press failed. */
  error: string | null;
  install: () => void;
};

/**
 * Starts the house model's download. No notification reports it, so whoever watches the installed
 * runtimes is told to ask again, also when the card is gone by then.
 */
export async function installHouse(user: Pick<DaemonClient, "call">): Promise<ModelHouseStatus> {
  const status = await user.call<ModelHouseStatus>("models.install_house", {});
  runtimesChanged();
  return status;
}

/** `models.house`, followed while a download runs. */
export function useHouse(client: DaemonClient | null): House {
  const [status, setStatus] = useState<ModelHouseStatus | null | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    if (!client) return;
    try {
      setStatus(await client.call<ModelHouseStatus>("models.house", {}));
    } catch {
      // A daemon without this method offers nothing.
      setStatus(null);
    }
  }, [client]);

  useEffect(() => void load(), [load]);
  const installing = status?.installing ?? false;
  useEffect(() => {
    if (!installing) return;
    const timer = window.setInterval(() => void load(), 2000);
    return () => window.clearInterval(timer);
  }, [installing, load]);

  const install = () => {
    if (!client) return;
    setError(null);
    installHouse(wideningCaller(client)).then(setStatus, (failure: unknown) => setError(errorMessage(failure)));
  };

  return { status, error, install };
}

type ViewProps = {
  status: ModelHouseStatus | null;
  error: string | null;
  rows: LocalModelRow[];
  /** `models.default`, when set. */
  defaultModel: string | null;
  onInstall: () => void;
  onMakeDefault: (row: LocalModelRow) => void;
  /** Present on the new-session view: hides the suggestion. */
  onDismiss?: () => void;
  /** Present on the Local models page after the suggestion was dismissed. */
  onSuggestAgain?: () => void;
  /** Present in the Princeps settings section: the card also says where cursus-server stands. */
  runtime?: { serverPath: string; onServer: boolean };
};

/** The card as drawn, from what the daemon said. */
export function PrincepsView({ status, error, rows, defaultModel, onInstall, onMakeDefault, onDismiss, onSuggestAgain, runtime }: ViewProps) {
  const row = rows.find(isHouseRow);
  const failure = error ?? status?.error;
  return (
    <section className="card house-models" aria-labelledby="house-models-title">
      <div className="house-models-head">
        <h3 id="house-models-title">Imperium's own models</h3>
        {onDismiss && <IconButton icon={X} label="Dismiss the model suggestion" tooltip="Don't suggest this again" onClick={onDismiss} />}
      </div>
      {!offered(status) ? (
        <p className="muted">Imperium's own model is still in training; choose another model to start.</p>
      ) : (
        <>
          <p>
            <strong>{status.name}</strong>
          </p>
          <p className="muted" role="status">
            {houseState(status)}
          </p>
          {status.installing && status.done_bytes !== undefined && (
            <progress aria-label={`Downloading ${status.name}`} max={status.size_bytes} value={status.done_bytes} />
          )}
          {status.choice_reason && <p className="muted">{status.choice_reason}</p>}
          {status.unmet.map((line) => (
            <Notice key={line} tone="warn">
              {line}
            </Notice>
          ))}
          {failure && <Notice tone="danger">{failure}</Notice>}
          {canInstall(status) && (
            <div>
              <button type="button" className="primary" onClick={onInstall}>
                {installLabel(status)}
              </button>
            </div>
          )}
          {status.installed && (
            <>
              <p className="muted">As the default model, the Emperor and Consul profiles use it too.</p>
              <div>
                <MakeDefault
                  isDefault={row !== undefined && defaultModel === localSpec(row)}
                  name={status.name}
                  reason={houseRowBlocked(row)}
                  reasonId="house-default-reason"
                  ownReason={false}
                  onMake={() => row && onMakeDefault(row)}
                />
              </div>
              {houseRowBlocked(row) !== null && (
                <p className="muted" id="house-default-reason">
                  {houseRowBlocked(row)}
                </p>
              )}
            </>
          )}
        </>
      )}
      {runtime && (
        <>
          <p className="runtime-path">
            {runtime.serverPath ? (
              <>
                cursus-server: <code>{runtime.serverPath}</code>
              </>
            ) : (
              <>
                No custom cursus-server path is set; an installed release is used if there is one (<code>imperium runtime cursus status</code>).
              </>
            )}
          </p>
          <p className="muted">
            imperium-core does not report its version here. See it with <code>imperium runtime cursus status</code>; install, update or remove it with{" "}
            <code>imperium runtime cursus install</code>, <code>update</code> or <code>remove</code>, at a terminal
            {runtime.onServer ? " on the server, which its owner manages." : "."}
          </p>
        </>
      )}
      {onSuggestAgain && (
        <div>
          <button type="button" className="small" onClick={onSuggestAgain}>
            Suggest again on new sessions
          </button>
        </div>
      )}
    </section>
  );
}

export function PrincepsCard({
  house,
  client,
  onChanged,
  ...view
}: Pick<ViewProps, "rows" | "defaultModel" | "onDismiss" | "onSuggestAgain" | "runtime"> & {
  house: House;
  client: DaemonClient | null;
  /** Reads the model lists again, after a download or a new default. */
  onChanged: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const installed = house.status?.installed ?? false;
  useEffect(() => {
    if (installed) onChanged();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- only when it becomes installed
  }, [installed]);

  if (house.status === undefined) return null;

  const use = (row: LocalModelRow) => {
    if (!client) return;
    setError(null);
    // `models.default` is the user's own setting: the app's own connection.
    const user = wideningCaller(client);
    void makeDefault(
      { call: (method, params) => client.call(method, params), asUser: (method, params) => user.call(method, params) },
      row,
      localSpec(row),
    ).then((failure) => (failure === null ? onChanged() : setError(failure)));
  };

  return <PrincepsView {...view} status={house.status} error={error ?? house.error} onInstall={house.install} onMakeDefault={use} />;
}

/** The card at the head of the Princeps settings section, which reads the model list itself. */
export function PrincepsRuntimeCard({ client, serverPath, onChanged }: { client: DaemonClient; serverPath: string; onChanged: () => void }) {
  const house = useHouse(client);
  const [listing, setListing] = useState<LocalModelListResult | null>(null);
  const [read, setRead] = useState(0);
  useEffect(() => {
    let current = true;
    void Promise.resolve()
      .then(() => client.call<LocalModelListResult>("models.local"))
      .then(
        (next) => current && setListing(next),
        () => undefined,
      );
    return () => {
      current = false;
    };
  }, [client, read]);
  return (
    <PrincepsCard
      house={house}
      client={client}
      rows={listing?.models ?? []}
      defaultModel={listing?.default_model ?? null}
      onChanged={() => {
        setRead((count) => count + 1);
        onChanged();
      }}
      runtime={{ serverPath, onServer: client.daemon?.server === true }}
    />
  );
}
