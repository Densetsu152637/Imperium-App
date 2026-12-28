// The waiting proposals. Everything in them comes from a file or a repository somebody else
// wrote, so it is rendered as plain text only.

import type { ConfigProposal } from "@imperium/protocol";

const text = (value: unknown): string => (value === undefined || value === null ? "not set" : JSON.stringify(value));

const HEADINGS: Record<ConfigProposal["kind"], string> = {
  setting: "Settings",
  extension: "Extensions",
  template: "Environment templates",
};

export function TeamProposals({ proposals, onDecide }: { proposals: readonly ConfigProposal[]; onDecide: (id: string, accept: boolean) => void }) {
  const waiting = proposals.filter((proposal) => proposal.state === "pending");
  if (waiting.length === 0) return <p>No proposals wait.</p>;
  return (
    <>
      {(Object.keys(HEADINGS) as ConfigProposal["kind"][]).map((kind) => {
        const own = waiting.filter((proposal) => proposal.kind === kind);
        return own.length === 0 ? null : (
          <section key={kind}>
            <h4>{HEADINGS[kind]}</h4>
            <ul>
              {own.map((proposal) => (
                <li key={proposal.id}>
                  <code>{`${proposal.unit} ${proposal.entry_id}`}</code> from {proposal.source}
                  {proposal.note ? <p>{proposal.note}</p> : null}
                  <p>
                    <code>{text(proposal.before)}</code> becomes <code>{text(proposal.after)}</code>
                  </p>
                  <button onClick={() => onDecide(proposal.id, true)}>Accept</button>
                  <button onClick={() => onDecide(proposal.id, false)}>Decline</button>
                </li>
              ))}
            </ul>
          </section>
        );
      })}
    </>
  );
}
