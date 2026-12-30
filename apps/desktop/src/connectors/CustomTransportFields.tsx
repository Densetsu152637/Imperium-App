import { KeyRound, Plus, X } from "lucide-react";
import type { Dispatch, SetStateAction } from "react";
import { Field } from "../components/Field";
import { IconButton } from "../components/IconButton";
import { clientSecretPlaceholder, missingSecretIndex, type OAuthFields } from "./common";
import type { McpOAuthConfig } from "@imperium/protocol";
import { FieldGroup } from "./FormParts";

/** A secret environment variable being edited: an existing secret is kept unless a value is typed. */
/** One secret variable row; `id` keeps the row's inputs with it when another row is removed. */
export type SecretRow = { id: string; key: string; value: string; existing: string | null };

type TextField = [value: string, set: (value: string) => void];
type FieldProblems = Record<string, string>;

export function LocalCommandFields({
  base, commandField: [command, setCommand], argsField: [args, setArgs],
  envField: [env, setEnv], problems, clear,
}: {
  base: string;
  commandField: TextField;
  argsField: TextField;
  envField: TextField;
  problems: FieldProblems;
  clear: (key: string) => void;
}) {
  return (
    <>
      <Field label="Command" required error={problems.command}>
        <input
          id={`${base}-command`}
          value={command}
          onChange={(event) => {
            setCommand(event.target.value);
            clear("command");
          }}
          placeholder="npx"
          spellCheck={false}
        />
      </Field>
      <Field label="Arguments" hint="One per line.">
        <textarea rows={3} value={args} onChange={(event) => setArgs(event.target.value)} placeholder={"-y\n@scope/server"} spellCheck={false} />
      </Field>
      <Field label="Environment" hint="KEY=value, one per line. Put tokens under secret variables instead.">
        <textarea rows={2} value={env} onChange={(event) => setEnv(event.target.value)} spellCheck={false} />
      </Field>
    </>
  );
}

export function SecretEnvironmentFields({ base, secretRows, setSecretRows, problems, clear }: {
  base: string;
  secretRows: SecretRow[];
  setSecretRows: Dispatch<SetStateAction<SecretRow[]>>;
  problems: FieldProblems;
  clear: (key: string) => void;
}) {
  return (
    <FieldGroup
      id={`${base}-secrets`}
      label="Secret variables"
      error={problems.secrets}
      hint={
        <>
          <KeyRound aria-hidden="true" /> Values are saved to your system keychain and never shown again.
        </>
      }
    >
      {secretRows.map((row, index) => (
        <div key={row.id} className="secret-row">
          <input
            className="field"
            aria-label="Variable name"
            placeholder="API_TOKEN"
            value={row.key}
            disabled={row.existing !== null}
            onChange={(event) => setSecretRows((all) => all.map((r, i) => (i === index ? { ...r, key: event.target.value } : r)))}
            spellCheck={false}
          />
          <input
            className="field"
            id={`${base}-secret-${index}`}
            type="password"
            autoComplete="new-password"
            aria-invalid={problems.secrets && index === missingSecretIndex(secretRows) ? true : undefined}
            aria-describedby={problems.secrets && index === missingSecretIndex(secretRows) ? `${base}-secrets-error` : undefined}
            aria-label={`Value of ${row.key || "the variable"}`}
            placeholder={row.existing ? "Saved · type to replace" : "value"}
            value={row.value}
            onChange={(event) => setSecretRows((all) => all.map((r, i) => (i === index ? { ...r, value: event.target.value } : r)))}
          />
          <IconButton
            icon={X}
            label={`Remove ${row.key || "variable"}`}
            onClick={() => {
              setSecretRows((all) => all.filter((_, i) => i !== index));
              clear("secrets");
            }}
          />
        </div>
      ))}
      <button type="button" className="small add-secret" onClick={() => setSecretRows((all) => [...all, { id: crypto.randomUUID(), key: "", value: "", existing: null }])}>
        <Plus aria-hidden="true" /> Add secret variable
      </button>
    </FieldGroup>
  );
}

export function RemoteUrlFields({
  base, urlField: [url, setUrl], headersField: [headers, setHeaders],
  bearerField: [bearer, setBearer], clearBearer, setClearBearer, existingBearer, serverMode, problems, clear,
}: {
  base: string;
  urlField: TextField;
  headersField: TextField;
  bearerField: TextField;
  clearBearer: boolean;
  setClearBearer: (clear: boolean) => void;
  existingBearer?: string | null;
  serverMode: boolean;
  problems: FieldProblems;
  clear: (key: string) => void;
}) {
  return (
    <>
      <Field label="URL" required error={problems.url}>
        <input
          id={`${base}-url`}
          type="url"
          value={url}
          onChange={(event) => {
            setUrl(event.target.value);
            clear("url");
          }}
          placeholder="https://example.com/mcp"
          spellCheck={false}
        />
      </Field>
      {!serverMode && <Field
        label="Bearer token"
        hint={
          <>
            <KeyRound aria-hidden="true" /> Sent as Authorization: Bearer. Saved to your system keychain.
          </>
        }
      >
        <input
          type="password"
          autoComplete="new-password"
          value={bearer}
          disabled={clearBearer}
          placeholder={existingBearer ? "Saved · type to replace" : "optional"}
          onChange={(event) => setBearer(event.target.value)}
        />
      </Field>}
      {!serverMode && existingBearer && (
        <label className="inline-check">
          <input type="checkbox" checked={clearBearer} onChange={(event) => setClearBearer(event.target.checked)} /> Don't send the saved token
        </label>
      )}
      <Field label="Headers" hint="Name: value, one per line.">
        <textarea rows={2} value={headers} onChange={(event) => setHeaders(event.target.value)} spellCheck={false} />
      </Field>
    </>
  );
}

/** The client the user registered with the server themselves, for servers that offer no automatic registration. */
export function OAuthClientFields({ base, fields, setFields, saved, problem, clear }: {
  base: string;
  fields: OAuthFields;
  setFields: (fields: OAuthFields) => void;
  saved: McpOAuthConfig | undefined;
  problem: string | undefined;
  clear: (key: string) => void;
}) {
  const change = (patch: Partial<OAuthFields>) => {
    setFields({ ...fields, ...patch });
    clear("oauth");
  };
  return (
    <FieldGroup
      id={`${base}-oauth-group`}
      label="Sign-in client"
      error={problem}
      hint="Only for a server that offers no automatic registration. Register http://127.0.0.1:<port>/callback there as the redirect address."
    >
      <Field label="Client ID">
        <input id={`${base}-oauth`} value={fields.clientId} onChange={(event) => change({ clientId: event.target.value })} spellCheck={false} />
      </Field>
      <Field
        label="Client secret"
        hint={
          <>
            <KeyRound aria-hidden="true" /> Saved to your system keychain and never shown again.
          </>
        }
      >
        <input
          type="password"
          autoComplete="new-password"
          value={fields.clientSecret}
          placeholder={clientSecretPlaceholder(saved)}
          onChange={(event) => change({ clientSecret: event.target.value })}
        />
      </Field>
      <Field label="Callback port" hint="The port in the redirect address you registered; any free port when empty.">
        <input type="number" min={1} max={65535} value={fields.callbackPort} onChange={(event) => change({ callbackPort: event.target.value })} />
      </Field>
    </FieldGroup>
  );
}
