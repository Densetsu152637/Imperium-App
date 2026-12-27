// "Waiting on you" passes a permission answer on whole (src/panels/ApprovalsPanel.tsx): a site
// question's "Always allow" and "Never allow" are saved only when the choice arrives.

import assert from "node:assert/strict";
import { test } from "node:test";
import { isValidElement, type ReactNode } from "react";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { ApprovalsPanel } = await import("../src/panels/ApprovalsPanel.tsx");
const { EntryView } = await import("../src/panels/SessionEntries.tsx");

type Respond = (requestId: number, decision: string, siteChoice?: string) => void;

/** The first element of `type` under `node`, without rendering child components. */
const find = (node: ReactNode, type: unknown): { props: { onRespond: Respond } } | undefined => {
  if (Array.isArray(node)) return node.map((one) => find(one, type)).find(Boolean);
  if (!isValidElement<{ children?: ReactNode }>(node)) return undefined;
  if (node.type === type) return node as never;
  return find(node.props.children, type);
};

test("a site choice made in Waiting on you reaches the session's answer", () => {
  const answered: unknown[] = [];
  const panel = ApprovalsPanel({
    approvals: [],
    items: [{ kind: "permission", key: "k", sessionId: "s", title: "t", entry: { requestId: 7 } }],
    onRespond: () => {},
    onDismiss: () => {},
    onOpenSession: () => {},
    onSessionRespond: (...args: unknown[]) => answered.push(args),
    onSessionAlwaysAllow: () => {},
    onSessionAnswer: () => {},
  } as never);
  find(panel, EntryView)!.props.onRespond(7, "deny", "never");
  assert.deepEqual(answered, [[7, "deny", "never", "s"]]);
});
