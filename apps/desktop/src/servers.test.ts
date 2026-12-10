import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { apiFor, type Transport } from './api';
import { floatKey, workspaceKey } from './dock/model';
import { WsTransport, type SocketLike } from './mobile/wsTransport';
import {
  pairServer,
  removeServer,
  serverList,
  serverStatusLabel,
  setHomeStatus,
  servers,
  startServers,
  managedFailures,
  syncManaged,
  wakeManaged,
  wakeServers,
  type SecretStore,
  type ServerEntry,
} from './servers';
import { homeServer } from './serverKey';
import { applyEvent, refresh, state } from './store';
import type { Machine, MachineState } from './types';

interface FakeServer {
  serverId: string;
  hostname: string;
  tasks: unknown[];
  opens: boolean;
  rejects?: boolean;
}

class FakeSocket implements SocketLike {
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((ev: { data: unknown }) => void) | null = null;
  onclose: ((ev: { code: number; reason: string }) => void) | null = null;
  constructor(private readonly server: FakeServer) {
    if (server.opens)
      queueMicrotask(() => {
        if (server.rejects) return this.drop(4401);
        this.readyState = 1;
        this.onopen?.();
      });
  }
  send(data: string) {
    const msg = JSON.parse(data);
    if (msg.id === undefined) return;
    const result = answer(this.server, msg.method);
    queueMicrotask(() =>
      this.onmessage?.({ data: JSON.stringify({ jsonrpc: '2.0', id: msg.id, result }) }),
    );
  }
  closed = false;
  close() {
    this.closed = true;
  }
  drop(code = 1006) {
    this.onclose?.({ code, reason: '' });
  }
}

function answer(server: FakeServer, method: string): unknown {
  if (method === 'hello') return { hostname: server.hostname, server_id: server.serverId };
  if (method === 'subscribe') return null;
  if (method === 'task.list') return server.tasks;
  if (method === 'pr.list') return { prs: [], errors: [] };
  return [];
}

let homeCalls: { method: string; params: unknown }[];

const homeTransport: Transport = {
  call: async <T>(method: string, params?: unknown) => {
    homeCalls.push({ method, params });
    if (method === 'machine.pair') return { url: 'http://m1:7420/#token=mt', server_id: 'M1' } as T;
    return answer(fakes['home'], method) as T;
  },
  attach: () => Promise.reject(new Error('unused')),
  detach: async () => {},
};

let fakes: Record<string, FakeServer>;
let sockets: Record<string, FakeSocket[]>;
let secrets: SecretStore & { data: Record<string, string> };
let storage: { data: Record<string, string> } & Pick<Storage, 'getItem' | 'setItem'>;

const flush = async () => {
  for (let i = 0; i < 30; i++) await Promise.resolve();
};

function fake(url: string, serverId: string, opens = true, tasks: unknown[] = []) {
  fakes[url] = { serverId, hostname: `${serverId}-host`, tasks, opens };
}

function start(catalog: ServerEntry[], tokens: Record<string, string> = {}) {
  storage.data['asterism.servers'] = JSON.stringify(catalog);
  Object.assign(secrets.data, tokens);
  startServers({
    secrets,
    storage,
    home: homeTransport,
    createSocket: (url) => {
      const s = new FakeSocket(fakes[url]);
      (sockets[url] ??= []).push(s);
      return s;
    },
  });
}

