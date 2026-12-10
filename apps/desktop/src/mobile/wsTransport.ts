import { RpcError, type Transport } from '../api';
import type { HelloResult, NodeEvent, NodeStatus, SessionAttachResult } from '../types';

// Must match asterism_proto::PROTO_VERSION; the daemon serves this page, so a mismatch means a stale page.
export const PROTO_VERSION = 3;
const PROTO_VERSION_PREVIOUS = PROTO_VERSION - 1;
export const UNAUTHORIZED = 4401;
const MIN_DELAY_MS = 1000;
const MAX_DELAY_MS = 30_000;
const REQUEST_TIMEOUT_MS = 30_000;
const LIVENESS_TIMEOUT_MS = 10_000;
// Clones, worktree setup/removal and VM provisioning can run for minutes; the liveness check still catches a dead socket.
const LONG_CALLS = new Set([
  'project.add',
  'project.clone',
  'project.clone_copy',
  'project.create',
  'project.ensure',
  'project.initialize',
  'project.worktree_remove',
  'project.worktree_prune',
  'project.worktree_sizes',
  'task.create',
  'task.delete',
  'task.delete_many',
  'task.restore',
  'session.send',
  'session.start',
  'machine.provision',
  'machine.pair',
  'machine.wake',
]);

export interface SocketLike {
  readonly readyState: number;
  onopen: (() => void) | null;
  onmessage: ((ev: { data: unknown }) => void) | null;
  onclose: ((ev: { code: number; reason: string }) => void) | null;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

export interface WsTransportOptions {
  url: string;
  token: string;
  createSocket?: (url: string) => SocketLike;
  onStatus: (status: NodeStatus) => void;
  onEvent: (event: NodeEvent) => void;
  onUnauthorized: () => void;
}

interface Pending {
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
}

const browserSocket = (url: string) => new WebSocket(url) as unknown as SocketLike;

export class WsTransport implements Transport {
  private socket: SocketLike | null = null;
  private ready = false;
  private nextId = 1;
  private readonly pending = new Map<number, Pending>();
  private readonly outputs = new Map<number, (data: string) => void>();
  private delay = MIN_DELAY_MS;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private stopped = false;

  constructor(private readonly options: WsTransportOptions) {}

  start() {
    this.connect();
  }

  stop() {
    this.stopped = true;
    clearTimeout(this.timer);
    this.socket?.close();
  }

  wake() {
    if (this.stopped) return;
    if (this.socket) {
      if (this.ready) void this.checkLiveness(this.socket);
      return;
    }
    clearTimeout(this.timer);
    this.delay = MIN_DELAY_MS;
    this.connect();
  }

  call<T>(method: string, params: Record<string, unknown>): Promise<T> {
    if (!this.ready)
      return Promise.reject(new RpcError('disconnected', 'Not connected to the daemon'));
    return this.request<T>(method, params);
  }

  async attach(sessionId: number, onOutput: (data: string) => void) {
    // Registered first: output can arrive before the attach response.
    this.outputs.set(sessionId, onOutput);
    try {
      return await this.call<SessionAttachResult>('session.attach', { session_id: sessionId });
    } catch (e) {
      this.outputs.delete(sessionId);
      throw e;
    }
  }

  async detach(sessionId: number) {
    this.outputs.delete(sessionId);
    if (this.ready) await this.call<null>('session.detach', { session_id: sessionId });
  }

  /** A sleeping device or a dropped network can leave the socket open but dead. */
  private async checkLiveness(socket: SocketLike) {
    try {
      await this.request('workspace.list', {}, LIVENESS_TIMEOUT_MS);
    } catch (e) {
      if (!(e instanceof RpcError) || e.kind !== 'disconnected' || socket !== this.socket) return;
      socket.close();
      // A dead socket may take minutes to report its close.
      this.onClose(socket, 1006, 'Connection lost');
    }
  }

