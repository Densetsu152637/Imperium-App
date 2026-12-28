// One session, followed. A phone may write to it only when paired with `interact` and the session
// reaches no further than a plain one; a permission request is always answered on the computer.

import { atBottom, describeOutcome, transcriptItems, type DaemonClient, type Entry, type SessionState, type TranscriptItem, type TranscriptView } from "@imperium/client";
import type { SessionSummary } from "@imperium/protocol";
import { ApprovalCard, Badge, LoadingState, Notice, ThinkingBlock, ToolCall, ToolGroup, WorkLine } from "@imperium/ui";
import { ArrowLeft } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

import { describe } from "../bridge/errors.ts";
import { Content } from "../content.tsx";
import { followSession } from "../state/follow.ts";
import { useTranscriptView } from "../state/transcriptView.ts";
import { Agents } from "./Agents.tsx";
import { Composer, QuestionForm } from "./Drive.tsx";
import { sessionName, sessionStatus } from "./status.ts";

const ON_THE_COMPUTER = "Answer this on the computer.";
const WAITING = "Waiting for permission on the computer.";

type Drive = { sessionId: string; client: DaemonClient } | null;

function EntryView({ entry, drive }: { entry: Entry; drive: Drive }) {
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
          decisionText={entry.answered ? describeOutcome(entry) : drive ? WAITING : ON_THE_COMPUTER}
        />
      );
    case "questions":
      if (drive && !entry.answered && entry.closedReason === undefined) return <QuestionForm {...drive} requestId={entry.requestId} questions={entry.questions} />;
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

/** The entries at the level chosen on this phone. */
export function Transcript({ entries, level, running, drive }: { entries: readonly Entry[]; level: TranscriptView; running: boolean; drive: Drive }) {
  return transcriptItems(entries, level, { running }).map((item) => <Item key={item.index} item={item} level={level} drive={drive} />);
}

function Item({ item, level, drive }: { item: TranscriptItem<Entry>; level: TranscriptView; drive: Drive }) {
  const open = level === "verbose";
  switch (item.kind) {
    case "entry":
      return item.entry.kind === "tool" ? <ToolCall entry={item.entry} open={open} /> : <EntryView entry={item.entry} drive={drive} />;
    case "tools":
      return <ToolGroup calls={item.calls} />;
    case "work":
      return <WorkLine work={item.work}>{() => item.items.map((inner) => <Item key={inner.index} item={inner} level={level} drive={drive} />)}</WorkLine>;
    case "program":
      return (
        <>
          <ToolCall entry={item.program} open={open} />
          {open ? item.calls.map((call) => <ToolCall key={call.callId} entry={call} open />) : item.calls.length > 0 && <ToolGroup calls={item.calls} />}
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

export function SessionView({ summary, client, interact, onBack }: { summary: SessionSummary; client: DaemonClient | null; interact: boolean; onBack: () => void }) {
  const drive: Drive = interact && (!summary.reaches_further || summary.further_by_mode_only) && client ? { sessionId: summary.session_id, client } : null;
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
  const level = useTranscriptView();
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
      {client && <Agents client={client} sessionId={summary.session_id} ask={drive !== null} revision={entries.length} />}
      <div className="transcript" ref={scroller} onScroll={onScroll} tabIndex={0} role="log" aria-label="Transcript">
        <Transcript entries={entries} level={level} running={session?.busy ?? false} drive={drive} />
      </div>
      {drive && <Composer summary={summary} client={drive.client} />}
    </section>
  );
}
