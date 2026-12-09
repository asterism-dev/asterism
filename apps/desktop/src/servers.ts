import { reactive, watch } from 'vue';
import { deleteFailures } from './activity';
import {
  apiFor,
  createApi,
  errorMessage,
  registerServer,
  setTransport,
  unregisterServer,
  type Transport,
} from './api';
import { floatKey, workspaceKey } from './dock/model';
import { remove } from './dock/storage';
import { pairingTarget } from './mobile/pairing';
import { WsTransport, type SocketLike } from './mobile/wsTransport';
import { entityKey, homeServer, keyOf, withServer } from './serverKey';
import {
  applyEvent,
  dropServer,
  findTask,
  isConnected,
  refreshServer,
  state,
  toast,
} from './store';
import type { HelloResult, Machine, MachineState, NodeEvent, NodeStatus, Session } from './types';

/** `url` is the server's socket, `ws(s)://host[:port]/ws`. */
export interface ServerEntry {
  id: string;
  name: string;
  url: string;
  /** Set for a server another server manages as a machine; `machine` is its id there. */
  managedBy?: { server: string; machine: number };
}
export type ServerConn = { entry: ServerEntry; status: NodeStatus | { state: 'revoked' } };
export interface SecretStore {
  get(id: string): Promise<string | null>;
  set(id: string, token: string): Promise<void>;
  delete(id: string): Promise<void>;
}
interface StartOptions {
  secrets: SecretStore;
  storage: Pick<Storage, 'getItem' | 'setItem'>;
  createSocket?: (url: string) => SocketLike;
  /** Called when a paired server's session starts waiting for the user. */
  onWaiting?: (session: Session) => void;
  /** Replaces the home transport, e.g. a same-origin WebSocket outside the desktop app. */
  home?: Transport & { wake?: () => void };
}

const CATALOG_KEY = 'asterism.servers';

/** Home and paired servers by id. */
export const servers = reactive<Record<string, ServerConn>>({});
/** Why pairing with a managed server failed, by its server id. */
export const managedFailures = reactive<Record<string, { name: string; error: string }>>({});

const transports = new Map<string, WsTransport>();
let options: StartOptions | null = null;
let homeKey: string | null = null;
let listening = false;

function started(): StartOptions {
  if (!options) throw new Error('servers are not started');
  return options;
}

function loadCatalog(storage: StartOptions['storage']): ServerEntry[] {
  try {
    const entries: unknown = JSON.parse(storage.getItem(CATALOG_KEY) ?? '[]');
    return Array.isArray(entries) ? (entries as ServerEntry[]) : [];
  } catch {
    return [];
  }
}

function saveCatalog() {
  const entries = Object.values(servers)
    .filter((c) => c.entry.id !== homeKey)
    .map((c) => ({ ...c.entry }));
  started().storage.setItem(CATALOG_KEY, JSON.stringify(entries));
}

/** Client-side reactions to any server's event; call before applyEvent, which replaces the previous activity. */
export function eventEffects(server: string, event: NodeEvent) {
  if (event.method === 'activity.changed') {
    const next = withServer(server, event.params);
    const prev = state.activities.find((a) => keyOf(a) === keyOf(next));
    const failures = deleteFailures(prev, next);
    if (failures) toast(failures);
  }
  if (event.method === 'task.removed') {
    remove(workspaceKey(entityKey(server, event.params.task_id)));
    remove(floatKey(entityKey(server, event.params.task_id)));
  }
}

function disconnect(id: string) {
  transports.get(id)?.stop();
  transports.delete(id);
  unregisterServer(id);
}

function connect(entry: ServerEntry, token: string) {
  const { id } = entry;
  const { secrets, createSocket } = started();
  // A replaced transport may still report; only the current one speaks for `id`.
  const current = () => transports.get(id) === transport;
  const transport: WsTransport = new WsTransport({
    url: entry.url,
    token,
    createSocket,
    onStatus: (status) => {
      if (!current()) return;
      servers[id].status = status;
      if (status.state !== 'connected') return;
      servers[id].entry.name = status.hello.hostname;
      saveCatalog();
      refreshServer(id).catch(() => {});
    },
    onEvent: (event) => {
      if (!current()) return;
      // Archiving dropped the task's sessions from the store; a restore needs them back.
      const restored =
        event.method === 'task.changed' &&
        !event.params.archived &&
        !findTask(state, entityKey(id, event.params.id));
      eventEffects(id, event);
      const waiting = applyEvent(state, id, event);
      if (waiting) started().onWaiting?.(waiting);
      if (restored) refreshServer(id).catch(() => {});
    },
    onUnauthorized: () => {
      if (!current()) return;
      servers[id].status = { state: 'revoked' };
      secrets.delete(id).catch(() => {});
    },
  });
  transports.set(id, transport);
  registerServer(id, createApi(transport));
  transport.start();
}

