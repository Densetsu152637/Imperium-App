// The push-to-talk key's row (Settings → Keyboard).

import { useCallback, useEffect, useState } from "react";
import { Notice } from "@imperium/ui";
import { Kbd } from "../components/Kbd";
import { Row } from "../components/SettingsRow";
import { formatShortcut } from "../commands/registry";
import type { Field } from "./fields";
import { DEFAULT_SETTINGS, type AppSettings } from "./settings";
import { choosePttKey, chordFromEvent, pttChord, pttEvent, setCapturing } from "./shortcuts";

/**
 * The push-to-talk key: "Change" waits for the next key combination, as Settings → Keyboard does.
 * One that sending or a shortcut uses is refused with the holder named, and the saved key stays.
 */
export function PushToTalkRow({ field, settings, onChange }: { field: Field; settings: AppSettings; onChange: (settings: AppSettings) => void }) {
  const [waiting, setWaiting] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const current = settings.pushToTalkKey;
  const chord = pttChord(current);

  const stop = useCallback(() => {
    setWaiting(false);
    setMessage(null);
  }, []);

  /** Saves a chord if it is free; otherwise says why and leaves the saved key alone. */
  const choose = useCallback(
    (next: string): boolean => {
      const choice = choosePttKey(settings.shortcuts, next, formatShortcut);
      if (!choice.ok) {
        setMessage(choice.error);
        return false;
      }
      onChange({ ...settings, pushToTalkKey: choice.value });
      setMessage(null);
      return true;
    },
    [settings, onChange],
  );

  useEffect(() => {
    if (!waiting) return;
    // The other shortcut handlers stand down while the key is being chosen.
    setCapturing(true);
    const onKey = (event: KeyboardEvent) => {
      // Tab moves on (leaving the button cancels); a key held down from before does not count.
      if (event.key === "Tab" && !event.ctrlKey && !event.metaKey && !event.altKey) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (event.key === "Escape" && !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey) {
        stop();
        return;
      }
      const next = chordFromEvent(pttEvent(event));
      if (!next) {
        // Only modifiers so far, unless AltGr is down: say why that cannot be the key.
        if (event.getModifierState("AltGraph") && !["Control", "Alt", "AltGraph", "Meta", "Shift"].includes(event.key)) {
          setMessage("AltGr combinations can't be used.");
        }
        return;
      }
      if (choose(next)) setWaiting(false);
    };
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("blur", stop);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("blur", stop);
      setCapturing(false);
    };
  }, [waiting, choose, stop]);

  const reset =
    current === DEFAULT_SETTINGS.pushToTalkKey ? null : (
      <button
        className="ghost reset-link"
        onClick={() => {
          setWaiting(false);
          choose(pttChord(DEFAULT_SETTINGS.pushToTalkKey) ?? "");
        }}
        aria-label={`Reset ${field.label} to its default`}
      >
        Reset
      </button>
    );
  return (
    <>
      <Row label={field.label} description={field.description} badge={reset}>
        {waiting ? <Kbd>Press the new keys…</Kbd> : <Kbd>{chord ? formatShortcut(chord) : "Off (mic button only)"}</Kbd>}
        <button
          onBlur={stop}
          onClick={() => {
            setWaiting(!waiting);
            setMessage(null);
          }}
        >
          {waiting ? "Cancel" : "Change"}
        </button>
        {current !== "off" && (
          <button
            className="ghost"
            onClick={() => {
              stop();
              onChange({ ...settings, pushToTalkKey: "off" });
            }}
          >
            Turn off
          </button>
        )}
      </Row>
      {message && (
        <Notice tone="warn">
          {message}
          {waiting ? " Press another combination, or Esc." : ""}
        </Notice>
      )}
    </>
  );
}
