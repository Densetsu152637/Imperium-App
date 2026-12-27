// What a phone paired with `interact` may do to agents: send, answer, stop, resume and start a
// session. The computer refuses everything else, and every one of these waits for the app lock.

import type { DaemonClient } from "@imperium/client";
import type { Question, SessionSummary } from "@imperium/protocol";
import { Notice, Select } from "@imperium/ui";
import { useState } from "react";

import { describe } from "../bridge/errors.ts";

/** Runs one call at a time and keeps why the last one failed. */
function useCall() {
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const run = async (call: () => Promise<unknown>) => {
    setBusy(true);
    setFailure(null);
    try {
      await call();
      return true;
    } catch (reason) {
      setFailure(describe(reason));
      return false;
    } finally {
      setBusy(false);
    }
  };
  return { busy, run, notice: failure === null ? null : <Notice tone="danger">{failure}</Notice> };
}

export function Composer({ summary, client }: { summary: SessionSummary; client: DaemonClient }) {
  const [text, setText] = useState("");
  const { busy, run, notice } = useCall();
  const { session_id } = summary;
  const send = async () => {
    if (await run(() => client.call("session.send", { session_id, text }))) setText("");
  };
  const control = (action: "stop" | "resume") => run(() => client.call("session.control", { session_id, action }));
  return (
    <form
      className="composer"
      onSubmit={(event) => {
        event.preventDefault();
        void send();
      }}
    >
      {notice}
      <textarea aria-label="Message" rows={2} value={text} onChange={(event) => setText(event.target.value)} />
      <div className="actions">
        {summary.status === "working" && (
          <button type="button" disabled={busy} onClick={() => void control("stop")}>
            Stop
          </button>
        )}
        {summary.status === "paused" && (
          <button type="button" disabled={busy} onClick={() => void control("resume")}>
            Resume
          </button>
        )}
        <button type="submit" className="primary" disabled={busy || text.trim() === ""}>
          Send
        </button>
      </div>
    </form>
  );
}

export function QuestionForm({ sessionId, requestId, questions, client }: { sessionId: string; requestId: number; questions: Question[]; client: DaemonClient }) {
  const [answers, setAnswers] = useState<string[]>(() => questions.map(({ recommended }) => recommended));
  const { busy, run, notice } = useCall();
  const set = (index: number, value: string) => setAnswers((current) => current.map((answer, at) => (at === index ? value : answer)));
  return (
    <form
      className="card"
      onSubmit={(event) => {
        event.preventDefault();
        void run(() => client.call("session.answer", { session_id: sessionId, request_id: requestId, answers }));
      }}
    >
      {notice}
      {questions.map(({ question, options }, index) => (
        <fieldset key={index}>
          <legend>{question}</legend>
          {options.map((option) => (
            <button key={option} type="button" className="small" aria-pressed={answers[index] === option} onClick={() => set(index, option)}>
              {option}
            </button>
          ))}
          <input aria-label={`Answer to: ${question}`} value={answers[index] ?? ""} onChange={(event) => set(index, event.target.value)} />
        </fieldset>
      ))}
      <button type="submit" className="primary" disabled={busy || answers.some((answer) => answer.trim() === "")}>
        Answer
      </button>
    </form>
  );
}

/** The environments of the sessions already listed, each named by a folder one works in. */
export function seenEnvironments(sessions: SessionSummary[]): { value: string; label: string }[] {
  const seen = new Map<string, string>();
  for (const { environment_id, project_dir } of sessions) {
    if (environment_id && !seen.has(environment_id)) seen.set(environment_id, project_dir.split(/[\\/]/).filter(Boolean).at(-1) ?? environment_id);
  }
  return [...seen].map(([value, label]) => ({ value, label }));
}

export function NewSession({ sessions, client, onCreated }: { sessions: SessionSummary[]; client: DaemonClient; onCreated: (sessionId: string) => void }) {
  const environments = seenEnvironments(sessions);
  const [picked, setPicked] = useState<string | null>(null);
  const { busy, run, notice } = useCall();
  const environment = environments.find(({ value }) => value === picked) ?? environments[0];
  if (!environment) return null;
  const create = () =>
    run(async () => {
      const { session_id } = await client.call<{ session_id: string }>("session.create", { environment_id: environment.value });
      onCreated(session_id);
    });
  return (
    <div className="actions">
      {notice}
      <Select aria-label="Environment of the new session" value={environment.value} options={environments} onChange={setPicked} />
      <button type="button" disabled={busy} onClick={() => void create()}>
        New session
      </button>
    </div>
  );
}