/** Connects to every paired server in the background; nothing here waits for a remote. */
export function startServers(opts: StartOptions): void {
  for (const id of Object.keys(servers)) {
    if (id === homeKey) continue;
    disconnect(id);
    delete servers[id];
  }
  options = opts;
  if (opts.home) setTransport(opts.home);
  for (const entry of loadCatalog(opts.storage)) {
    servers[entry.id] = { entry, status: { state: 'connecting' } };
    opts.secrets.get(entry.id).then(
      (token) => {
        // A pairing made meanwhile already connected with its own token.
        if (options !== opts || !servers[entry.id] || transports.has(entry.id)) return;
        if (token) connect(entry, token);
        else servers[entry.id].status = { state: 'revoked' };
      },
      (e) => {
        if (options === opts && servers[entry.id])
          servers[entry.id].status = { state: 'disconnected', reason: errorMessage(e) };
      },
    );
  }
  if (!listening) {
    listening = true;
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'visible') wakeServers();
    });
    window.addEventListener('online', wakeServers);
  }
}

/** Mirrors the home connection into `servers`; call after the home id is adopted. */
export function setHomeStatus(status: NodeStatus) {
  const prev = homeKey === null ? undefined : servers[homeKey];
  if (homeKey !== null) delete servers[homeKey];
  homeKey = homeServer();
  const name = 'hello' in status ? status.hello.hostname : (prev?.entry.name ?? '');
  servers[homeKey] = { entry: { id: homeKey, name, url: '' }, status };
}

const PROBE_TIMEOUT_MS = 10_000;

class TokenRejected extends Error {}

/** Says hello with the pairing token, then hangs up; rejects unless the server accepts it. */
function probe(url: string, token: string): Promise<HelloResult> {
  return new Promise((resolve, reject) => {
    const fail = (message: string) => {
      transport.stop();
      reject(new Error(message));
    };
    // A blackholed connect may never close on its own.
    const timer = setTimeout(() => fail(`Cannot reach ${url}`), PROBE_TIMEOUT_MS);
    const transport: WsTransport = new WsTransport({
      url,
      token,
      createSocket: started().createSocket,
      onStatus: (status) => {
        if (status.state === 'connecting') return;
        clearTimeout(timer);
        if (status.state === 'connected') {
          transport.stop();
          resolve(status.hello);
        } else fail(status.state === 'incompatible' ? status.message : `Cannot reach ${url}`);
      },
      onEvent: () => {},
      onUnauthorized: () => {
        clearTimeout(timer);
        transport.stop();
        reject(new TokenRejected('The server rejected this pairing token'));
      },
    });
    transport.start();
  });
}

export async function pairServer(input: string): Promise<ServerEntry> {
  const { secrets } = started();
  const target = pairingTarget(input);
  if (!target) throw new Error('Paste a pairing URL that ends in #token=…');
  const hello = await probe(target.url, target.token);
  // Protocol-2 servers have no id; their socket url stands in.
  const id = hello.server_id || target.url;
  if (id === homeServer()) throw new Error('This is the home server');
  const entry: ServerEntry = {
    id,
    name: hello.hostname,
    url: target.url,
    managedBy: servers[id]?.entry.managedBy,
  };
  await secrets.set(id, target.token);
  disconnect(id);
  servers[id] = { entry, status: { state: 'connecting' } };
  saveCatalog();
  connect(entry, target.token);
  return entry;
}

export async function removeServer(id: string): Promise<void> {
  disconnect(id);
  delete servers[id];
  saveCatalog();
  dropServer(state, id);
  await started().secrets.delete(id);
}

let syncing = Promise.resolve();
// Pairing URLs minted for managed servers that could not be paired yet; they hold tokens, so never persisted.
const mintedUrls = new Map<string, string>();

