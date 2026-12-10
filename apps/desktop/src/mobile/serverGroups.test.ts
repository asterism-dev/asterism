import { describe, expect, it } from 'vitest';
import type { ProjectGroup } from '../projects';
import type { ServerConn } from '../servers';
import { serverSections } from './serverGroups';

const conn = (id: string, state: 'connected' | 'disconnected' = 'connected'): ServerConn => ({
  entry: { id, name: id, url: `ws://${id}/ws` },
  status: (state === 'connected' ? { state } : { state, reason: 'down' }) as ServerConn['status'],
});
const group = (server: string, id: number) =>
  ({ project: { id, server }, tasks: [] }) as unknown as ProjectGroup;

describe('serverSections', () => {
  it('splits groups per server in catalog order', () => {
    const sections = serverSections([conn('home'), conn('r1')], {
      active: [group('r1', 2), group('home', 1)],
    });
    expect(sections.map((s) => [s.server.entry.id, s.active.map((g) => g.project.id)])).toEqual([
      ['home', [1]],
      ['r1', [2]],
    ]);
  });

  it('keeps the section of an offline server that still has projects', () => {
    const sections = serverSections([conn('home'), conn('r1', 'disconnected')], {
      active: [group('r1', 2)],
    });
    expect(sections.map((s) => s.server.entry.id)).toEqual(['home', 'r1']);
    expect(sections[1].active).toHaveLength(1);
  });

  it('yields one section for one server', () => {
    const sections = serverSections([conn('home')], { active: [group('home', 1)] });
    expect(sections).toHaveLength(1);
  });
});
