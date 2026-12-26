// The Ratio packages and profiles the fake daemon reports (`harnesses.list`), as a fresh install
// has them: Consul and Emperor can run a session; Aedile, Apparitor and Quaestor have no `@turn`
// entry. `refuseProfiles` makes `session.create` refuse any harness but native with `-32005`, as
// the daemon does on a connection that is not the user's own.

import type { HarnessPackage, HarnessesListResult, SessionCreateParams } from "@imperium/protocol";

import { FORBIDDEN, RpcFailure, type FakeDaemon } from "./fake-daemon.ts";

const shipped = (name: string, hasTurn: boolean): HarnessPackage => ({
  name: `user:${name}`,
  version: "0.1.0",
  source: "user (shipped)",
  path: null,
  hash: null,
  closure_hash: null,
  has_turn: hasTurn,
  diagnostics: null,
  offered: name === "consul",
  active: true,
});

export const SHIPPED_HARNESSES: HarnessPackage[] = [
  shipped("aedile", false),
  shipped("apparitor", false),
  shipped("consul", true),
  shipped("emperor", true),
  shipped("quaestor", false),
];

export type FakeHarnessOptions = {
  /** `ratio.enabled`; true by default. */
  enabled?: boolean;
  /** `harness.select`; `native` by default. */
  select?: string;
  /** Refuse every `session.create` harness but native, as on a connection that is not the local socket. */
  refuseProfiles?: boolean;
};

/** Registers `harnesses.list`; with `refuseProfiles`, wraps `session.create` to refuse profiles. */
export function fakeHarnesses(daemon: FakeDaemon, { enabled = true, select = "native", refuseProfiles = false }: FakeHarnessOptions = {}): void {
  const list: HarnessesListResult = {
    packages: SHIPPED_HARNESSES,
    profiles: ["consul", "emperor"].map((name) => ({
      name,
      description: `Runs the ${name} Ratio harness that Imperium ships.`,
      harness: `ratio:user:${name}`,
      origin: "builtin",
      settings: [],
    })),
    enabled,
    select,
  };
  daemon.on("harnesses.list", () => list);
  if (!refuseProfiles) return;
  const create = daemon.handler("session.create");
  daemon.on("session.create", (params) => {
    const harness = (params as SessionCreateParams).profile;
    if (harness !== undefined && harness !== "native") {
      throw new RpcFailure(
        FORBIDDEN,
        "only a process of your own on the local socket may select a session's harness, and this connection is not on it (loopback TCP or a forwarded client)",
      );
    }
    return create?.(params);
  });
}