/** Pairs with the ready machines `home` manages and drops entries for machines it no longer has; never rejects. */
export function syncManaged(home: string, machines: Machine[]): Promise<void> {
  syncing = syncing.then(() => syncNow(home, machines));
  return syncing;
}

async function syncNow(home: string, machines: Machine[]) {
  const owned = machines.filter((m) => m.server === home);
  for (const c of Object.values(servers)) {
    const by = c.entry.managedBy;
    if (by?.server === home && !owned.some((m) => m.id === by.machine))
      await removeServer(c.entry.id).catch(() => {});
  }
  const gone = (id: string) => !owned.some((m) => m.status.server_id === id);
  for (const id of Object.keys(managedFailures)) if (gone(id)) delete managedFailures[id];
  for (const id of mintedUrls.keys()) if (gone(id)) mintedUrls.delete(id);
  const managed = (m: Machine) =>
    Object.values(servers).some(
      (c) => c.entry.managedBy?.server === home && c.entry.managedBy.machine === m.id,
    );
  for (const m of owned) {
    const id = m.status.server_id;
    if (m.status.state !== 'ready' || !id || servers[id] || managed(m)) continue;
    // Minting makes a device on the managed server, so only a rejected token earns a new one.
    const pair = async () => {
      const url =
        mintedUrls.get(id) ??
        (await apiFor(home).pairMachine(m.id, servers[home]?.entry.name || 'desktop')).url;
      mintedUrls.set(id, url);
      return pairServer(url);
    };
    try {
      const stored = mintedUrls.has(id);
      const entry = await pair().catch((e) => {
        if (!stored || !(e instanceof TokenRejected)) throw e;
        mintedUrls.delete(id);
        return pair();
      });
      servers[entry.id].entry.managedBy = { server: home, machine: m.id };
      saveCatalog();
      mintedUrls.delete(id);
      delete managedFailures[id];
    } catch (e) {
      managedFailures[id] = { name: m.name, error: errorMessage(e) };
    }
  }
}

export function managedState(id: string): MachineState | null {
  const by = servers[id]?.entry.managedBy;
  if (!by) return null;
  const m = state.machines.find((m) => m.server === by.server && m.id === by.machine);
  return m?.status.state ?? null;
}

export async function wakeManaged(id: string): Promise<void> {
  const by = servers[id]?.entry.managedBy;
  if (!by) throw new Error(`${id} is not a managed server`);
  await apiFor(by.server).wakeMachine(by.machine);
  wakeServers();
}

export function wakeServers(): void {
  for (const transport of transports.values()) transport.wake();
  options?.home?.wake?.();
}

export function serverOnline(id: string): boolean {
  const status = servers[id]?.status;
  return !!status && status.state !== 'revoked' && isConnected(status);
}

/** Resolves once `id` is connected, e.g. right after pairing or waking it. */
export function whenOnline(id: string, timeoutMs = 30_000): Promise<void> {
  if (serverOnline(id)) return Promise.resolve();
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      stop();
      reject(new Error(`${servers[id]?.entry.name || id} did not come online`));
    }, timeoutMs);
    const stop = watch(
      () => serverOnline(id),
      (online) => {
        if (!online) return;
        clearTimeout(timer);
        stop();
        resolve();
      },
      { flush: 'sync' },
    );
  });
}

export function serverStatusLabel({ entry, status }: ServerConn): string {
  const online = status.state !== 'revoked' && isConnected(status);
  if (!online && managedState(entry.id) === 'hibernated') return 'Hibernated';
  switch (status.state) {
    case 'connected':
    case 'update_available':
      return 'Connected';
    case 'connecting':
      return 'Connecting…';
    case 'disconnected':
      return `Offline: ${status.reason}`;
    case 'incompatible':
      return status.message;
    case 'revoked':
      return 'Pairing revoked, pair again';
  }
}

/** Home first, then the paired servers by name. */
export function serverList(): ServerConn[] {
  const home = homeServer();
  const rank = (c: ServerConn) => (c.entry.id === home ? 0 : 1);
  return Object.values(servers).sort(
    (a, b) => rank(a) - rank(b) || a.entry.name.localeCompare(b.entry.name),
  );
}
