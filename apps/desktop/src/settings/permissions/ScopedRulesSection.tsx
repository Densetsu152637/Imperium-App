// The permissions page's rules as Claude Code strings: the user's lists (Settings), a repository's
// read-only rules and an environment's rules as text (the environment window).

import { useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { PermissionRule, PermissionsScopedResult, RuleAction, ScopedRules } from "@imperium/protocol";
import { Notice } from "@imperium/ui";

import { LoadingState } from "../../components/LoadingState";
import { Row } from "../../components/SettingsRow";
import { wideningCaller } from "../../daemon/userCall";
import { useUnsavedEdit } from "../unsavedEdits";
import { ACTIONS, listsOfRules, parseLines, refusals, repositoryRows, rulesOfLists, sameLists, type RuleLists } from "./scopedRules";

const LABELS: Record<RuleAction, string> = { allow: "Allow", ask: "Ask", deny: "Deny" };

const message = (failure: unknown) => String(failure instanceof Error ? failure.message : failure);

type Texts = Record<RuleAction, string>;

const textsOf = (lists: RuleLists): Texts => ({ allow: lists.allow.join("\n"), ask: lists.ask.join("\n"), deny: lists.deny.join("\n") });

const listsOfTexts = (texts: Texts): RuleLists => ({ allow: parseLines(texts.allow), ask: parseLines(texts.ask), deny: parseLines(texts.deny) });

function ListFields({ scope, texts, onChange, disabled }: { scope: string; texts: Texts; onChange: (next: Texts) => void; disabled: boolean }) {
  return (
    <div className="permission-lists">
      {ACTIONS.map((action) => (
        <label key={action}>
          <span>{LABELS[action]}</span>
          <textarea
            aria-label={`${scope} ${LABELS[action].toLowerCase()} rules, one per line`}
            rows={4}
            spellCheck={false}
            value={texts[action]}
            disabled={disabled}
            onChange={(event) => onChange({ ...texts, [action]: event.target.value })}
          />
        </label>
      ))}
    </div>
  );
}

/** The user's own `allow`, `ask` and `deny` rules, with the ones an older config left to review. */
export function UserRulesSection({ client, saveOn }: { client: DaemonClient; saveOn: DaemonClient | null }) {
  const [saved, setSaved] = useState<ScopedRules | null>(null);
  const [texts, setTexts] = useState<Texts>({ allow: "", ask: "", deny: "" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const read = (result: PermissionsScopedResult) => {
    const user = result.scopes.find((scope) => scope.scope === "user");
    if (!user) return;
    setSaved(user);
    setTexts(textsOf(user));
  };

  useEffect(() => {
    let live = true;
    client
      .call<PermissionsScopedResult>("permissions.scoped_get", {})
      .then((result) => live && read(result))
      .catch((failure: unknown) => live && setError(message(failure)));
    return () => {
      live = false;
    };
  }, [client]);

  const draft = listsOfTexts(texts);
  const changed = saved !== null && !sameLists(draft, saved);
  const refused = refusals(draft, "user");

  const save = async (): Promise<boolean> => {
    if (refused.length > 0) {
      setError(refused.join("; "));
      return false;
    }
    setBusy(true);
    setError(null);
    try {
      read(
        await wideningCaller(saveOn ?? client).call<PermissionsScopedResult>("permissions.scoped_set", { scope: "user", ...draft }),
      );
      return true;
    } catch (failure) {
      setError(message(failure));
      return false;
    } finally {
      setBusy(false);
    }
  };

  useUnsavedEdit("permissions:rules", "Permission rules", changed, save);
  if (!saved) return error ? <Notice tone="danger">{error}</Notice> : <LoadingState />;

  const review = saved.needs_review.filter((rule) => !draft.allow.includes(rule));
  return (
    <>
      <Row
        label="Rules (yours)"
        description="One rule per line, as Claude Code writes them: Tool or Tool(pattern), such as Bash(cargo test *) or Read(./.env). Deny wins over ask, and ask over allow."
      />
      {review.length > 0 && (
        <Notice tone="info">
          <p>These rules need your review and do nothing until you add them to Allow and save:</p>
          <ul>
            {review.map((rule) => (
              <li key={rule}>
                <code>{rule}</code>{" "}
                <button onClick={() => setTexts({ ...texts, allow: [...draft.allow, rule].join("\n") })} disabled={busy}>
                  Add to Allow
                </button>
              </li>
            ))}
          </ul>
        </Notice>
      )}
      <ListFields scope="Your" texts={texts} onChange={setTexts} disabled={busy} />
      {changed && refused.length > 0 && <Notice tone="danger">{refused.join("; ")}</Notice>}
      {error && <Notice tone="danger">{error}</Notice>}
      <div className="permissions-actions">
        <button onClick={() => setTexts(textsOf(saved))} disabled={busy || !changed}>
          Revert
        </button>
        <button className="primary" onClick={() => void save()} disabled={busy || !changed || refused.length > 0}>
          Save rules
        </button>
      </div>
    </>
  );
}

/**
 * An environment's rules as text, another view of the window's draft (saved by the window's own
 * Save). A refused line stays in the text with its reason and leaves the draft as it was.
 */
export function EnvironmentRulesText({ rules, onChange, disabled }: { rules: PermissionRule[]; onChange: (next: PermissionRule[]) => void; disabled: boolean }) {
  const current = JSON.stringify(listsOfRules(rules));
  const [state, setState] = useState(() => ({ from: current, texts: textsOf(listsOfRules(rules)) }));
  // The draft changed elsewhere (the structured editor, a revert): show it.
  if (state.from !== current) setState({ from: current, texts: textsOf(listsOfRules(rules)) });
  const refused = refusals(listsOfTexts(state.texts), "environment");
  const edit = (texts: Texts) => {
    const lists = listsOfTexts(texts);
    if (refusals(lists, "environment").length > 0) {
      setState({ from: current, texts });
      return;
    }
    const next = rulesOfLists(lists);
    setState({ from: JSON.stringify(listsOfRules(next)), texts });
    onChange(next);
  };
  return (
    <>
      <Row label="Rules as text" description="This environment's rules, one per line: tool or tool(pattern), such as run_command(cargo test)." />
      <ListFields scope="Environment" texts={state.texts} onChange={edit} disabled={disabled} />
      {refused.length > 0 && <Notice tone="danger">Not applied until fixed: {refused.join("; ")}</Notice>}
    </>
  );
}

/** The rules the environment's repository brings: read-only, with whether the user trusts them. */
export function RepositoryRulesSection({ client, environmentId }: { client: DaemonClient; environmentId: string }) {
  const [rows, setRows] = useState<ReturnType<typeof repositoryRows>>([]);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    setRows([]);
    setError(null);
    client
      .call<PermissionsScopedResult>("permissions.scoped_get", { environment_id: environmentId })
      .then((result) => {
        const repository = result.scopes.find((scope) => scope.scope === "repository");
        if (live && repository) setRows(repositoryRows(repository));
      })
      .catch((failure: unknown) => live && setError(message(failure)));
    return () => {
      live = false;
    };
  }, [client, environmentId]);

  if (error) return <Notice tone="danger">{error}</Notice>;
  if (rows.length === 0) return null;
  return (
    <>
      <Row label="Rules from the repository" description="Read from the repository's own files and not editable here. Its allow rules do nothing until you trust them." />
      <ul className="permission-repository">
        {rows.map((row) => (
          <li key={`${row.action} ${row.rule}`}>
            {LABELS[row.action]} <code>{row.rule}</code> <span>{row.state}</span>
          </li>
        ))}
      </ul>
    </>
  );
}
