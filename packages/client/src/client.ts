// JSON-RPC client for imperium-core. It speaks through an `RpcTransport`; `connect` opens the
// WebSocket one and performs `system.handshake`.

import type { HandshakeParams, HandshakeResult, Notification } from "@imperium/protocol";

import type { DaemonConnection, RpcTransport } from "./transport.ts";
import { WebSocketTransport, type SocketFactory } from "./webSocketTransport.ts";

/**
 * The protocol version this client speaks: `PROTOCOL_VERSION` of crates/imperium-protocol, which a
 * test holds it to. The daemon withholds notifications newer than the version it is told.
 */
export const PROTOCOL_VERSION = { major: 0, minor: 133 } as const;

export type ClientOptions = {
  /** Named to the daemon in the handshake, such as `imperium-desktop`. */
  client: { name: string; version: string };
  /** Opens the socket; defaults to the platform's `WebSocket`. */
  createSocket?: SocketFactory;
};

/** The first protocol minor whose daemon knows `profile`. */
const PROFILE_PROTOCOL_MINOR = 131;

/** An older daemon drops `profile` and runs its default, so it is sent the old name, `harness`. */
function forDaemon(method: string, params: unknown, daemon: HandshakeResult | null): unknown {
  const protocol = daemon?.protocol;
  if (!protocol || protocol.major > 0 || protocol.minor >= PROFILE_PROTOCOL_MINOR) return params;
  if (method !== "session.create" && method !== "session.control") return params;
  if (typeof params !== "object" || params === null || !("profile" in params)) return params;
  const { profile, ...rest } = params;
  return { ...rest, harness: profile };
}

export class DaemonClient {
  private readonly transport: RpcTransport;
  daemon: HandshakeResult | null = null;

  constructor(transport: RpcTransport) {
    this.transport = transport;
  }

  /** Opens the socket and performs `system.handshake`. */
  static async connect(connection: DaemonConnection, options: ClientOptions): Promise<DaemonClient> {
    const transport = await WebSocketTransport.open(connection, options.createSocket);
    return DaemonClient.handshake(transport, options.client);
  }

  /** Performs `system.handshake` over an already open transport. */
  static async handshake(transport: RpcTransport, client: ClientOptions["client"]): Promise<DaemonClient> {
    const daemonClient = new DaemonClient(transport);
    const params: HandshakeParams = { client, protocol: { ...PROTOCOL_VERSION } };
    daemonClient.daemon = await daemonClient.call<HandshakeResult>("system.handshake", params);
    return daemonClient;
  }

  call<Result>(method: string, params: unknown = {}): Promise<Result> {
    return this.transport.call<Result>(method, forDaemon(method, params, this.daemon));
  }

  notify(method: string, params: unknown = {}): void {
    this.transport.notify(method, params);
  }

  /** Subscribes to server notifications; returns an unsubscribe function. */
  onNotification(listener: (notification: Notification) => void): () => void {
    return this.transport.onNotification(listener);
  }

  onClose(listener: () => void): void {
    this.transport.onClose(listener);
  }

  close(): void {
    this.transport.close();
  }
}
