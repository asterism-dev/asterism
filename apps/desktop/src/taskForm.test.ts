import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createApi, registerServer, setTransport, type Transport } from './api';
import type { SocketLike } from './mobile/wsTransport';
import { removeServer, servers, startServers } from './servers';
import {
  createRequest,
  createTaskOn,
  provisionAndCreate,
  filterBranches,
  defaultBranch,
  finalSlug,
  issueStateClass,
  liveSlug,
  prDisabledReason,
  randomSlug,
  randomSuffix,
  type TaskForm,
} from './taskForm';
import type { Machine, PrHit, Project } from './types';

const form = (over: Partial<TaskForm> = {}): TaskForm => ({
  projectId: 1,
  title: 'fix-login',
  placeholder: 'two-hairs-begin',
  prompt: ' do it ',
  agent: 'claude',
  mode: 'new',
  base: 'origin/main',
  branch: 'asterism/fix-login-x8d4t',
  checkout: '',
  push: true,
  issue: null,
  onConflict: null,
  ...over,
});
const pr = (over: Partial<PrHit> = {}): PrHit => ({
  number: 1,
  title: 'T',
  url: 'u',
  author: 'a',
  head_branch: 'feature/x',
  draft: false,
  from_fork: false,
  ...over,
});

describe('taskForm', () => {
  it('slugifies while typing and keeps one trailing dash until submit', () => {
    expect(liveSlug('Fix Login ')).toBe('fix-login-');
    expect(liveSlug('  --Fix__the  LOGIN!!')).toBe('fix-the-login-');
    expect(finalSlug('Fix Login ')).toBe('fix-login');
    expect(finalSlug('!!!')).toBe('');
    expect(finalSlug('Ärger')).toBe('rger');
  });

  it('builds random names from the injected generator', () => {
    expect(randomSlug(() => 0)).toMatch(/^[a-z]+-[a-z]+-[a-z]+$/);
    expect(randomSuffix(() => 0)).toBe('aaaaa');
    expect(randomSuffix(() => 0.999)).toMatch(/^[a-z0-9]{5}$/);
  });

  it('derives the default branch name', () => {
    expect(defaultBranch('fix-login', 'x8d4t')).toBe('asterism/fix-login-x8d4t');
  });

  it('filters branches by a case-insensitive substring', () => {
    const list = ['main', 'origin/feature/TRA-12-login', 'origin/develop'];
    expect(filterBranches(list, '  ')).toEqual(list);
    expect(filterBranches(list, 'tra-12')).toEqual(['origin/feature/TRA-12-login']);
    expect(filterBranches(list, 'xyz')).toEqual([]);
  });

  it('explains why a PR cannot be picked', () => {
    expect(prDisabledReason(pr())).toBeNull();
    expect(prDisabledReason(pr({ from_fork: true }))).toBe('PR from a fork — not supported yet');
  });

  it('maps issue states to a colour class', () => {
    expect(issueStateClass('open')).toBe('open');
    expect(issueStateClass('In Progress')).toBe('progress');
    expect(issueStateClass('Done')).toBe('done');
    expect(issueStateClass('closed')).toBe('done');
    expect(issueStateClass('Canceled')).toBe('canceled');
  });

  it('creates a new branch with push', () => {
    expect(createRequest(form())).toEqual({
      project_id: 1,
      title: 'fix-login',
      prompt: 'do it',
      agent: 'claude',
      base: 'origin/main',
      issue: null,
      branch: 'asterism/fix-login-x8d4t',
      checkout: null,
      push: true,
      on_conflict: null,
    });
  });

  it('task.create payload never carries machine fields', () => {
    const req = createRequest(form());
    expect(req).not.toHaveProperty('machine_id');
    expect(req).not.toHaveProperty('provider_machine');
  });

  it('passes the conflict choice through', () => {
    expect(createRequest(form({ onConflict: 'suffix' })).on_conflict).toBe('suffix');
    expect(
      createRequest(form({ mode: 'checkout', checkout: 'x', onConflict: 'reuse' })).on_conflict,
    ).toBe('reuse');
  });

  it('checks out an existing branch without base, branch or push', () => {
    expect(createRequest(form({ mode: 'checkout', checkout: 'feature/x' }))).toMatchObject({
      base: null,
      branch: null,
      checkout: 'feature/x',
      push: false,
    });
  });

  it('falls back to the placeholder title and drops the prompt without an agent', () => {
    expect(createRequest(form({ title: '!!!', agent: '' }))).toMatchObject({
      title: 'two-hairs-begin',
      agent: null,
      prompt: null,
    });
  });
});

