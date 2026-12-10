import { expect, it } from 'vitest';
import {
  forgetConfirmText,
  providerLabel,
  machineSummary,
  parseProviderValue,
  providerGroups,
  suggestVmName,
  vmOptionsDraft,
  vmOptionsPayload,
  machineStatusLine,
  updateConfirmText,
  vmAgentsUnknown,
} from './machines';
import type {
  AgentInfo,
  IntegrationInfo,
  Machine,
  MachineProviderInfo,
  SettingSpec,
  MachineSessionRef,
} from './types';

it.each([
  [
    { state: 'ready', platform: 'linux-x86_64', error: null, update_available: false },
    'Connected · linux-x86_64',
  ],
  [
    { state: 'ready', platform: 'linux-x86_64', error: null, update_available: true },
    'Connected · linux-x86_64 · update available',
  ],
  [{ state: 'connecting', platform: null, error: null, update_available: false }, 'Connecting…'],
  [
    {
      state: 'offline',
      platform: null,
      error: 'ssh: Could not resolve hostname vm02',
      update_available: false,
    },
    'Offline, retrying: ssh: Could not resolve hostname vm02',
  ],
  [
    {
      state: 'blocked',
      platform: null,
      error: 'Permission denied (publickey).',
      update_available: false,
    },
    'Needs attention: Permission denied (publickey).',
  ],
])('status line %#', (status, line) => {
  expect(
    machineStatusLine({ id: 1, name: 'vm', destination: 'vm', created_at: 0, status } as Machine),
  ).toBe(line);
});

const machine = (state: Machine['status']['state']) =>
  ({
    id: 7,
    name: 'vm02',
    destination: 'vm02',
    created_at: 0,
    status: { state, platform: null, error: null, update_available: false },
  }) as Machine;
const agent = (name: string, available = true) => ({ name, available }) as AgentInfo;
const withAgents = (agents?: AgentInfo[]) => {
  const m = machine('ready');
  return { ...m, status: { ...m.status, agents } } as Machine;
};

const ref = (title: string, kind: MachineSessionRef['kind']): MachineSessionRef => ({
  session_id: 1,
  task_id: 1,
  task_title: title,
  kind,
});

it('lists sessions that resume and end', () => {
  const text = updateConfirmText({
    resume: [ref('Fix bug', { type: 'agent', name: 'claude' })],
    end: [ref('Build', { type: 'command', argv: ['make', 'dev'] }), ref('Logs', { type: 'shell' })],
    exact: true,
  });
  expect(text).toBe(
    [
      'Update now? The machine restarts its daemon.',
      'Will resume:',
      '- Fix bug (claude)',
      'Will end:',
      '- Build (make dev)',
      '- Logs (shell)',
    ].join('\n'),
  );
});

it('lists only sessions that end', () => {
  const text = updateConfirmText({
    resume: [],
    end: [ref('Logs', { type: 'shell' })],
    exact: true,
  });
  expect(text).not.toContain('Will resume:');
  expect(text).toContain('Will end:\n- Logs (shell)');
});

it('says there are no running sessions', () => {
  expect(updateConfirmText({ resume: [], end: [], exact: true })).toContain('No running sessions.');
});

it('says sessions may end when the preview is not exact', () => {
  const text = updateConfirmText({
    resume: [],
    end: [ref('Logs', { type: 'shell' })],
    exact: false,
  });
  expect(text).toContain('These sessions may end:\n- Logs (shell)');
  expect(text).not.toContain('Will end:');
});

it('machineSummary shows the service and the server id', () => {
  const m = machine('ready');
  m.status.service = 'systemd';
  m.status.server_id = 'S1';
  expect(machineSummary(m)).toBe('systemd service · server S1');
  expect(machineSummary(machine('offline'))).toBe('');
});

it('forget names the machine', () => {
  expect(forgetConfirmText('box')).toBe('Forget box? Anything left on the machine is abandoned.');
});

it('shows a hibernated machine as such', () => {
  const m = {
    status: { state: 'hibernated', platform: 'linux', error: null, update_available: false },
  } as Machine;
  expect(machineStatusLine(m)).toBe('Hibernated');
});

