import type { DaemonClient } from "@imperium/client";
import { Fragment } from "react";

import type { BudgetDecision } from "../app/sessions/sendAttempts";
import { SentAttachments } from "../components/AttachmentChips";
import { WaitLine } from "../components/WaitLine";

type Props = { prompts: readonly BudgetDecision[]; client: DaemonClient | null };

export function BudgetSendPrompts({ prompts, client }: Props) {
  return prompts.map((prompt) => {
    const disabledReason = !client
      ? "Imperium Core is not connected."
      : client !== prompt.source ? "The connection changed. Choose Don't send to return this draft to the composer." : undefined;
    const message = `A budget is used up: ${prompt.message}`;
    return (
      <Fragment key={prompt.id}>
        <div className="message user prose pending">
          {prompt.text}
          {prompt.attachments?.length ? <SentAttachments attachments={prompt.attachments} /> : null}
        </div>
        <WaitLine
          view={{ text: disabledReason ? `${message} ${disabledReason}` : message, since: prompt.since, model: null, action: "budget" }}
          onBudget={prompt.answer}
          budgetDisabledReason={disabledReason}
        />
      </Fragment>
    );
  });
}