const entry = (id: string, url = `ws://${id}/ws`): ServerEntry => ({ id, name: id, url });
const lastSocket = (url: string) => sockets[url][sockets[url].length - 1];
const taskKeys = () => state.tasks.map((t) => `${t.server}/${t.id}`);
const catalog = () => JSON.parse(storage.data['asterism.servers'] ?? '[]') as ServerEntry[];

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.stubGlobal('document', Object.assign(new EventTarget(), { visibilityState: 'visible' }));
  vi.stubGlobal('window', new EventTarget());
  fakes = {};
  sockets = {};
  homeCalls = [];
  const secretData: Record<string, string> = {};
  secrets = {
    data: secretData,
    get: async (id) => secretData[id] ?? null,
    set: async (id, token) => void (secretData[id] = token),
    delete: async (id) => void delete secretData[id],
  };
  const data: Record<string, string> = {};
  storage = { data, getItem: (k) => data[k] ?? null, setItem: (k, v) => void (data[k] = v) };
  fake('home', 'home', true, [{ id: 1, project_id: 1, archived: false }]);
  state.tasks = [];
  state.sessions = [];
  state.projects = [];
  state.machines = [];
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('servers', () => {
  it('home refresh does not wait for remote servers', async () => {
    fake('ws://r1/ws', 'r1', false);
    start([entry('r1')], { r1: 't1' });
    await refresh();
    expect(taskKeys()).toEqual(['home/1']);
    expect(servers.r1.status.state).toBe('connecting');
  });

  it('offline server keeps last known tasks', async () => {
    fake('ws://r1/ws', 'r1', true, [{ id: 7, project_id: 1, archived: false }]);
    start([entry('r1')], { r1: 't1' });
    await flush();
    expect(servers.r1.status.state).toBe('connected');
    expect(taskKeys()).toEqual(['r1/7']);
    lastSocket('ws://r1/ws').drop();
    expect(servers.r1.status.state).toBe('disconnected');
    expect(taskKeys()).toEqual(['r1/7']);
    await expect(apiFor('r1').tasks()).rejects.toMatchObject({ kind: 'disconnected' });
  });

  it('a remote task removal drops its layouts and a failed delete shows a toast', async () => {
    const removed: string[] = [];
    vi.stubGlobal('localStorage', { removeItem: (k: string) => removed.push(k) });
    fake('ws://r1/ws', 'r1');
    start([entry('r1')], { r1: 't1' });
    await flush();
    const notify = (method: string, params: unknown) =>
      lastSocket('ws://r1/ws').onmessage?.({
        data: JSON.stringify({ jsonrpc: '2.0', method, params }),
      });
    notify('task.removed', { task_id: 7 });
    expect(removed).toEqual([workspaceKey('r1/7'), floatKey('r1/7')]);
    state.toasts = [];
    notify('activity.changed', {
      id: 1,
      kind: 'delete_tasks',
      title: 'Deleted 1 task',
      finished_at: 5,
      steps: [{ label: 'worktree', status: 'failed', detail: 'boom' }],
    });
    expect(state.toasts.map((t) => t.message)).toEqual([
      'Deleted 1 task with problems — worktree: boom',
    ]);
  });

  it('re-pairing replaces the token of the same server', async () => {
    fake('ws://r2:7420/ws', 'S2');
    start([]);
    await pairServer('http://r2:7420/#token=first');
    const paired = await pairServer('http://r2:7420/#token=second');
    expect(paired).toEqual({ id: 'S2', name: 'S2-host', url: 'ws://r2:7420/ws' });
    expect(catalog()).toEqual([paired]);
    expect(secrets.data).toEqual({ S2: 'second' });
  });

  it('a protocol-2 server is identified by its socket url', async () => {
    fake('wss://old.example/ws', '');
    start([]);
    const paired = await pairServer('https://old.example/#token=t');
    expect(paired.id).toBe('wss://old.example/ws');
  });

  it('an unreachable pairing target is not retried', async () => {
    fake('ws://gone/ws', 'G', false);
    start([]);
    const pairing = pairServer('http://gone/#token=t');
    const rejected = expect(pairing).rejects.toThrow('Cannot reach');
    lastSocket('ws://gone/ws').drop();
    await rejected;
    vi.advanceTimersByTime(60_000);
    expect(sockets['ws://gone/ws']).toHaveLength(1);
    expect(secrets.data).toEqual({});
    expect(catalog()).toEqual([]);
  });

  it('a silent pairing target times out and hangs up', async () => {
    fake('ws://hole/ws', 'H', false);
    start([]);
    const pairing = pairServer('http://hole/#token=t');
    const rejected = expect(pairing).rejects.toThrow('Cannot reach');
    vi.advanceTimersByTime(10_000);
    await rejected;
    vi.advanceTimersByTime(60_000);
    expect(sockets['ws://hole/ws']).toHaveLength(1);
    expect(lastSocket('ws://hole/ws').closed).toBe(true);
    expect(secrets.data).toEqual({});
    expect(catalog()).toEqual([]);
  });

  it('a rejected pairing token stores nothing', async () => {
    fake('ws://no/ws', 'N');
    fakes['ws://no/ws'].rejects = true;
    start([]);
    await expect(pairServer('http://no/#token=t')).rejects.toThrow('rejected');
    vi.advanceTimersByTime(60_000);
    expect(sockets['ws://no/ws']).toHaveLength(1);
    expect(secrets.data).toEqual({});
    expect(catalog()).toEqual([]);
  });

  it('revoked server is marked and its token dropped', async () => {
    fake('ws://r1/ws', 'r1');
    fake('ws://r2/ws', 'r2');
    start([entry('r1'), entry('r2')], { r1: 't1', r2: 't2' });
    await flush();
    lastSocket('ws://r1/ws').drop(4401);
    await flush();
    expect(servers.r1.status.state).toBe('revoked');
    expect(secrets.data).toEqual({ r2: 't2' });
    expect(servers.r2.status.state).toBe('connected');
  });

  it('removeServer drops its entities', async () => {
    fake('ws://r1/ws', 'r1', true, [{ id: 7, project_id: 1, archived: false }]);
    start([entry('r1')], { r1: 't1' });
    await refresh();
    await flush();
    expect(taskKeys()).toEqual(['home/1', 'r1/7']);
    await removeServer('r1');
    expect(taskKeys()).toEqual(['home/1']);
    expect(servers.r1).toBeUndefined();
    expect(catalog()).toEqual([]);
    expect(secrets.data).toEqual({});
    await expect(apiFor('r1').tasks()).rejects.toMatchObject({ kind: 'disconnected' });
  });
});

