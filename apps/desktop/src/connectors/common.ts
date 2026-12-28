// Small helpers the Connectors views share.

import type { McpOAuthConfig, McpStatus } from "@imperium/protocol";

export const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

export function matches(query: string, ...texts: (string | null | undefined)[]): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const haystack = texts.filter(Boolean).join(" ").toLowerCase();
  return words.every((word) => haystack.includes(word));
}

export const count = (n: number, noun: string) => (n > 0 ? `${n} ${noun}${n === 1 ? "" : "s"}` : null);

// ---- Forms ----

/** Server names the daemon accepts: lowercase letters, digits, '_' and '-'. */
export const NAME_PATTERN = /^[a-z0-9][a-z0-9_-]{0,39}$/;

/** Whether the text is an absolute http or https address (the form's own check, since the forms skip the browser's). */
export function isHttpUrl(text: string): boolean {
  try {
    const { protocol } = new URL(text.trim());
    return protocol === "http:" || protocol === "https:";
  } catch {
    return false;
  }
}

/** What is wrong with a server name, or null. `taken` only matters for a new connector. */
export function nameProblem(name: string, taken: Set<string>, editing: boolean): string | null {
  if (!NAME_PATTERN.test(name)) return "Use lowercase letters, digits, '_' or '-' for the name.";
  if (!editing && taken.has(name)) return `A connector named ${name} already exists.`;
  return null;
}

/** What is wrong with a URL field (`required` when empty is a problem), or null. */
export function urlProblem(value: string, required: boolean): string | null {
  if (!value.trim()) return required ? "Enter the server's URL." : null;
  return isHttpUrl(value) ? null : "Enter a full address starting with http:// or https://.";
}

/** The first secret variable row that has a name but neither a typed value nor a saved one, or -1. */
export function missingSecretIndex(rows: { key: string; value: string; existing: string | null }[]): number {
  return rows.findIndex((row) => row.key.trim() && !row.value && !row.existing);
}

// ---- Sign-in client ----

export type OAuthFields = { clientId: string; clientSecret: string; callbackPort: string };

/** The form's fields for a saved sign-in client. The secret is never sent back, so its field starts empty. */
export function oauthFields(saved: McpOAuthConfig | undefined): OAuthFields {
  return { clientId: saved?.client_id ?? "", clientSecret: "", callbackPort: saved?.callback_port?.toString() ?? "" };
}

/** What the secret field says about the saved secret: only whether there is one. */
export function clientSecretPlaceholder(saved: McpOAuthConfig | undefined): string {
  return saved?.client_secret_set ? "Set · type to replace" : "Not set";
}

/** What is wrong with the sign-in client fields, or null. */
export function oauthProblem({ clientId, clientSecret, callbackPort }: OAuthFields): string | null {
  const port = callbackPort.trim();
  if (port && !(/^\d+$/.test(port) && Number(port) >= 1 && Number(port) <= 65535)) return "The callback port is a number from 1 to 65535.";
  if (!clientId.trim() && (port || clientSecret)) return "Enter the client ID, or clear the secret and the port.";
  return null;
}

/** The `oauth` value to save, or undefined without a client ID. A typed secret replaces the saved one. */
export function oauthSettings({ clientId, clientSecret, callbackPort }: OAuthFields): McpOAuthConfig | undefined {
  if (!clientId.trim()) return undefined;
  const port = callbackPort.trim();
  return {
    client_id: clientId.trim(),
    client_secret_set: false,
    ...(port ? { callback_port: Number(port) } : {}),
    ...(clientSecret ? { client_secret: clientSecret } : {}),
  };
}

// ---- Missing access ----

/** The sentence for a sign-in the server said is too narrow, or null. The scope text is the server's, shown as plain text. */
export function missingAccess(status: McpStatus): string | null {
  if (status.state === "disabled" || status.sign_in !== "signed_in" || status.needs_scope == null) return null;
  return status.needs_scope
    ? `The server refused a call: this sign-in lacks ${status.needs_scope}.`
    : "The server refused a call: this sign-in lacks a permission.";
}