describe('createTaskOn', () => {
  const calls: [string, Record<string, unknown>][] = [];
  const replies: Record<string, unknown> = {
    'project.ensure': { id: 42, name: 'r', workspace_id: 3 },
    'task.create': { task: { id: 7 }, session: null, warning: null },
  };
  const transport: Transport = {
    call: async <T>(method: string, params: Record<string, unknown>) => {
      calls.push([method, params]);
      return replies[method] as T;
    },
    attach: () => Promise.reject(new Error('unused')),
    detach: () => Promise.reject(new Error('unused')),
  };
  registerServer('b', createApi(transport));
  const req = createRequest(form({ projectId: 1 }));

  it('ensures the project on a remote server', async () => {
    calls.length = 0;
    const created = await createTaskOn('b', 'git@github.com:o/r.git', [], req);
    expect(calls.map(([m]) => m)).toEqual(['project.ensure', 'task.create']);
    expect(calls[0][1]).toEqual({ url: 'git@github.com:o/r.git' });
    expect(calls[1][1].project_id).toBe(42);
    expect(created.server).toBe('b');
    expect(created.result.task.id).toBe(7);
  });

  it('reuses the project a server has under another spelling of the origin', async () => {
    calls.length = 0;
    const projects = [
      { server: 'home', id: 1, origin_url: 'git@github.com:o/r.git' },
      { server: 'b', id: 9, origin_url: 'https://github.com/o/r' },
    ] as Project[];
    await createTaskOn('b', 'git@github.com:o/r.git', projects, req);
    expect(calls.map(([m]) => m)).toEqual(['task.create']);
    expect(calls[0][1].project_id).toBe(9);
  });

  it('refuses a remote without origin', async () => {
    calls.length = 0;
    await expect(createTaskOn('b', null, [], req)).rejects.toThrow('has no origin remote');
    expect(calls).toEqual([]);
  });
});

describe('provisionAndCreate', () => {
  let log: string[];
  let createFails: boolean;
  let provisionParams: unknown;
  const vm: Machine = {
    id: 5,
    server: 'home',
    name: 'vm',
    destination: 'dev@vm',
    created_at: 0,
    status: {
      state: 'ready',
      platform: 'linux',
      error: null,
      update_available: false,
      server_id: 'N1',
    },
    provider: { provider: 'obs', ref: 'r1', owned: true, delete_with_tasks: true },
  } as Machine;
  const home: Transport = {
    call: async <T>(method: string, params?: unknown) => {
      log.push(`home:${method}`);
      if (method === 'machine.provision') {
        provisionParams = params;
        return vm as T;
      }
      if (method === 'machine.pair')
        return { url: 'http://n1:7420/#token=t', server_id: 'N1' } as T;
      return null as T;
    },
    attach: () => Promise.reject(new Error('unused')),
    detach: async () => {},
  };
  class NewServerSocket implements SocketLike {
    readyState = 0;
    onopen: (() => void) | null = null;
    onmessage: ((ev: { data: unknown }) => void) | null = null;
    onclose: ((ev: { code: number; reason: string }) => void) | null = null;
    constructor() {
      queueMicrotask(() => {
        this.readyState = 1;
        this.onopen?.();
      });
    }
    send(data: string) {
      const { id, method } = JSON.parse(data);
      if (id === undefined) return;
      log.push(`N1:${method}`);
      const reply =
        method === 'task.create' && createFails
          ? { error: { code: -32000, message: 'boom', data: { kind: 'internal' } } }
          : { result: answer(method) };
      queueMicrotask(() =>
        this.onmessage?.({ data: JSON.stringify({ jsonrpc: '2.0', id, ...reply }) }),
      );
    }
    close() {}
  }
  const answer = (method: string): unknown => {
    if (method === 'hello') return { hostname: 'n1', server_id: 'N1' };
    if (method === 'project.ensure') return { id: 42 };
    if (method === 'task.create') return { task: { id: 7 }, session: null, warning: null };
    if (method === 'subscribe') return null;
    if (method === 'pr.list') return { prs: [], errors: [] };
    return [];
  };
  const data: Record<string, string> = {};
  const choice = { kind: 'new' as const, name: 'vm', options: {}, delete_with_tasks: true };
  const req = createRequest(form({ projectId: 1 }));
  const steps = () => log.filter((l) => /machine\.(provision|pair|discard)|task\.create/.test(l));

  beforeEach(() => {
    vi.stubGlobal('document', Object.assign(new EventTarget(), { visibilityState: 'visible' }));
    vi.stubGlobal('window', new EventTarget());
    log = [];
    createFails = false;
    startServers({
      secrets: {
        get: async (id) => data[id] ?? null,
        set: async (id, t) => void (data[id] = t),
        delete: async (id) => void delete data[id],
      },
      storage: { getItem: () => null, setItem: () => {} },
      home,
      createSocket: () => new NewServerSocket(),
    });
  });

  afterEach(async () => {
    if (servers.N1) await removeServer('N1');
    setTransport(home);
    vi.unstubAllGlobals();
  });

  it('provisionAndCreate provisions, pairs and creates on the new server', async () => {
    const created = await provisionAndCreate(
      'home',
      'obs',
      choice,
      'git@github.com:o/r.git',
      req,
      [],
    );
    expect(steps()).toEqual(['home:machine.provision', 'home:machine.pair', 'N1:task.create']);
    expect(created.server).toBe('N1');
    expect(created.result.task.id).toBe(7);
    expect(servers.N1.entry.managedBy).toEqual({ server: 'home', machine: 5 });
  });

  it('provisionAndCreate reports provisioning under the dialog activity token', async () => {
    await provisionAndCreate(
      'home',
      'obs',
      choice,
      'git@github.com:o/r.git',
      { ...req, activity_token: 'tok' },
      [],
    );
    expect(provisionParams).toMatchObject({ activity_token: 'tok' });
  });

  it('provisionAndCreate discards a VM whose task creation failed', async () => {
    createFails = true;
    await expect(
      provisionAndCreate('home', 'obs', choice, 'git@github.com:o/r.git', req, []),
    ).rejects.toThrow('boom');
    expect(steps()).toEqual([
      'home:machine.provision',
      'home:machine.pair',
      'N1:task.create',
      'home:machine.discard',
    ]);
    expect(servers.N1).toBeUndefined();
  });
});
