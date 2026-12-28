// The knowledge agents a session keeps, and asking one of them. What an agent answers, and the
// names of what it read, are untrusted: the answer is rendered as session content is.

import type { DaemonClient } from "@imperium/client";
import type { AgentSummary, KnowledgeCard, SessionAgentAskResult, SessionAgentsResult } from "@imperium/protocol";
import { Badge, Notice } from "@imperium/ui";
import { useEffect, useState } from "react";

import { describe } from "../bridge/errors.ts";
import { Content } from "../content.tsx";

const NOT_ANSWERED: Record<Exclude<SessionAgentAskResult["outcome"], "answered">, string> = {
  timeout: "The agent did not answer in time.",
  cancelled: "The question was cancelled.",
  refused: "The agent refused the question.",
  failed: "The question failed.",
};

/** Sends one question. The phone waits longer for this call than for any other. */
export function askAgent(client: DaemonClient, sessionId: string, agentId: string, question: string): Promise<SessionAgentAskResult> {
  return client.call<SessionAgentAskResult>("session.agent_ask", { session_id: sessionId, agent_id: agentId, question, timeout_s: 120 });
}

export function Answer({ result }: { result: SessionAgentAskResult }) {
  return (
    <div className="agent-answer">
      {result.outcome !== "answered" && <Notice tone="danger">{NOT_ANSWERED[result.outcome]}</Notice>}
      {(result.untrusted_web || result.untrusted_tools) && <p className="meta">Untrusted: built from {result.untrusted_web ? "web pages" : "tool output"}.</p>}
      {result.answer !== "" && <Content>{result.answer}</Content>}
    </div>
  );
}

function AskBox({ client, sessionId, agentId }: { client: DaemonClient; sessionId: string; agentId: string }) {
  const [question, setQuestion] = useState("");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<SessionAgentAskResult | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const ask = async () => {
    setBusy(true);
    setFailure(null);
    setResult(null);
    try {
      setResult(await askAgent(client, sessionId, agentId, question));
    } catch (reason) {
      setFailure(describe(reason));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        void ask();
      }}
    >
      <textarea aria-label="Question" rows={2} value={question} onChange={(event) => setQuestion(event.target.value)} />
      <button type="submit" className="small" disabled={busy || question.trim() === ""}>
        {busy ? "Asking…" : "Ask"}
      </button>
      {failure !== null && <Notice tone="danger">{failure}</Notice>}
      {result && <Answer result={result} />}
    </form>
  );
}

export function AgentList({ cards, drive }: { cards: readonly KnowledgeCard[]; drive: { sessionId: string; client: DaemonClient } | null }) {
  if (cards.length === 0) return null;
  return (
    <details className="knowledge-agents">
      <summary>Knowledge agents ({cards.length})</summary>
      <ul>
        {cards.map((card) => (
          <li key={card.agent_id}>
            <p>
              {card.topic} <Badge>{card.status}</Badge>
            </p>
            <p className="meta">
              {card.questions} questions. Sources: {card.sources.map((source) => source.target).join(", ")}
              {card.more_sources > 0 && ` and ${card.more_sources} more`}
            </p>
            {(card.untrusted.web || card.untrusted.tools) && <p className="meta">Untrusted: has read {card.untrusted.web ? "web pages" : "tool output"}.</p>}
            {drive && <AskBox client={drive.client} sessionId={drive.sessionId} agentId={card.agent_id} />}
          </li>
        ))}
      </ul>
    </details>
  );
}

export function knowledgeCards(agents: readonly AgentSummary[]): KnowledgeCard[] {
  return agents.flatMap((agent) => (agent.knowledge ? [agent.knowledge] : []));
}

/** The session's knowledge agents, read again whenever `revision` changes. */
export function Agents({ client, sessionId, ask, revision }: { client: DaemonClient; sessionId: string; ask: boolean; revision: number }) {
  const [cards, setCards] = useState<KnowledgeCard[]>([]);
  useEffect(() => {
    let current = true;
    client
      .call<SessionAgentsResult>("session.agents", { session_id: sessionId })
      .then(({ agents }) => current && setCards(knowledgeCards(agents ?? [])))
      // An older computer has no such list; the transcript says what went wrong otherwise.
      .catch(() => current && setCards([]));
    return () => {
      current = false;
    };
  }, [client, sessionId, revision]);
  return <AgentList cards={cards} drive={ask ? { sessionId, client } : null} />;
}
