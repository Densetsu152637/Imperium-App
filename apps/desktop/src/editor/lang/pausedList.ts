// The paused projects the window knows of: one entry a project, the latest reason winning.

export type Paused = { project: string; reason: string; files?: { path: string }[] };

export const dropPaused = (all: Paused[], project: string): Paused[] => all.filter((one) => one.project !== project);

export const addPaused = (all: Paused[], next: Paused): Paused[] => [...dropPaused(all, next.project), next];

// A pause found by asking (lang.status), which sends no notification: after a restart of the app
// or the daemon the notice is shown again from here.
const listeners = new Set<(paused: Paused) => void>();

export const onPausedFound = (listener: (paused: Paused) => void): (() => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

export const pausedFound = (paused: Paused): void => listeners.forEach((listener) => listener(paused));
