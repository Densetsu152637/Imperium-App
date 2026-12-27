// What the maths tool's card shows. `cas.state` has no generated type yet, so it is typed here.

export interface CasView {
  state: "not_set_up" | "setting_up" | "ready" | "failed" | "unavailable";
  reason: string | null;
  removable: boolean;
  size: string;
  source: string;
  folder: string;
}

export const CAS_BADGES: Record<CasView["state"], { text: string; tone: "ok" | "warn" | "danger" | "neutral" }> = {
  not_set_up: { text: "Not set up", tone: "neutral" },
  setting_up: { text: "Setting up", tone: "warn" },
  ready: { text: "Ready", tone: "ok" },
  failed: { text: "Failed", tone: "danger" },
  unavailable: { text: "Unavailable", tone: "neutral" },
};

/** Which buttons the card offers in this state. */
export function casActions(view: CasView): { setUp: string | null; remove: boolean } {
  const setUp = view.state === "not_set_up" ? "Set up" : view.state === "failed" ? "Try again" : null;
  return { setUp, remove: view.removable && view.state !== "setting_up" };
}
