import { Mic } from "lucide-react";
import { useSyncExternalStore } from "react";
import { microphoneLive } from "../sessions/capture";

/** Shown in the window chrome for as long as any microphone track is live, and never otherwise. */
export function RecordingIndicator() {
  const live = useSyncExternalStore(microphoneLive.subscribe, microphoneLive.get, microphoneLive.get);
  if (!live) return null;
  return (
    <span className="recording-indicator" role="status">
      <Mic aria-hidden="true" size={14} /> Recording
    </span>
  );
}
