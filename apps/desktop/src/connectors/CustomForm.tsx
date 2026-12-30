// The form that adds an MCP server of the user's own.

import { useId, useState } from "react";
import type { McpSaveResult, McpServerConfig, McpServerInfo } from "@imperium/protocol";
import { Field } from "../components/Field";
import { Select } from "../components/Select";
import { userCaller, type Caller } from "../daemon/userCall";
import { message, missingSecretIndex, nameProblem, oauthFields, oauthProblem, oauthSettings, urlProblem, type OAuthFields } from "./common";
import { FormShell, focusField } from "./FormParts";

import { LocalCommandFields, OAuthClientFields, RemoteUrlFields, SecretEnvironmentFields, type SecretRow } from "./CustomTransportFields";

const lines = (text: string) =>
  text
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);

/** `KEY=value` (or `Name: value` for headers) lines to a map. */
function pairs(text: string, separator: "=" | ":"): Record<string, string> {
  return Object.fromEntries(
    lines(text).flatMap((line) => {
      const at = line.indexOf(separator);
      return at > 0 ? [[line.slice(0, at).trim(), line.slice(at + 1).trim()]] : [];
    }),
  );
}

const unpairs = (map: Record<string, string>, separator: string) =>
  Object.entries(map)
    .map(([key, value]) => `${key}${separator}${value}`)
    .join("\n");

/** A keychain name for one of a server's secrets, within the 64-character limit. */
const secretName = (server: string, key: string) =>
  `mcp.${server}.${key.toLowerCase().replace(/[^a-z0-9.-]+/g, "-").replace(/^-+|-+$/g, "") || "secret"}`.slice(0, 64);

type Transport = "stdio" | "http";

function connectorConfig({
  name, transport, command, args, env, secretRows, url, headers, bearer, clearBearer, oauth, allow, seconds, config,
}: {
  name: string;
  transport: Transport;
  command: string;
  args: string;
  env: string;
  secretRows: SecretRow[];
  url: string;
  headers: string;
  bearer: string;
  clearBearer: boolean;
  oauth: OAuthFields;
  allow: string;
  seconds: number | null;
  config: McpServerConfig | undefined;
}) {
  const secrets: Record<string, string> = {};
  const secretEnv: Record<string, string> = {};
  if (transport === "stdio") {
    for (const row of secretRows) {
      const key = row.key.trim();
      if (!key) continue;
      if (row.value) {
        const secret = row.existing ?? secretName(name, key);
        secrets[secret] = row.value;
        secretEnv[key] = secret;
      } else if (row.existing) {
        secretEnv[key] = row.existing;
      }
    }
  }
  let bearerSecret: string | null = null;
  if (transport === "http" && !clearBearer) {
    if (bearer) {
      bearerSecret = config?.bearer_secret ?? secretName(name, "token");
      secrets[bearerSecret] = bearer;
    } else {
      bearerSecret = config?.bearer_secret ?? null;
    }
  }
  const next: McpServerConfig = {
    command: transport === "stdio" ? command.trim() : null,
    args: transport === "stdio" ? lines(args) : [],
    env: transport === "stdio" ? pairs(env, "=") : {},
    secret_env: secretEnv,
    url: transport === "http" ? url.trim() : null,
    headers: transport === "http" ? pairs(headers, ":") : {},
    bearer_secret: bearerSecret,
    ...(transport === "http" && oauthSettings(oauth) ? { oauth: oauthSettings(oauth) } : {}),
    allow: lines(allow),
    enabled: config?.enabled ?? true,
    timeout_s: seconds,
    ...(config?.command && transport === "http" ? { limits: null } : {}),
    catalog: config?.catalog ?? null,
  };
  return { next, secrets };
}

function validateConnector({
  name, taken, editing, transport, command, url, secretRows, oauth, timeout,
}: {
  name: string;
  taken: Set<string>;
  editing: boolean;
  transport: Transport;
  command: string;
  url: string;
  secretRows: SecretRow[];
  oauth: OAuthFields;
  timeout: string;
}) {
  const found: Record<string, string> = {};
  const named = nameProblem(name, taken, editing);
  if (named) found.name = named;
  if (transport === "stdio" && !command.trim()) found.command = "Enter the command that starts the server.";
  const addressProblem = transport === "http" ? urlProblem(url, true) : null;
  if (addressProblem) found.url = addressProblem;
  const clientProblem = transport === "http" ? oauthProblem(oauth) : null;
  if (clientProblem) found.oauth = clientProblem;
  const missingSecret = transport === "stdio" ? missingSecretIndex(secretRows) : -1;
  if (missingSecret >= 0) found.secrets = `Enter a value for ${secretRows[missingSecret].key.trim()}.`;
  const seconds = timeout.trim() ? Number(timeout) : null;
  if (seconds !== null && !(Number.isInteger(seconds) && seconds > 0)) found.timeout = "The timeout is a whole number of seconds.";
  const first = ["name", "command", "url", "oauth", "secrets", "timeout"].find((key) => key in found);
  const invalidField = first === "secrets" ? "secret-" + missingSecret : first;
  return { found, seconds, invalidField };
}

