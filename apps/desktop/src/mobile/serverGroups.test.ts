import { describe, expect, it } from 'vitest';
import type { ServerConn } from '../servers';
import { homeWorkspaces, state } from '../store';
import type { Project, Task, Workspace } from '../types';
import { serverSections } from './serverGroups';

const conn = (id: string, state: 'connected' | 'disconnected' = 'connected'): ServerConn => ({
  entry: { id, name: id, url: `ws://${id}/ws` },
  status: (state === 'connected' ? { state } : { state, reason: 'down' }) as ServerConn['status'],
});
const project = (server: string, id: number, origin: string | null = null, workspace = 1) =>
  ({
    id,
    server,
    name: `p${id}`,
    origin_url: origin,
    workspace_id: workspace,
    created_at: id,
  }) as unknown as Project;
const task = (server: string, id: number, projectId: number | null) =>
  ({
    id,
    server,
    project_id: projectId,
    title: `t${id}`,
    branch: `b${id}`,
    created_at: id,
    last_activity_at: id,
  }) as unknown as Task;
const workspace = (server: string, id: number) =>
  ({ id, server, name: `w${id}`, position: id }) as unknown as Workspace;

const sections = (
  conns: ServerConn[],
  projects: Project[],
  tasks: Task[],
  query = '',
  workspaces: Workspace[] = [workspace('home', 1)],
  active: number | null = 1,
) => serverSections(conns, projects, workspaces, active, tasks, query, 'added');
const shape = (s: ReturnType<typeof sections>) =>
  s.map((sec) => [
    sec.server.entry.id,
    sec.active.map((g) => [g.project.id, g.tasks.map((t) => t.id)]),
  ]);

describe('serverSections', () => {
  it('splits projects per server in catalog order', () => {
    const s = sections(
      [conn('home'), conn('r1')],
      [project('r1', 2), project('home', 1)],
      [task('r1', 20, 2), task('home', 10, 1)],
    );
    expect(shape(s)).toEqual([
      ['home', [[1, [10]]]],
      ['r1', [[2, [20]]]],
    ]);
  });

  it('keeps same-origin projects of two servers under their own server', () => {
    const origin = 'git@github.com:acme/api.git';
    const s = sections(
      [conn('a'), conn('b')],
      [project('a', 1, origin), project('b', 1, origin)],
      [task('a', 10, 1), task('b', 20, 1)],
      '',
      [],
      null,
    );
    expect(shape(s)).toEqual([
      ['a', [[1, [10]]]],
      ['b', [[1, [20]]]],
    ]);
    expect(s.map((sec) => sec.active[0].project.server)).toEqual(['a', 'b']);
  });

  it('shows remote-only projects when there is no home workspace', () => {
    const s = sections(
      [conn('r1')],
      [project('r1', 1, null, 7)],
      [task('r1', 10, 1)],
      '',
      [workspace('r1', 7)],
      null,
    );
    expect(shape(s)).toEqual([['r1', [[1, [10]]]]]);
    state.workspaces = [workspace('r1', 7)];
    expect(homeWorkspaces(state)).toEqual([]);
  });

  it('flags offline servers and keeps their header while searching', () => {
    const s = sections(
      [conn('home'), conn('r1'), conn('r2', 'disconnected')],
      [project('home', 1), project('r1', 2), project('r2', 3)],
      [task('home', 10, 1), task('r1', 20, 2), task('r2', 30, 3)],
      't10',
    );
    expect(s.map((sec) => [sec.server.entry.id, sec.online])).toEqual([
      ['home', true],
      ['r2', false],
    ]);
  });

  it('lists scratch tasks as terminals of their server, not under a project', () => {
    const s = sections(
      [conn('home'), conn('r1')],
      [project('home', 1)],
      [task('home', 10, 1), task('home', 11, null), task('r1', 21, null)],
    );
    expect(shape(s)).toEqual([
      ['home', [[1, [10]]]],
      ['r1', []],
    ]);
    expect(s.map((sec) => sec.terminals.map((t) => t.id))).toEqual([[11], [21]]);
  });

  it('filters terminals by the search query', () => {
    const s = sections([conn('home')], [], [task('home', 11, null), task('home', 12, null)], 't12');
    expect(s.map((sec) => sec.terminals.map((t) => t.id))).toEqual([[12]]);
  });
});
