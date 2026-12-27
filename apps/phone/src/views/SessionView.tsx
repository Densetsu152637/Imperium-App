// One session, followed read-only: a phone may read a session but not write to it, so what waits
// for an answer in it says to answer on the computer.

import { atBottom, describeOutcome, groupToolRuns, type DaemonClient, type Entry, type SessionState, type ToolRunItem } from "@imperium/client";
import type { SessionSummary } from "@imperium/protocol";
import { ApprovalCard, Badge, LoadingState, Notice, ThinkingBlock, ToolCall, ToolGroup } from "@imperium/ui";
import { ArrowLeft } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

import { describe } from "../bridge/errors.ts";
import { Content } from "../content.tsx";
import { followSession } from "../state/follow.ts";
import { sessionName, sessionStatus } from "./status.ts";

const ON_THE_COMPUTER = "Answer this on the computer.";

function EntryView({ entry }: { entry: Entry }) {
  switch (entry.kind) {
    case "user":
    case "steer":
      return (
        <div className="message user">
          <p>{entry.text}</p>
        </div>
      );
    case "assistant":
      return <Content>{entry.text}</Content>;
    case "thinking":
      return <ThinkingBlock entry={entry} />;
    case "tool":
      return <ToolCall entry={entry} />;
    case "permission":
      return (
        <ApprovalCard
          kind={entry.tool}
          summary={entry.summary}
          answered="closed"
          decisionText={entry.answered ? describeOutcome(entry) : ON_THE_COMPUTER}
        />
      );
    case "questions":
      return (
        <Notice title={entry.questions.map(({ question }) => question).join(" ")} announce={false}>
          {entry.answered ? "Answered" : ON_THE_COMPUTER}
        </Notice>
      );
    case "task":
      return <p className="meta">Started a subagent: {entry.title}</p>;
    case "turn":
      return null;
    case "error":
      return (
        <Notice tone="danger" announce={false}>
          {entry.message}
        </Notice>
      );
    case "harness":
      return <p className="meta">Harness {entry.name} v{entry.version} written by the model</p>;
    case "notice":
      return <p className="meta">{entry.message}</p>;
    case "suggestion":
      return <p className="meta">Suggested a model: {entry.repo}</p>;
  }
}

function Item({ item }: { item: ToolRunItem<Entry> }) {
  switch (item.kind) {
    case "entry":
      return <EntryView entry={item.entry} />;
    case "tools":
      return <ToolGroup calls={item.calls} />;
    case "program":
      return (
        <>
          <ToolCall entry={item.program} />
          {item.calls.length > 0 && <ToolGroup calls={item.calls} />}
        </>
      );
  }
}

/** Keeps the end of the transcript in view until the reader scrolls up. */
function useFollowEnd(entries: readonly Entry[]) {
  const scroller = useRef<HTMLDivElement>(null);
  const followingRef = useRef(true);
  useLayoutEffect(() => {
    const element = scroller.current;
    if (element && followingRef.current) element.scrollTop = element.scrollHeight;
  }, [entries]);
  const onScroll = () => {
    if (scroller.current) followingRef.current = atBottom(scroller.current);
  };
  return { scroller, onScroll };
}

const NO_ENTRIES: Entry[] = [];

export function SessionView({ summary, client, onBack }: { summary: SessionSummary; client: DaemonClient | null; onBack: () => void }) {
  const [session, setSession] = useState<SessionState | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  // A refreshed list gives a new summary of the same session, which is no reason to start over.
  const summaryRef = useRef(summary);
  summaryRef.current = summary;
  useEffect(() => {
    if (!client) return;
    setFailure(null);
    return followSession(client, summaryRef.current, setSession, (reason) => setFailure(describe(reason)));
  }, [client, summary.session_id]);

  const entries = session?.entries ?? NO_ENTRIES;
  const { scroller, onScroll } = useFollowEnd(entries);
  const { label, tone } = sessionStatus(session?.status ?? summary.status);
  return (
    <section className="session-reader" aria-label={sessionName(summary)}>
      <header className="reader-head">
        <button type="button" className="ghost small" onClick={onBack} autoFocus>
          <ArrowLeft aria-hidden="true" /> Sessions
        </button>
        <h2>{sessionName(summary)}</h2>
        <Badge tone={tone}>{label}</Badge>
      </header>
      {failure !== null && (
        <Notice tone="danger" title="This session could not be opened">
          {failure}
        </Notice>
      )}
      {session === null && failure === null && <LoadingState label="Loading the session…" />}
      <div className="transcript" ref={scroller} onScroll={onScroll} tabIndex={0} role="log" aria-label="Transcript">
        {groupToolRuns(entries).map((item) => (
          <Item key={item.index} item={item} />
        ))}
      </div>
    </section>
  );
}
