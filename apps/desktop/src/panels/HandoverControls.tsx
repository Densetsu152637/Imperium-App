// "Continue on another computer" and "Bring back" for one session. Every call that changes
// anything goes through the app's own connection (userCaller), which neither a mod nor a page
// can reach. Text from the other computer is drawn as plain text.

import { useCallback, useEffect, useState } from "react";

import type { HandoverPreview, HandoverStatusResult, SessionAway } from "@imperium/protocol";
import { Field, Notice } from "@imperium/ui";

import { Dialog } from "../components/Dialog";
import { rememberServer, serverProfiles } from "../daemon/remoteConnection";
import { type Caller, userCaller } from "../daemon/userCall";
import { BRANCH_WARNING, type HandoverOffer, handoverView, noHandover, UNSUPPORTED } from "../sessions/handover";
import { message, plain } from "../shared/plainText";

const LABELS: Record<HandoverOffer, string> = {
  start: "Continue on another computer…",
  finish: "Try the hand-over again",
  open_there: "Open there",
  bring_back: "Bring back",
  branch_here: "Continue here as a branch…",
  erase_copy: "Erase the copy there…",
  keep_branch: "Continue here as a branch…",
  keep_all: "Continue all as branches…",
};

export function HandoverControls({
  sessionId,
  away,
  caller = userCaller,
  onReturned,
}: {
  sessionId: string;
  away: SessionAway | null;
  caller?: Caller;
  onReturned?: () => void;
}) {
  const [status, setStatus] = useState<HandoverStatusResult | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  const [confirm, setConfirm] = useState<HandoverOffer | null>(null);

  useEffect(() => {
    let live = true;
    caller.call<HandoverStatusResult>("handover.status", { session_id: sessionId }).then(
      (found) => live && setStatus(found),
      (failure) => live && setUnsupported(noHandover(failure)),
    );
    return () => {
      live = false;
    };
  }, [caller, sessionId, away?.state]);

  const act = useCallback(
    async (method: string, params: Record<string, unknown>) => {
      setBusy(true);
      setError(null);
      setConfirm(null);
      try {
        setStatus(await caller.call<HandoverStatusResult>(method, params));
        if (method === "handover.bring_back") onReturned?.();
      } catch (failure) {
        setError(message(failure));
      }
      setBusy(false);
    },
    [caller, onReturned],
  );

  const view = handoverView(away, status);
  if (unsupported) return away ? <Notice tone="warn">{UNSUPPORTED}</Notice> : null;

  const openThere = async () => {
    setError(null);
    const name = away?.computer ?? "";
    try {
      const { profiles } = await serverProfiles({ action: "list" });
      if (!profiles.some((profile) => profile.name === name)) {
        setError(`${plain(name)} is saved with \`imperium remote\` but not as a server in this app. Add it in Settings, Servers.`);
        return;
      }
      rememberServer(name);
      window.location.reload();
    } catch (failure) {
      setError(message(failure));
    }
  };
  const run = (offer: HandoverOffer) => {
    const session = { session_id: sessionId };
    if (offer === "start") setAsking(true);
    else if (offer === "finish") void act("handover.start", session);
    else if (offer === "open_there") void openThere();
    else if (offer === "bring_back") void act("handover.bring_back", session);
    else setConfirm(offer);
  };
  const agree = () => {
    if (confirm === "erase_copy") void act("handover.close", { session_id: sessionId });
    else if (confirm === "branch_here") void act("handover.branch_here", { session_id: sessionId });
    else void act("handover.decide", { session_id: confirm === "keep_all" ? "all" : sessionId, choice: "keep" });
  };

  return (
    <div className="handover">
      {view.headline && <Notice tone="warn" title={view.headline}>{view.question}</Notice>}
      {view.unreturned.length > 0 && (
        <ul aria-label="Not returned">
          {view.unreturned.map((line, index) => (
            <li key={index}>{line}</li>
          ))}
        </ul>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
      {error?.includes("close the copy on") && (
        <button onClick={() => void act("handover.decide", { session_id: sessionId, choice: "forget" })} disabled={busy}>
          That computer is gone: forget the copy there
        </button>
      )}
      {confirm ? (
        <>
          <Notice tone="warn">
            {confirm === "erase_copy" ? "Erase the other copy, with everything listed as not returned?" : BRANCH_WARNING}
          </Notice>
          <button onClick={() => setConfirm(null)} autoFocus>Cancel</button>
          <button onClick={agree}>{confirm === "erase_copy" ? "Erase it" : "Make the branch"}</button>
        </>
      ) : (
        view.offers.map((offer) => (
          <button key={offer} onClick={() => run(offer)} disabled={busy}>
            {LABELS[offer]}
          </button>
        ))
      )}
      {asking && (
        <HandoverDialog
          sessionId={sessionId}
          caller={caller}
          onStarted={(found) => {
            setStatus(found);
            setAsking(false);
          }}
          onClose={() => setAsking(false)}
        />
      )}
    </div>
  );
}

/** Chooses the computer, shows what would leave, and hands over with the preview's token. */
function HandoverDialog({
  sessionId,
  caller,
  onStarted,
  onClose,
}: {
  sessionId: string;
  caller: Caller;
  onStarted: (status: HandoverStatusResult) => void;
  onClose: () => void;
}) {
  const [saved, setSaved] = useState<string[]>([]);
  const [remote, setRemote] = useState("");
  const [preview, setPreview] = useState<HandoverPreview | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [files, setFiles] = useState(false);

  useEffect(() => {
    serverProfiles({ action: "list" }).then(
      (catalog) => setSaved(catalog.profiles.map((profile) => profile.name)),
      () => setSaved([]),
    );
  }, []);

  const send = async () => {
    setBusy(true);
    setError(null);
    try {
      const params = { session_id: sessionId, remote: remote.trim(), files };
      if (preview) onStarted(await caller.call<HandoverStatusResult>("handover.start", { ...params, token: preview.token }));
      else setPreview(await caller.call<HandoverPreview>("handover.preview", params));
    } catch (failure) {
      setPreview(null);
      setError(message(failure));
    }
    setBusy(false);
  };
  const missing = preview
    ? [...(preview.missing_tools ?? []), ...(preview.missing_connectors ?? []), ...(preview.missing_secrets ?? [])]
    : [];

  return (
    <Dialog
      label="Continue on another computer"
      title="Continue on another computer"
      notice={error ? <Notice tone="danger">{error}</Notice> : undefined}
      onClose={() => !busy && onClose()}
      footer={
        <>
          <button onClick={onClose} disabled={busy}>Cancel</button>
          <button className="primary" onClick={() => void send()} disabled={busy || !remote.trim()}>
            {preview ? "Continue there" : "Preview"}
          </button>
        </>
      }
    >
      <Field
        label="Computer"
        hint="The name it was saved under with `imperium remote`. That list can differ from the servers saved in this app, which are only suggested here."
      >
        <input
          list="handover-computers"
          value={remote}
          disabled={busy}
          onChange={(event) => {
            setRemote(event.target.value);
            setPreview(null);
          }}
        />
      </Field>
      <datalist id="handover-computers">
        {saved.map((name) => (
          <option key={name} value={name} />
        ))}
      </datalist>
      <label>
        <input
          type="checkbox"
          checked={files}
          disabled={busy}
          onChange={(event) => {
            setFiles(event.target.checked);
            setPreview(null);
          }}
        />{" "}
        Send the project&apos;s Git files too (needs the handover.files setting on both computers)
      </label>
      {preview && (
        <ul aria-label="What would leave">
          {[...(preview.lines ?? []), ...(preview.left_out ?? [])].map((line, index) => (
            <li key={index}>{plain(line)}</li>
          ))}
          {missing.map((name, index) => (
            <li key={`missing-${index}`}>Missing there: {plain(name)}</li>
          ))}
        </ul>
      )}
    </Dialog>
  );
}

/**
 * The files that came back from another computer, for the Review panel: what applying them would
 * change, and the explicit apply. Draws nothing for a session without returned files.
 */
export function ReturnedFiles({ sessionId, caller = userCaller }: { sessionId: string; caller?: Caller }) {
  const [shown, setShown] = useState<HandoverStatusResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const ask = useCallback(
    async (choice: "files" | "apply" | "apply_held") => {
      setBusy(true);
      setError(null);
      try {
        setShown(await caller.call<HandoverStatusResult>("handover.decide", { session_id: sessionId, choice }));
      } catch (failure) {
        // The first look fails for every session nothing came back to.
        if (choice !== "files") setError(message(failure));
      }
      setBusy(false);
    },
    [caller, sessionId],
  );
  useEffect(() => void ask("files"), [ask]);

  if (!shown?.question) return null;
  return (
    <section className="handover" aria-label="Returned files">
      <Notice title="Files from the other computer">{plain(shown.question)}</Notice>
      <ul aria-label="Returned changes">
        {(shown.unreturned ?? []).map((line, index) => (
          <li key={index}>{plain(line)}</li>
        ))}
      </ul>
      {error && <Notice tone="danger">{error}</Notice>}
      <button onClick={() => void ask("files")} disabled={busy}>Preview again</button>
      <button onClick={() => void ask("apply_held")} disabled={busy}>Accept the Git settings files</button>
      <button onClick={() => void ask("apply")} disabled={busy}>Apply to the folder</button>
    </section>
  );
}
