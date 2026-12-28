// The one dialog that creates an account or signs in: what is sent and stored, finish in the
// browser, and whether to use the account that came back. Both buttons run the same flow and the
// app never asks for a password. Closing it while a sign-in waits cancels that sign-in.

import { useEffect, useRef, useState } from "react";

import type { CloudSignInPollResult, CloudSignInStarted } from "@imperium/protocol";
import { Notice } from "@imperium/ui";

import { Dialog } from "../components/Dialog";
import type { Caller } from "../daemon/userCall";
import { DISCLOSURE, pollEnd, pollSignIn, signInLink, signInStep, startSignIn, stepTitle, timeLeft } from "../models/cloudSignIn";
import { openExternal } from "../shared/openExternal";
import { cloudAccountChanged } from "./useCloudAccount";
import "../settings/cloudAccount.css";

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));
const POLL_MS = 2000;

export type SignInIntent = "create" | "sign_in";

export function CloudSignInDialog({ caller, intent, onClose }: { caller: Caller; intent: SignInIntent; onClose: () => void }) {
  const [started, setStarted] = useState<CloudSignInStarted | null>(null);
  const [poll, setPoll] = useState<CloudSignInPollResult | null>(null);
  const [ended, setEnded] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const [left, setLeft] = useState(0);
  // The sign-in that still waits, and which attempt answers count for.
  const open = useRef<string | null>(null);
  const attempt = useRef(0);
  const heading = useRef<HTMLHeadingElement>(null);
  const step = signInStep(started, poll, ended);

  const drop = () => {
    attempt.current += 1;
    const id = open.current;
    open.current = null;
    if (id) void pollSignIn(caller, id, false).catch(() => undefined);
  };
  const dropRef = useRef(drop);
  dropRef.current = drop;
  useEffect(() => () => dropRef.current(), []);

  // The button that was pressed is gone with its step: focus goes to the new step's heading.
  const first = useRef(true);
  useEffect(() => {
    if (first.current) first.current = false;
    else heading.current?.focus();
  }, [step]);

  const ask = async (id: string, confirm?: boolean) => {
    // A sign-in that was dropped or has ended is not asked about: its answer is not this one's.
    if (id !== open.current) return;
    const mine = attempt.current;
    try {
      const next = await pollSignIn(caller, id, confirm);
      if (mine !== attempt.current) return;
      if (next.state === "signed_in") {
        open.current = null;
        cloudAccountChanged();
        onClose();
        return;
      }
      const end = pollEnd(next);
      if (end !== null) open.current = null;
      setPoll(next);
      setEnded(end);
    } catch (failed) {
      if (mine === attempt.current) setEnded(message(failed));
    }
  };

  // One interval while the browser has it: the countdown's renders must not put the poll off.
  const askRef = useRef(ask);
  askRef.current = ask;
  useEffect(() => {
    if (step !== "browser" || !started) return;
    const timer = setInterval(() => void askRef.current(started.sign_in_id), POLL_MS);
    return () => clearInterval(timer);
  }, [step, started]);

  useEffect(() => {
    if (!started) return;
    const deadline = Date.now() + started.expires_in_s * 1000;
    const tick = () => setLeft(Math.max(0, Math.round((deadline - Date.now()) / 1000)));
    tick();
    const timer = setInterval(tick, 1000);
    return () => clearInterval(timer);
  }, [started]);

  const start = async (flow: "loopback" | "device") => {
    drop();
    const mine = attempt.current;
    setBusy(true);
    setEnded(null);
    setPoll(null);
    setCopied(false);
    try {
      const next = await startSignIn(caller, flow);
      if (mine !== attempt.current) {
        void pollSignIn(caller, next.sign_in_id, false).catch(() => undefined);
        return;
      }
      open.current = next.sign_in_id;
      setStarted(next);
    } catch (failed) {
      if (mine === attempt.current) setEnded(message(failed));
    } finally {
      setBusy(false);
    }
  };

  const cancel = () => {
    drop();
    setEnded("Sign-in cancelled. Nothing was stored on this computer.");
  };

  const link = started ? signInLink(started) : null;
  const copy = async () => {
    if (!link) return;
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
    } catch (failed) {
      setEnded(message(failed));
    }
  };

  const title = intent === "create" ? "Create your Imperium account" : "Sign in to Imperium Cloud";
  return (
    <Dialog label={title} title={title} onClose={onClose}>
      <div className="cloud-sign-in">
        <h3 ref={heading} tabIndex={-1} className="settings-subhead">{stepTitle(step, poll)}</h3>
        <span className="visually-hidden" role="status">{stepTitle(step, poll)}</span>
        {step === "terms" && (
          <>
            <ul>{DISCLOSURE.map((line) => <li key={line}>{line}</li>)}</ul>
            <p>Your browser asks for your Google, GitHub or Microsoft account and a passkey. Imperium never asks for a password.</p>
            <div className="cloud-actions">
              <button type="button" className="primary" disabled={busy} onClick={() => void start("loopback")}>Accept and continue</button>
              <button type="button" onClick={onClose}>Cancel</button>
            </div>
          </>
        )}
        {step === "browser" && started && (
          <>
            {started.flow === "loopback" && !started.browser_opened && <Notice tone="warn">The browser did not open. Press Open again, or copy the link into a browser.</Notice>}
            {started.user_code && <p>Enter the code <strong className="cloud-code">{started.user_code}</strong> at {started.verification_uri}.</p>}
            <p className="muted">{timeLeft(left)}</p>
            <div className="cloud-actions">
              {link && <button type="button" onClick={() => void openExternal(link).catch((failed: unknown) => setEnded(message(failed)))}>{started.flow === "device" ? "Open the page" : "Open again"}</button>}
              {link && <button type="button" onClick={() => void copy()}>{copied ? "Link copied" : "Copy link"}</button>}
              {started.flow === "loopback" && <button type="button" disabled={busy} onClick={() => void start("device")}>Use a code instead</button>}
              <button type="button" onClick={cancel}>Cancel</button>
            </div>
          </>
        )}
        {step === "confirm" && started && (
          <>
            <p>Use this account on this computer?</p>
            <div className="cloud-actions">
              <button type="button" className="primary" onClick={() => void ask(started.sign_in_id, true)}>Use this account</button>
              <button type="button" onClick={() => void ask(started.sign_in_id, false)}>Do not use it</button>
            </div>
          </>
        )}
        {step === "ended" && (
          <>
            <Notice tone="warn">{ended}</Notice>
            <div className="cloud-actions">
              <button
                type="button"
                className="primary"
                onClick={() => {
                  drop();
                  setStarted(null);
                  setPoll(null);
                  setEnded(null);
                }}
              >
                Try again
              </button>
              <button type="button" onClick={onClose}>Close</button>
            </div>
          </>
        )}
      </div>
    </Dialog>
  );
}