it('groups provider VMs with a new entry and carries the error', () => {
  const infos: MachineProviderInfo[] = [
    {
      provider: 'obs',
      display_name: 'Observatory',
      vms: [
        { ref: 'a', name: 'api', state: 'running', destination: 'x' },
        { ref: 'b:c', name: 'db', state: 'hibernated', destination: 'y' },
      ],
      create_options: [],
      error: null,
      available: true,
    },
    {
      provider: 'bad',
      display_name: 'Bad',
      vms: [],
      create_options: [],
      error: 'no token',
      available: true,
    },
  ];
  const [obs, bad] = providerGroups(infos, []);
  expect(obs.label).toBe('Observatory');
  expect(obs.options).toEqual([
    { value: 'provider:obs:vm:a', label: 'api' },
    { value: 'provider:obs:vm:b:c', label: 'db (hibernated)' },
    { value: 'provider:obs:new', label: '+ New VM…' },
  ]);
  expect(bad.error).toBe('no token');
});

it('providerGroups lists only unmanaged VMs', () => {
  const infos = [
    {
      provider: 'obs',
      display_name: 'Observatory',
      vms: [
        { ref: 'a', name: 'api', state: 'running', destination: 'x' },
        { ref: 'b', name: 'db', state: 'running', destination: 'y' },
      ],
      create_options: [],
      error: null,
      available: true,
    },
  ] as MachineProviderInfo[];
  const managed = machine('ready');
  managed.provider = { provider: 'obs', ref: 'a', owned: false, delete_with_tasks: false };
  const otherProvider = machine('ready');
  otherProvider.provider = { provider: 'zzz', ref: 'b', owned: true, delete_with_tasks: false };
  expect(providerGroups(infos, [managed, otherProvider])[0].options.map((o) => o.value)).toEqual([
    'provider:obs:vm:b',
    'provider:obs:new',
  ]);
});

it('leaves unavailable providers out of the picker', () => {
  const infos = [
    {
      provider: 'obs',
      display_name: 'Observatory',
      vms: [],
      create_options: [],
      error: 'observatory CLI not found on PATH',
      available: false,
    },
    {
      provider: 'fake',
      display_name: 'Fake',
      vms: [],
      create_options: [],
      error: null,
      available: true,
    },
  ] as MachineProviderInfo[];
  expect(providerGroups(infos, []).map((g) => g.provider)).toEqual(['fake']);
});

it('parses provider picker values', () => {
  expect(parseProviderValue('provider:obs:new')).toEqual({ provider: 'obs', ref: null });
  expect(parseProviderValue('provider:obs:vm:b:c')).toEqual({ provider: 'obs', ref: 'b:c' });
  expect(parseProviderValue(3)).toBeNull();
  expect(parseProviderValue('provider:obs:error')).toBeNull();
});

it.each([
  ['Fix Login Bug!', [], 'fix-login-bug'],
  ['Fix Login Bug!', ['fix-login-bug'], 'fix-login-bug-2'],
  ['Fix Login Bug!', ['fix-login-bug', 'fix-login-bug-2'], 'fix-login-bug-3'],
  ['!!!', [], 'task'],
  ['a'.repeat(50), [], 'a'.repeat(40)],
])('suggests VM name for %s', (title, taken, expected) => {
  expect(suggestVmName(title, taken)).toBe(expected);
});

it('prefills VM options from defaults and drops empty ones from the payload', () => {
  const spec = (key: string, type: SettingSpec['type'], def: unknown) =>
    ({ key, title: key, type, required: false, description: null, default: def }) as SettingSpec;
  const draft = vmOptionsDraft([
    spec('image', 'string', 'ubuntu'),
    spec('cpus', 'number', 2),
    spec('ssd', 'bool', null),
    spec('note', 'string', null),
  ]);
  expect(draft.values).toEqual({ image: 'ubuntu', cpus: 2, ssd: false, note: '' });
  expect(vmOptionsPayload(draft)).toEqual({ image: 'ubuntu', cpus: 2, ssd: false });
});

it('labels providers by display name, falling back to the id', () => {
  const integrations = [
    { name: 'observatory', display_name: 'Observatory', capabilities: ['machine_provider:obs'] },
  ] as IntegrationInfo[];
  expect(providerLabel(integrations, 'obs')).toBe('Observatory');
  expect(providerLabel(integrations, 'zzz')).toBe('zzz');
});

it('vmAgentsUnknown is true for a provider choice or a hibernated machine', () => {
  expect(vmAgentsUnknown(null, true)).toBe(true);
  expect(vmAgentsUnknown(machine('hibernated'), false)).toBe(true);
  expect(vmAgentsUnknown(withAgents([agent('claude')]), false)).toBe(false);
  expect(vmAgentsUnknown(null, false)).toBe(false);
});
