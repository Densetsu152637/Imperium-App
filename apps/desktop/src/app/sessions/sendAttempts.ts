import type { DaemonClient } from "@imperium/client";
import type { Attachment, SessionSendParams } from "@imperium/protocol";

import { budgetStop } from "../../models/budgets.ts";

export type BudgetPrompt = { sessionId: string; text: string; message: string; attachments?: Attachment[] };
export type BudgetDecision = BudgetPrompt & {
  id: number;
  since: number;
  source: DaemonClient;
  answer: (confirmed: boolean) => void;
};

/** Each question holds its own resolver so answering one cannot replace or retry another. */
export function createBudgetDecisions() {
  let nextId = 0;
  let pending: readonly BudgetDecision[] = [];
  const listeners = new Set<() => void>();
  const publish = (decisions: readonly BudgetDecision[]) => {
    pending = decisions;
    listeners.forEach((listener) => listener());
  };
  return {
    read: () => pending,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
    ask(prompt: BudgetPrompt, source: DaemonClient): Promise<boolean> {
      return new Promise((resolve) => {
        const decision: BudgetDecision = {
          ...prompt,
          source,
          id: ++nextId,
          since: Date.now(),
          answer(confirmed) {
            if (!pending.includes(decision)) return;
            publish(pending.filter((other) => other !== decision));
            resolve(confirmed);
          },
        };
        publish([...pending, decision]);
      });
    },
  };
}

/** Check immediately before invoking the transport, without yielding to a connection replacement. */
export function onOriginConnection<Result>(
  origin: object,
  live: () => object | null,
  dispatch: () => Promise<Result>,
): Promise<Result> {
  if (live() !== origin) return Promise.reject(new Error("The connection changed before confirmation. Try the draft again."));
  return dispatch();
}

type SendDelivery = {
  call: (params: SessionSendParams) => Promise<unknown>;
  ask: (message: string) => Promise<boolean>;
  showPending: () => () => void;
  report: (error: unknown) => void;
};

/** A refusal settles only after its explicit confirmation, cancellation or confirmed reply. */
export async function deliverBudgetedSend(params: SessionSendParams, delivery: SendDelivery): Promise<boolean> {
  const clear = delivery.showPending();
  try {
    await delivery.call(params);
    return true;
  } catch (error) {
    clear();
    const stop = budgetStop(error);
    if (stop?.action === "ask" && !params.confirm_budget) {
      return (await delivery.ask(stop.message)) && deliverBudgetedSend({ ...params, confirm_budget: true }, delivery);
    }
    delivery.report(error);
    return false;
  }
}
