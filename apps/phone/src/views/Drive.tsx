// What a phone paired with `interact` may do to agents: send, answer, stop, resume and start a
// session. The computer refuses everything else, and every one of these waits for the app lock.

import type { DaemonClient } from "@imperium/client";
import type { HarnessesListResult, Question, SessionSummary } from "@imperium/protocol";
import { Notice, Select } from "@imperium/ui";
import { useEffect, useState } from "react";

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

/** Imperium's own agent loop: what a session runs without a profile. */
export const NATIVE = "native";

export type ProfileOption = { value: string; label: string; description: string };

const bareName = (name: string) => name.slice(name.lastIndexOf(":") + 1);
const titleCase = (name: string) => name.charAt(0).toUpperCase() + name.slice(1);

/**
 * The profiles to offer, from the computer's `harnesses.list`, which it has already reduced to
 * those it accepts from a phone: `native`, then each profile and package. Empty when there is
 * nothing to choose.
 */
export function profileOptions({ enabled, packages, profiles }: HarnessesListResult): ProfileOption[] {
  if (!enabled) return [];
  const found = new Map<string, ProfileOption>();
  const add = (value: string, description: string) => {
    found.set(value, { value, label: titleCase(bareName(value)), description: description.trim().split("\n")[0] ?? "" });
  };
  for (const { name, description } of profiles) add(name, description);
  for (const { name, source } of packages) {
    // A profile named after a package and running it stands for the package.
    const named = profiles.some((profile) => profile.name === bareName(name) && bareName(profile.harness) === bareName(name));
    if (!named) add(name, source);
  }
  if (found.size === 0) return [];
  return [{ value: NATIVE, label: "Native", description: "Imperium's own agent loop" }, ...[...found.values()].toSorted((a, b) => a.label.localeCompare(b.label))];
}

/** The choices of this computer. None from an older one, or from one that refuses this phone the list. */
export const loadProfiles = (client: DaemonClient): Promise<ProfileOption[]> =>
  client.call<HarnessesListResult>("harnesses.list").then(profileOptions).catch(() => []);

/** Creates the session; `profile` is sent only when it is not `native`. A refusal starts nothing and is thrown. */
export async function startSession(client: DaemonClient, environment_id: string, profile: string, onCreated: (sessionId: string) => void) {
  const params = profile === NATIVE ? { environment_id } : { environment_id, profile };
  const { session_id } = await client.call<{ session_id: string }>("session.create", params);
  onCreated(session_id);
}

/** The labelled choice of the new session's profile, with the chosen one's line. Absent with nothing to choose. */
export function ProfileChoice({ options, value, onChange }: { options: ProfileOption[]; value: string; onChange: (value: string) => void }) {
  if (options.length === 0) return null;
  return (
    <>
      <Select aria-label="Profile of the new session" value={value} options={options} onChange={onChange} />
      <p>{options.find((option) => option.value === value)?.description}</p>
    </>
  );
}

export function NewSession({ sessions, client, onCreated }: { sessions: SessionSummary[]; client: DaemonClient; onCreated: (sessionId: string) => void }) {
  const environments = seenEnvironments(sessions);
  const [picked, setPicked] = useState<string | null>(null);
  const [listed, setListed] = useState<{ client: DaemonClient; options: ProfileOption[] } | null>(null);
  const [profile, setProfile] = useState(NATIVE);
  const { busy, run, notice } = useCall();
  useEffect(() => {
    let current = true;
    void loadProfiles(client).then((options) => {
      if (current) setListed({ client, options });
    });
    return () => {
      current = false;
    };
  }, [client]);
  const environment = environments.find(({ value }) => value === picked) ?? environments[0];
  if (!environment) return null;
  // Another computer's list is never offered, nor a pick it does not have.
  const options = listed?.client === client ? listed.options : [];
  const chosen = options.some(({ value }) => value === profile) ? profile : NATIVE;
  return (
    <div className="actions">
      {notice}
      <Select aria-label="Environment of the new session" value={environment.value} options={environments} onChange={setPicked} />
      <ProfileChoice options={options} value={chosen} onChange={setProfile} />
      <button type="button" disabled={busy} onClick={() => void run(() => startSession(client, environment.value, chosen, onCreated))}>
        New session
      </button>
    </div>
  );
}