describe('servers without a home', () => {
  const startNative = (catalog: ServerEntry[], tokens: Record<string, string>) => {
    storage.data['asterism.servers'] = JSON.stringify(catalog);
    Object.assign(secrets.data, tokens);
    startServers({
      secrets,
      storage,
      createSocket: (url) => {
        const s = new FakeSocket(fakes[url]);
        (sockets[url] ??= []).push(s);
        return s;
      },
    });
  };

  it('connects every catalog entry and wakes each', async () => {
    fake('ws://a/ws', 'a', true, [{ id: 1, project_id: 1, archived: false }]);
    fake('ws://b/ws', 'b');
    startNative([entry('a'), entry('b')], { a: 'ta', b: 'tb' });
    await flush();
    expect(servers.a.status.state).toBe('connected');
    expect(servers.b.status.state).toBe('connected');
    expect(taskKeys()).toEqual(['a/1']);
    expect(homeCalls).toEqual([]);
    const wakes = vi.spyOn(WsTransport.prototype, 'wake');
    wakeServers();
    expect(wakes).toHaveBeenCalledTimes(2);
  });

  it('pairing a catalogued id replaces the entry and token', async () => {
    fake('ws://a/ws', 'a');
    fake('ws://a2:7420/ws', 'a');
    startNative([entry('a')], { a: 'old' });
    await flush();
    await pairServer('http://a2:7420/#token=new');
    expect(catalog().map((e) => e.id)).toEqual(['a']);
    expect(catalog()[0].url).toBe('ws://a2:7420/ws');
    expect(secrets.data).toEqual({ a: 'new' });
  });
});