export function CustomForm({
  editing,
  caller = userCaller,
  serverMode = false,
  taken,
  onBack,
  onSaved,
}: {
  editing: McpServerInfo | null;
  taken: Set<string>;
  caller?: Caller;
  /** A server keeps its own secrets: none can be entered or cleared from here. */
  serverMode?: boolean;
  onBack: () => void;
  onSaved: (server: McpServerInfo) => void;
}) {
  const config = editing?.config;
  const [name, setName] = useState(editing?.name ?? "");
  const [transport, setTransport] = useState<Transport>(config?.url ? "http" : "stdio");
  const [command, setCommand] = useState(config?.command ?? "");
  const [args, setArgs] = useState(config?.args.join("\n") ?? "");
  const [env, setEnv] = useState(config ? unpairs(config.env, "=") : "");
  const [secretRows, setSecretRows] = useState<SecretRow[]>(
    Object.entries(config?.secret_env ?? {}).map(([key, existing]) => ({ id: crypto.randomUUID(), key, value: "", existing })),
  );
  const [url, setUrl] = useState(config?.url ?? "");
  const [headers, setHeaders] = useState(config ? unpairs(config.headers, ": ") : "");
  const [bearer, setBearer] = useState("");
  const [clearBearer, setClearBearer] = useState(false);
  const [oauth, setOauth] = useState(() => oauthFields(config?.oauth));
  const [allow, setAllow] = useState(config?.allow.join("\n") ?? "");
  const [timeout, setTimeoutSeconds] = useState(config?.timeout_s?.toString() ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Problems with one field, by field key (name, command, url, secrets, timeout), shown under that field.
  const [problems, setProblems] = useState<Record<string, string>>({});
  const base = useId();
  const clear = (key: string) => setProblems((all) => (key in all ? Object.fromEntries(Object.entries(all).filter(([k]) => k !== key)) : all));

  const submit = async () => {
    setError(null);
    const { found, seconds, invalidField } = validateConnector({
      name, taken, editing: Boolean(editing), transport, command, url, secretRows, oauth, timeout,
    });
    setProblems(found);
    if (invalidField) return focusField(base + "-" + invalidField);
    const { next, secrets } = connectorConfig({
      name, transport, command, args, env, secretRows, url, headers, bearer, clearBearer, oauth, allow, seconds, config,
    });
    setBusy(true);
    try {
      const result = await caller.call<McpSaveResult>("mcp.save", { name, config: next, secrets, create: !editing });
      onSaved(result.server);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <FormShell
      title={editing ? `Configure ${editing.name}` : "Custom connector"}
      icon={transport === "http" ? "cloud" : "terminal"}
      subtitle="Saved to [mcp.servers] in your config file. Secrets go to your system keychain."
      onBack={onBack}
      onSubmit={() => void submit()}
      submitLabel={editing ? "Save" : "Add connector"}
      busy={busy}
      error={error}
    >
      <ConnectorIdentity
        base={base} editing={Boolean(editing)} name={name} setName={setName} problems={problems}
        clear={clear} transport={transport} setTransport={setTransport}
      />
      {transport === "http" && config?.command && config.limits && (
        <p role="status">Saving a Remote URL removes the local process limits.</p>
      )}
      {transport === "stdio" ? (
        <>
          <LocalCommandFields
            base={base} commandField={[command, setCommand]} argsField={[args, setArgs]}
            envField={[env, setEnv]} problems={problems} clear={clear}
          />
          {!serverMode && <SecretEnvironmentFields {...{ base, secretRows, setSecretRows, problems, clear }} />}
        </>
      ) : (
        <>
          <RemoteUrlFields
            base={base} urlField={[url, setUrl]} headersField={[headers, setHeaders]}
            bearerField={[bearer, setBearer]} clearBearer={clearBearer} setClearBearer={setClearBearer}
            existingBearer={config?.bearer_secret} serverMode={serverMode} problems={problems} clear={clear}
          />
          {!serverMode && (
            <OAuthClientFields
              base={base} fields={oauth} setFields={setOauth} saved={config?.oauth}
              problem={problems.oauth} clear={clear}
            />
          )}
        </>
      )}
      <ConnectorOptions {...{ base, allow, setAllow, timeout, setTimeoutSeconds, problems, clear }} />
    </FormShell>
  );
}

function ConnectorIdentity({ base, editing, name, setName, problems, clear, transport, setTransport }: {
  base: string;
  editing: boolean;
  name: string;
  setName: (name: string) => void;
  problems: Record<string, string>;
  clear: (key: string) => void;
  transport: Transport;
  setTransport: (transport: Transport) => void;
}) {
  return (
    <div className="form-grid">
      <Field label="Name" required error={problems.name}>
        <input
          id={`${base}-name`}
          value={name}
          disabled={editing}
          onChange={(event) => {
            setName(event.target.value.toLowerCase());
            clear("name");
          }}
          placeholder="my-server"
          spellCheck={false}
        />
      </Field>
      <Field label="Type">
        <Select
          value={transport}
          onChange={(value) => setTransport(value as Transport)}
          options={[
            { value: "stdio", label: "Local command", description: "A process speaking MCP on stdin/stdout" },
            { value: "http", label: "Remote URL", description: "A streamable-HTTP MCP endpoint" },
          ]}
        />
      </Field>
    </div>
  );
}

function ConnectorOptions({ base, allow, setAllow, timeout, setTimeoutSeconds, problems, clear }: {
  base: string;
  allow: string;
  setAllow: (allow: string) => void;
  timeout: string;
  setTimeoutSeconds: (seconds: string) => void;
  problems: Record<string, string>;
  clear: (key: string) => void;
}) {
  return (
    <div className="form-grid">
      <Field label="Tools that run without asking" hint="Tool names, one per line, or * for all.">
        <textarea rows={2} value={allow} onChange={(event) => setAllow(event.target.value)} spellCheck={false} />
      </Field>
      <Field label="Timeout (seconds)" hint="Per call; 60 when empty." error={problems.timeout}>
        <input
          id={`${base}-timeout`}
          type="number"
          min={1}
          value={timeout}
          onChange={(event) => {
            setTimeoutSeconds(event.target.value);
            clear("timeout");
          }}
        />
      </Field>
    </div>
  );
}
