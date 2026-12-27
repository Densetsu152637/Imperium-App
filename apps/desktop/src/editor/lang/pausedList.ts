// The paused projects the window knows of: one entry a project, the latest reason winning.

export type Paused = { project: string; reason: string; files?: { path: string }[] };

export const dropPaused = (all: Paused[], project: string): Paused[] => all.filter((one) => one.project !== project);

export const addPaused = (all: Paused[], next: Paused): Paused[] => [...dropPaused(all, next.project), next];