describe('managed servers', () => {
  const machine = (state: MachineState): Machine => ({
    id: 5,
    server: 'home',
    name: 'vm',
    destination: 'vm',
    created_at: 0,
    status: {
      state,
      platform: null,
      error: null,
      update_available: false,
      protocol: null,
      server_id: 'M1',
      service: null,
    },
  });
  const calls = (method: string) => homeCalls.filter((c) => c.method === method);

  beforeEach(() => {
    setHomeStatus({
      state: 'connected',
      hello: { hostname: 'laptop', server_id: 'home' } as never,
    });
    fake('ws://m1:7420/ws', 'M1', true, [{ id: 3, project_id: 1, archived: false }]);
  });

  afterEach(async () => {
    await syncManaged('home', []);
    if (servers.M1) await removeServer('M1');
  });

  it('a failed probe retries with the same URL', async () => {
    fake('ws://m1:7420/ws', 'M1', false);
    start([]);
    state.toasts = [];
    for (let i = 0; i < 2; i++) {
      const run = syncManaged('home', [machine('ready')]);
      await vi.advanceTimersByTimeAsync(10_000);
      await run;
    }
    expect(calls('machine.pair')).toHaveLength(1);
    expect(sockets['ws://m1:7420/ws']).toHaveLength(2);
    expect(managedFailures.M1).toEqual({ name: 'vm', error: 'Cannot reach ws://m1:7420/ws' });
    expect(state.toasts).toEqual([]);
    expect(catalog()).toEqual([]);
  });

  it('syncManaged keeps hand-paired servers', async () => {
    fake('ws://r1/ws', 'r1');
    start([entry('r1')], { r1: 't1' });
    await syncManaged('home', []);
    expect(servers.r1).toBeDefined();
    expect(catalog()).toEqual([entry('r1')]);
    await removeServer('r1');
  });

  it('syncManaged pairs a ready machine once', async () => {
    start([]);
    await syncManaged('home', [machine('ready')]);
    await syncManaged('home', [machine('ready')]);
    expect(calls('machine.pair')).toEqual([
      { method: 'machine.pair', params: { machine_id: 5, name: 'laptop' } },
    ]);
    expect(catalog()).toEqual([
      {
        id: 'M1',
        name: 'M1-host',
        url: 'ws://m1:7420/ws',
        managedBy: { server: 'home', machine: 5 },
      },
    ]);
  });

  it('syncManaged skips machines that are not ready', async () => {
    start([]);
    await syncManaged('home', [machine('hibernated')]);
    await syncManaged('home', [machine('connecting')]);
    expect(calls('machine.pair')).toEqual([]);
    expect(catalog()).toEqual([]);
  });

  it('machine.removed drops the managed catalog entry', async () => {
    start([]);
    state.machines = [machine('ready')];
    await syncManaged('home', state.machines);
    await flush();
    expect(taskKeys()).toEqual(['M1/3']);
    applyEvent(state, 'home', { method: 'machine.removed', params: { machine_id: 5 } } as never);
    await syncManaged('home', state.machines);
    expect(servers.M1).toBeUndefined();
    expect(catalog()).toEqual([]);
    expect(secrets.data).toEqual({});
    expect(taskKeys()).toEqual([]);
  });

  it('wakeManaged asks the managing server', async () => {
    start([{ ...entry('M1', 'ws://m1:7420/ws'), managedBy: { server: 'home', machine: 5 } }], {
      M1: 't',
    });
    await wakeManaged('M1');
    expect(calls('machine.wake')).toEqual([{ method: 'machine.wake', params: { machine_id: 5 } }]);
  });
});

describe('serverStatusLabel', () => {
  const entry = { id: 's', name: 'n', url: 'ws://x/ws' };
  const hello = { hostname: 'h' } as never;
  const label = (status: Parameters<typeof serverStatusLabel>[0]['status']) =>
    serverStatusLabel({ entry, status });

  it('labels every state', () => {
    expect(label({ state: 'connected', hello })).toBe('Connected');
    expect(
      label({ state: 'update_available', hello, bundled_version: '2', bundled_build: 'b' }),
    ).toBe('Connected');
    expect(label({ state: 'connecting' })).toBe('Connecting…');
    expect(label({ state: 'disconnected', reason: 'timeout' })).toBe('Offline: timeout');
    expect(label({ state: 'incompatible', message: 'too old' })).toBe('too old');
    expect(label({ state: 'revoked' })).toBe('Pairing revoked, pair again');
  });
});

describe('serverList', () => {
  it('keeps home first after a home status update', () => {
    setHomeStatus({ state: 'connecting' });
    servers.zeta = {
      entry: { id: 'zeta', name: 'zeta', url: 'ws://z/ws' },
      status: { state: 'connecting' },
    };
    servers.alpha = {
      entry: { id: 'alpha', name: 'alpha', url: 'ws://a/ws' },
      status: { state: 'connecting' },
    };
    setHomeStatus({ state: 'disconnected', reason: 'x' });
    expect(serverList().map((c) => c.entry.id)).toEqual([homeServer(), 'alpha', 'zeta']);
    delete servers.zeta;
    delete servers.alpha;
  });
});
