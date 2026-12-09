import { beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));

const { api } = await import('./api');

type Deferred = { resolve: (v?: unknown) => void; reject: (e: unknown) => void };
let pending: Deferred[];
const tick = () => new Promise((r) => setTimeout(r, 0));
const names = () => invoke.mock.calls.map((c) => c[0]);

beforeEach(() => {
  pending = [];
  invoke.mockReset();
  invoke.mockImplementation(
    () => new Promise((resolve, reject) => pending.push({ resolve, reject })),
  );
});

describe('attach/detach ordering', () => {
  it('sends operations for one session in call order', async () => {
    const a = api.attach(1, () => {});
    const d = api.detach(1);
    const b = api.attach(1, () => {});
    await tick();
    expect(names()).toEqual(['session_attach']);
    pending[0].resolve({});
    await tick();
    expect(names()).toEqual(['session_attach', 'session_detach']);
    pending[1].resolve();
    await tick();
    expect(names()).toEqual(['session_attach', 'session_detach', 'session_attach']);
    pending[2].resolve({});
    await Promise.all([a, d, b]);
  });

  it('does not block on a rejected operation', async () => {
    const a = api.attach(2, () => {});
    const d = api.detach(2);
    await tick();
    pending[0].reject({ kind: 'not_found', message: 'gone' });
    await expect(a).rejects.toThrow('gone');
    await tick();
    expect(names()).toEqual(['session_attach', 'session_detach']);
    pending[1].resolve();
    await d;
  });
});

describe('send ordering', () => {
  const texts = () =>
    invoke.mock.calls.map((c) => (c[1] as { params: { text: string } }).params.text);

  it('keeps one send in flight and coalesces text typed meanwhile', async () => {
    const a = api.send(3, 'a');
    const b = api.send(3, 'b');
    const c = api.send(3, 'c');
    await tick();
    expect(texts()).toEqual(['a']);
    pending[0].reject({ kind: 'internal', message: 'boom' });
    await tick();
    expect(texts()).toEqual(['a', 'bc']);
    const d = api.send(3, 'd');
    pending[1].resolve(null);
    await tick();
    expect(texts()).toEqual(['a', 'bc', 'd']);
    pending[2].resolve(null);
    await Promise.all([a, b, c, d]);
    api.send(3, 'e');
    await tick();
    expect(texts()).toEqual(['a', 'bc', 'd', 'e']);
    pending[3].resolve(null);
  });
});

describe('integration and custom agent calls', () => {
  const lastCall = () => invoke.mock.calls[0][1] as { method: string; params: unknown };

  it('calls integration.set_settings', async () => {
    const done = api.setIntegrationSettings('linear', { api_key: 'k', team: null });
    expect(invoke.mock.calls[0][0]).toBe('node_call');
    expect(lastCall()).toEqual({
      method: 'integration.set_settings',
      params: { name: 'linear', values: { api_key: 'k', team: null } },
    });
    pending[0].resolve(null);
    await done;
  });

  it('calls custom_agent.set with the agent', async () => {
    const agent = {
      binary: 'opencode',
      start: [],
      prompt: [],
      resume: [],
      waiting_patterns: [],
      reserved_args: [],
    };
    const done = api.setCustomAgent('opencode', agent);
    expect(lastCall()).toEqual({
      method: 'custom_agent.set',
      params: { id: 'opencode', agent, replace: false },
    });
    pending[0].resolve(null);
    await done;
  });
});

describe('transport', () => {
  it('routes calls and attaches through the configured transport', async () => {
    const { setTransport } = await import('./api');
    const calls: string[] = [];
    const outputs: ((d: string) => void)[] = [];
    setTransport({
      call: async <T>(method: string) => {
        calls.push(method);
        return [] as T;
      },
      attach: async (_id, onOutput) => {
        outputs.push(onOutput);
        return { snapshot: '', rows: 1, cols: 1 };
      },
      detach: async () => {},
    });
    await api.projects();
    const seen: string[] = [];
    await api.attach(9, (d) => seen.push(d));
    outputs[0]('aGk=');
    expect(calls).toEqual(['project.list']);
    expect(seen).toEqual(['aGk=']);
    expect(invoke).not.toHaveBeenCalled();
  });
});

describe('servers', () => {
  it('routes by server and rejects an unknown one as disconnected', async () => {
    const { apiFor, createApi, registerServer, unregisterServer, RpcError } = await import('./api');
    const calls: string[] = [];
    registerServer(
      'b',
      createApi({
        call: async <T>(method: string) => (calls.push(method), [] as T),
        attach: async () => ({ snapshot: '', rows: 1, cols: 1 }),
        detach: async () => {},
      }),
    );
    await apiFor('b').tasks();
    expect(calls).toEqual(['task.list']);
    unregisterServer('b');
    const failed = await apiFor('b')
      .tasks()
      .catch((e: unknown) => e);
    expect(failed).toBeInstanceOf(RpcError);
    expect((failed as InstanceType<typeof RpcError>).kind).toBe('disconnected');
  });
});
