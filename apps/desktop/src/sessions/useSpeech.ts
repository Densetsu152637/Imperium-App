// Hooks this window's player to its daemon connection: auto-read of the focused session, the stop
// key, Esc while something plays, and the gesture a webview needs before it plays audio.

import { useEffect, useRef } from "react";
import { ROOT, type DaemonClient } from "@imperium/client";
import type { SessionEventParams } from "@imperium/protocol";
import { callGated } from "../daemon/userCall";
import { isCapturing, triggers, type ShortcutOverrides } from "../settings/shortcuts";
import { AutoRead, player } from "./player";

export function useSpeech(client: DaemonClient | null, focused: string | null, isDetached: boolean, shortcuts: ShortcutOverrides | undefined): void {
  const latest = useRef({ focused, shortcuts });
  latest.current = { focused, shortcuts };
  player.session = focused;

  useEffect(() => {
    if (!client) return;
    const tracker = new AutoRead();
    const detach = player.attach(client, (params) => callGated(client, "voice.consent_grant", params));
    const off = client.onNotification((notification) => {
      if (notification.method !== "session.event") return;
      const { session_id, agent_id, event } = notification.params as SessionEventParams;
      // A new message stops the reading, wherever it was sent from.
      if (agent_id === ROOT && session_id === latest.current.focused && event.type === "turn_started") player.stop();
      const texts = tracker.event(session_id, agent_id, event, latest.current.focused);
      // Only the main window reads by itself, so a detached one does not say it a second time.
      if (texts && !isDetached) void player.autoRead(texts);
    });
    return () => {
      off();
      detach();
    };
  }, [client, isDetached]);

  useEffect(() => {
    const unlock = () => player.unlock();
    const onKey = (event: KeyboardEvent) => {
      unlock();
      if (isCapturing() || !player.state().playing) return;
      const escape = event.key === "Escape" && !event.defaultPrevented;
      if (!escape && !triggers(event, latest.current.shortcuts, "voice.stopSpeaking")) return;
      // Consumed, so Esc does not also close a sheet or a dialog.
      event.preventDefault();
      event.stopPropagation();
      player.stop();
    };
    const end = () => player.stop();
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("pointerdown", unlock, true);
    window.addEventListener("pagehide", end);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("pointerdown", unlock, true);
      window.removeEventListener("pagehide", end);
    };
  }, []);
}
