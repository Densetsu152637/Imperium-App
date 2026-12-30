// Failed actions with no place of their own are toasts (docs/22, States): what failed as the
// title, the error's own words as the body. Never the browser's alert.

import { errorMessage } from "../shared/errorMessage.ts";
import { useCallback, useRef, useState, type Dispatch, type RefObject, type SetStateAction } from "react";

import type { Toast } from "@imperium/ui";

/** Shows `error` as a toast titled with what failed. */
export type Report = (error: unknown, title?: string) => void;

/** The failure toasts and the ways to raise one. */
export type Failures = {
  failureToasts: Toast[];
  setFailureToasts: Dispatch<SetStateAction<Toast[]>>;
  dismissFailureToast: (id: string) => void;
  /** Failures already shown, by key, so a repeat inside its window stays quiet (failureNotices.ts). */
  failureMemory: RefObject<Map<string, number>>;
  report: Report;
  /** A rejection handler that reports under `title`. */
  fail: (title: string) => (error: unknown) => void;
};

/** Holds the failure toasts; at most the last four show. */
export function useFailures(): Failures {
  const failureMemory = useRef(new Map<string, number>());
  const [failureToasts, setFailureToasts] = useState<Toast[]>([]);
  const dismissFailureToast = useCallback((id: string) => setFailureToasts((all) => all.filter((t) => t.id !== id)), []);
  const toastCount = useRef(0);
  const report: Report = (error, title = "Something went wrong") =>
    setFailureToasts((all) => [...all.slice(-3), { id: `report:${++toastCount.current}`, tone: "danger", title, body: errorMessage(error) }]);
  const fail = (title: string) => (error: unknown) => report(error, title);
  return { failureToasts, setFailureToasts, dismissFailureToast, failureMemory, report, fail };
}
