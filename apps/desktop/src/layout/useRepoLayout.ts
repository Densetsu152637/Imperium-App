// Reads the selected environment's `.imperium/layout.json` (projectFile.ts) when the connection,
// the environment or the session it is read through changes, and keeps the layout in the shapes
// (`withRepoLayout`) so `activeShape` sees it. The file is not watched: it is read again on those
// changes and when the window reconnects.

import { useEffect, useState, type Dispatch, type SetStateAction } from "react";

import { fileCaller } from "../files/caller";
import { readProjectLayout, sessionFor, type FileCaller, type ProjectLayoutRead } from "./projectFile";
import { withRepoLayout, type Shapes } from "./shapes";

/** What the last read of an environment's file found. */
export type RepoLayoutState = { environment: string; read: ProjectLayoutRead } | null;

export function useRepoLayout(
  client: FileCaller | null,
  environment: string | null,
  selected: string | null,
  sessions: { summary: { session_id: string; environment_id: string | null }; updatedAt: number }[],
  setShapes: Dispatch<SetStateAction<Shapes>>,
): RepoLayoutState {
  const [state, setState] = useState<RepoLayoutState>(null);
  const sessionId = sessionFor(environment, selected, sessions);
  useEffect(() => {
    if (!client || !environment || !sessionId) {
      // Nothing to read it through (disconnected, or no session yet): drop what an earlier read left.
      setState(null);
      if (environment) setShapes((all) => withRepoLayout(all, environment, null));
      return;
    }
    let current = true;
    void readProjectLayout(fileCaller(client), sessionId).then((read) => {
      if (!current) return;
      setState({ environment, read });
      setShapes((all) => withRepoLayout(all, environment, read.kind === "found" ? read.shape : null));
    });
    return () => {
      current = false;
    };
  }, [client, environment, sessionId, setShapes]);
  return state;
}