  private request<T>(
    method: string,
    params: Record<string, unknown>,
    timeoutMs: number | null = LONG_CALLS.has(method) ? null : REQUEST_TIMEOUT_MS,
  ): Promise<T> {
    const id = this.nextId++;
    return new Promise<T>((resolve, reject) => {
      const timer =
        timeoutMs === null
          ? undefined
          : setTimeout(() => {
              if (this.pending.delete(id))
                reject(new RpcError('disconnected', `${method} got no reply from the daemon`));
            }, timeoutMs);
      this.pending.set(id, {
        resolve: (value) => {
          clearTimeout(timer);
          resolve(value as T);
        },
        reject: (error) => {
          clearTimeout(timer);
          reject(error);
        },
      });
      this.socket?.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
    });
  }

  private connect() {
    if (this.stopped) return;
    this.options.onStatus({ state: 'connecting' });
    const socket = (this.options.createSocket ?? browserSocket)(this.options.url);
    this.socket = socket;
    socket.onopen = () => {
      socket.send(JSON.stringify({ auth: this.options.token }));
      void this.handshake(socket);
    };
    socket.onmessage = (ev) => this.onMessage(String(ev.data));
    socket.onclose = (ev) => this.onClose(socket, ev.code, ev.reason);
  }

  private async handshake(socket: SocketLike) {
    try {
      const sayHello = (proto_version: number) =>
        this.request<HelloResult>('hello', { proto_version, client_kind: 'app' });
      const hello = await sayHello(PROTO_VERSION).catch((e) => {
        if (e instanceof RpcError && e.kind === 'incompatible_version') {
          return sayHello(PROTO_VERSION_PREVIOUS);
        }
        throw e;
      });
      await this.request<null>('subscribe', {});
      if (socket !== this.socket) return;
      this.ready = true;
      this.delay = MIN_DELAY_MS;
      this.options.onStatus({ state: 'connected', hello });
    } catch (e) {
      if (e instanceof RpcError && e.kind === 'incompatible_version') {
        this.stopped = true;
        this.options.onStatus({ state: 'incompatible', message: e.message });
        socket.close();
      } else if (socket === this.socket) {
        socket.close();
      }
    }
  }

  private onMessage(text: string) {
    let msg: {
      id?: number;
      result?: unknown;
      error?: { message: string; data?: { kind?: string } };
      method?: string;
      params?: { session_id?: number; data?: string };
    };
    try {
      msg = JSON.parse(text);
    } catch {
      return;
    }
    if (typeof msg.id === 'number') {
      const pending = this.pending.get(msg.id);
      if (!pending) return;
      this.pending.delete(msg.id);
      if (msg.error)
        pending.reject(new RpcError(msg.error.data?.kind ?? 'internal', msg.error.message));
      else pending.resolve(msg.result ?? null);
      return;
    }
    if (msg.method === 'session.output') {
      const { session_id, data } = msg.params ?? {};
      if (session_id !== undefined && data !== undefined) this.outputs.get(session_id)?.(data);
      return;
    }
    if (typeof msg.method === 'string')
      this.options.onEvent({ method: msg.method, params: msg.params } as NodeEvent);
  }

  private onClose(socket: SocketLike, code: number, reason: string) {
    if (socket !== this.socket) return;
    this.socket = null;
    this.ready = false;
    for (const pending of this.pending.values())
      pending.reject(new RpcError('disconnected', 'Connection to the daemon closed'));
    this.pending.clear();
    this.outputs.clear();
    if (code === UNAUTHORIZED) {
      this.stopped = true;
      this.options.onUnauthorized();
      return;
    }
    if (this.stopped) return;
    this.options.onStatus({ state: 'disconnected', reason: reason || 'Connection lost' });
    // The status handler may have stopped this transport.
    if (this.stopped) return;
    this.timer = setTimeout(() => this.connect(), this.delay);
    this.delay = Math.min(this.delay * 2, MAX_DELAY_MS);
  }
}
