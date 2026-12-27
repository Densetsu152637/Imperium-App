// The notice for a project whose language servers were paused because files that decide what they
// run changed. *Resume* accepts the files as they are now; it goes through the desktop app's own
// command, so nothing but the user can answer. File names come from the project: plain text only.

import { useEffect, useState } from "react";

import { appBridge, withAttachedDaemon, type Bridge } from "../../daemon/userCall.ts";
import { addPaused, dropPaused, onPausedFound, type Paused } from "./pausedList.ts";

type Client = {
  onNotification: (listener: (notification: { method: string; params?: unknown }) => void) => () => void;
};

const SHOWN = 10;

export function PausedNotices({ client, bridge }: { client: Client | null; bridge?: Bridge }) {
  const [paused, setPaused] = useState<Paused[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => onPausedFound((next) => setPaused((all) => addPaused(all, next))), []);

  useEffect(() => {
    setPaused([]);
    return client?.onNotification((notification) => {
      if (notification.method !== "lang.paused") return;
      const next = notification.params as Paused;
      setPaused((all) => addPaused(all, next));
    });
  }, [client]);

  const answer = async (command: "lang_resume" | "lang_keep_paused", project: string) => {
    try {
      await withAttachedDaemon((bridge ?? appBridge()).invoke)(command, { path: project });
      setError(null);
      setPaused((all) => dropPaused(all, project));
    } catch {
      setError("That could not be done. The language servers stay paused.");
    }
  };

  return (
    <>
      {paused.map(({ project, reason, files = [] }) => (
        <div key={project} role="alert" className="lang-paused">
          <p>
            Language servers are paused for {project}: {reason}.
          </p>
          <ul>
            {files.slice(0, SHOWN).map((file) => (
              <li key={file.path}>{file.path}</li>
            ))}
            {files.length > SHOWN && <li>and {files.length - SHOWN} more</li>}
          </ul>
          <p>Resume only if you accept these changes: the servers may run them.</p>
          <button type="button" onClick={() => void answer("lang_resume", project)}>
            Resume
          </button>
          <button type="button" onClick={() => void answer("lang_keep_paused", project)}>
            Keep paused
          </button>
          {error && <p role="status">{error}</p>}
        </div>
      ))}
    </>
  );
}
