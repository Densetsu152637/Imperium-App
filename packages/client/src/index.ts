export { DaemonClient, PROTOCOL_VERSION, type ClientOptions } from "./client.ts";
export { RpcError } from "./rpcError.ts";
export type { DaemonConnection, RpcTransport } from "./transport.ts";
export { WebSocketTransport, type SocketFactory, type SocketLike } from "./webSocketTransport.ts";

// Session logic, shared by the desktop and phone apps. `waits.ts` and `agentView.ts` each define a
// `formatElapsed` (different formats), so the wait line's is exported as `formatWaitElapsed`.
export * from "./sessions/agentView.ts";
export * from "./sessions/follow.ts";
export * from "./sessions/harness.ts";
export * from "./sessions/knowledge.ts";
export * from "./sessions/preview.ts";
export * from "./sessions/sessions.ts";
export * from "./sessions/thinking.ts";
export * from "./sessions/toolCalls.ts";
export * from "./sessions/transcriptView.ts";
export * from "./sessions/useSessionStore.ts";
export {
  applyResidency,
  applySent,
  applyWait,
  describeWait,
  formatElapsed as formatWaitElapsed,
  installText,
  localWaitText,
  residencyText,
  residencyTarget,
  type AgentWait,
  type Residency,
  type ResidencyNote,
  type Sent,
  type WaitAction,
  type WaitCause,
  type WaitView,
  type Waits,
} from "./sessions/waits.ts";
