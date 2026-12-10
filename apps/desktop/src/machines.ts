import type { SettingsDraft } from './settingsForm';
import type {
  IntegrationInfo,
  Machine,
  MachineProviderInfo,
  MachineSessionRef,
  MachineUpdatePreview,
  SessionKind,
  SettingSpec,
  SettingValue,
} from './types';

export function machineStatusLine(m: Machine): string {
  const { state, platform, error, update_available } = m.status;
  switch (state) {
    case 'ready':
      return ['Connected', platform, update_available && 'update available']
        .filter(Boolean)
        .join(' · ');
    case 'connecting':
      return 'Connecting…';
    case 'offline':
      return `Offline, retrying: ${error ?? 'unknown error'}`;
    case 'blocked':
      return `Needs attention: ${error ?? 'unknown error'}`;
    case 'hibernated':
      return 'Hibernated';
  }
}

export function canUpdateMachine(m: Machine): boolean {
  const { state, update_available, error } = m.status;
  return update_available || (state === 'blocked' && !!error?.includes('incompatible version'));
}

function sessionKindLabel(kind: SessionKind): string {
  switch (kind.type) {
    case 'agent':
      return kind.name;
    case 'shell':
      return 'shell';
    case 'command':
      return kind.argv.join(' ');
  }
}

const sessionLines = (refs: MachineSessionRef[]) =>
  refs.map((r) => `- ${r.task_title} (${sessionKindLabel(r.kind)})`);

export function updateConfirmText(p: MachineUpdatePreview): string {
  const lines = ['Update now? The machine restarts its daemon.'];
  if (!p.resume.length && !p.end.length) lines.push('No running sessions.');
  if (p.resume.length) lines.push('Will resume:', ...sessionLines(p.resume));
  if (p.end.length) {
    lines.push(p.exact ? 'Will end:' : 'These sessions may end:', ...sessionLines(p.end));
  }
  return lines.join('\n');
}

export function forgetConfirmText(name: string): string {
  return `Forget ${name}? Anything left on the machine is abandoned.`;
}

export function machineSummary(m: Machine): string {
  const { service, server_id } = m.status;
  return [service && `${service} service`, server_id && `server ${server_id}`]
    .filter(Boolean)
    .join(' · ');
}

/** `machines` are the managing server's; a VM one of them already runs on is left out. */
export function providerGroups(infos: MachineProviderInfo[], machines: Machine[]) {
  const managed = (provider: string, ref: string) =>
    machines.some((m) => m.provider?.provider === provider && m.provider.ref === ref);
  return infos
    .filter((info) => info.available)
    .map((info) => ({
      provider: info.provider,
      label: info.display_name,
      error: info.error,
      options: [
        ...info.vms
          .filter((vm) => !managed(info.provider, vm.ref))
          .map((vm) => ({
            value: `provider:${info.provider}:vm:${vm.ref}`,
            label: vm.state === 'hibernated' ? `${vm.name} (hibernated)` : vm.name,
          })),
        { value: `provider:${info.provider}:new`, label: '+ New VM…' },
      ],
    }));
}

export function parseProviderValue(
  value: string | number,
): { provider: string; ref: string | null } | null {
  if (typeof value !== 'string') return null;
  const m = /^provider:([^:]+):(?:new|vm:(.+))$/s.exec(value);
  return m ? { provider: m[1], ref: m[2] ?? null } : null;
}

export function suggestVmName(title: string, taken: string[]): string {
  const slug =
    title
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-+/, '')
      .slice(0, 40)
      .replace(/-+$/, '') || 'task';
  let name = slug;
  for (let n = 2; taken.includes(name); n++) name = `${slug}-${n}`;
  return name;
}

export function vmOptionsDraft(specs: SettingSpec[]): SettingsDraft {
  const values: Record<string, SettingValue> = {};
  for (const spec of specs) {
    const d = spec.default;
    values[spec.key] =
      typeof d === 'string' || typeof d === 'number' || typeof d === 'boolean'
        ? d
        : spec.type === 'bool'
          ? false
          : '';
  }
  return { values, secrets: {}, cleared: [] };
}

/** Empty fields are left out so the provider applies its own default. */
export function vmOptionsPayload(draft: SettingsDraft): Record<string, SettingValue> {
  return Object.fromEntries(Object.entries(draft.values).filter(([, v]) => v !== ''));
}

/** A VM still to be provisioned or a hibernated one reports no agents until it runs. */
export function vmAgentsUnknown(machine: Machine | null, providerChoice: boolean): boolean {
  return providerChoice || machine?.status.state === 'hibernated';
}

export function providerLabel(integrations: IntegrationInfo[], id: string): string {
  const tag = `machine_provider:${id}`;
  return integrations.find((i) => i.capabilities.includes(tag))?.display_name || id;
}
