import { describe, expect, it } from 'vitest';
import {
  filterTasks,
  groupProjects,
  normalizeOrigin,
  relativeTime,
  repoNameError,
  sortGroups,
  sidebarGroups,
  sortTasks,
  sourceOwnerRepo,
  targetPath,
  visibilityChoices,
  type SortMode,
} from './projects';
import type { ForgeStatus, Project, Task, Workspace } from './types';

const status: ForgeStatus = {
  available: true,
  authenticated: true,
  account: 'me',
  owners: ['acme'],
  error: null,
};

describe('project helpers', () => {
  it('validates repository names like the daemon', () => {
    expect(repoNameError('ok.name_1-x')).toBeNull();
    for (const bad of ['', '.', '..', '-x', 'a/b', 'a b', 'ä'])
      expect(repoNameError(bad)).not.toBeNull();
  });

  it('rejects sources with invalid characters early', () => {
    expect(sourceOwnerRepo('--upload-pack=evil:a/b')).toBeNull();
    expect(sourceOwnerRepo('-x:a/b')).toBeNull();
    expect(sourceOwnerRepo('git@host:a/b c')).toBeNull();
    expect(sourceOwnerRepo('https://github.com/acme/api/tr ee/main')).toBeNull();
  });

  it('reads owner and repo from shorthand and URLs', () => {
    expect(sourceOwnerRepo('acme/api')).toEqual({ owner: 'acme', repo: 'api' });
    expect(sourceOwnerRepo('git@github.com:acme/api.git')).toEqual({ owner: 'acme', repo: 'api' });
    expect(sourceOwnerRepo('https://gitlab.com/group/sub/tool/')).toEqual({
      owner: 'sub',
      repo: 'tool',
    });
    expect(sourceOwnerRepo('acme')).toBeNull();
    expect(sourceOwnerRepo('acme/..')).toBeNull();
  });

  it('takes first two segments for GitHub URLs', () => {
    expect(sourceOwnerRepo('https://github.com/acme/api/tree/main')).toEqual({
      owner: 'acme',
      repo: 'api',
    });
    expect(sourceOwnerRepo('ssh://git@github.com/acme/api.git')).toEqual({
      owner: 'acme',
      repo: 'api',
    });
  });

  it('previews target paths', () => {
    expect(targetPath('/h/repos', 'acme', 'api')).toBe('/h/repos/acme/api');
    expect(targetPath('/h/repos/', 'local', 'x')).toBe('/h/repos/local/x');
  });

  it('offers internal only for organizations (case-insensitive)', () => {
    expect(visibilityChoices('me', status)).toEqual(['private', 'public']);
    expect(visibilityChoices('acme', status)).toEqual(['private', 'public', 'internal']);
    expect(visibilityChoices('Acme', status)).toEqual(['private', 'public', 'internal']);
    expect(visibilityChoices('Me', status)).toEqual(['private', 'public']);
  });

  it('handles null login in visibility choices', () => {
    const noLogin: ForgeStatus = {
      available: true,
      authenticated: false,
      account: null,
      owners: ['acme'],
      error: null,
    };
    expect(visibilityChoices('acme', noLogin)).toEqual(['private', 'public', 'internal']);
    expect(visibilityChoices('other', noLogin)).toEqual(['private', 'public']);
  });
});

const proj = (id: number, name: string, created_at: number): Project => ({
  id,
  name,
  path: `/p/${id}`,
  created_at,
  default_base: null,
  workspace_id: 1,
  origin_url: null,
  server: 'home',
});
const solo = (p: Project) => ({ key: `${p.id}`, home: p, members: [p] });
const tsk = (
  id: number,
  project_id: number,
  title: string,
  created_at: number,
  last_activity_at: number,
): Task => ({
  id,
  project_id,
  title,
  slug: `${id}`,
  branch: `b${id}`,
  base_branch: 'main',
  worktree_path: `/wt/${id}`,
  prompt: null,
  issue: null,
  archived: false,
  created_at,
  last_activity_at,
  server: 'home',
});

describe('sorting', () => {
  const tasks = [
    tsk(1, 1, 'beta', 100, 500),
    tsk(2, 1, 'Alpha', 200, 300),
    tsk(3, 2, 'task 10', 300, 400),
    tsk(4, 2, 'task 9', 300, 100),
  ];
  const projects = [proj(1, 'zeta', 10), proj(2, 'Api', 20), proj(3, 'empty', 30)];
  const ids = (items: { id: number }[]) => items.map((i) => i.id);

  it('sorts tasks by name, activity or newest first', () => {
    expect(ids(sortTasks(tasks, 'alphabetical'))).toEqual([2, 1, 4, 3]);
    expect(ids(sortTasks(tasks, 'activity'))).toEqual([1, 3, 2, 4]);
    expect(ids(sortTasks(tasks, 'added'))).toEqual([4, 3, 2, 1]);
  });

  it('sorts projects by their most active task, falling back to creation', () => {
    const sorted = (mode: SortMode) =>
      sortGroups(projects.map(solo), tasks, mode).map((g) => g.home!.id);
    expect(sorted('alphabetical')).toEqual([2, 3, 1]);
    expect(sorted('activity')).toEqual([1, 2, 3]);
    expect(sorted('added')).toEqual([3, 2, 1]);
  });
});

describe('filterTasks', () => {
  const tasks = [
    tsk(1, 1, 'Fix login', 0, 0),
    { ...tsk(2, 1, 'Docs', 0, 0), branch: 'asterism/LOGIN-copy' },
    tsk(3, 2, 'Other', 0, 0),
  ];
  const ids = (items: Task[] | null) => items?.map((t) => t.id) ?? null;

  it('keeps all tasks without a query or when the project name matches', () => {
    expect(ids(filterTasks(solo(proj(1, 'web', 0)), tasks, ' '))).toEqual([1, 2]);
    expect(ids(filterTasks(solo(proj(1, 'Website', 0)), tasks, 'site'))).toEqual([1, 2]);
  });

  it('matches task titles and branches case-insensitively and hides projects without hits', () => {
    expect(ids(filterTasks(solo(proj(1, 'web', 0)), tasks, 'Login'))).toEqual([1, 2]);
    expect(ids(filterTasks(solo(proj(1, 'web', 0)), tasks, 'docs'))).toEqual([2]);
    expect(filterTasks(solo(proj(2, 'api', 0)), tasks, 'login')).toBeNull();
  });
});

describe('relativeTime', () => {
  it('uses the largest whole unit', () => {
    expect(relativeTime(1000, 1030)).toBe('now');
    expect(relativeTime(1000, 1000 + 5 * 60)).toBe('5m');
    expect(relativeTime(1000, 1000 + 2 * 3600 + 59)).toBe('2h');
    expect(relativeTime(1000, 1000 + 3 * 86400)).toBe('3d');
    expect(relativeTime(1000, 1000 + 15 * 86400)).toBe('2w');
    expect(relativeTime(1000, 1000 + 400 * 86400)).toBe('1y');
    expect(relativeTime(2000, 1000)).toBe('now');
  });
});

describe('workspace grouping', () => {
  const inWs = (id: number, name: string, workspace_id: number): Project => ({
    ...proj(id, name, id),
    workspace_id,
  });
  const projects = [inWs(1, 'p1name', 1), inWs(2, 'p2name', 1), inWs(3, 'p3name', 2)];
  const tasks = [tsk(1, 1, 'a', 1, 1), tsk(2, 3, 'b', 1, 1)];

  const rows = (ws: number) => sidebarGroups(projects, [], ws);

  it('limits projects to a workspace', () => {
    expect(rows(2).map((g) => g.home?.id)).toEqual([3]);
  });

  it('splits a workspace into active and idle projects', () => {
    const g = groupProjects(rows(1), tasks, '', 'added');
    expect(g.active.map((x) => x.project.id)).toEqual([1]);
    expect(g.idle.map((x) => x.project.id)).toEqual([2]);
  });

  it('search finds idle projects of the workspace only', () => {
    const g = groupProjects(rows(1), tasks, 'p2name', 'added');
    expect(g.active.map((x) => x.project.id)).toEqual([2]);
    expect(g.idle).toEqual([]);
    expect(groupProjects(rows(1), tasks, 'p3name', 'added').active).toEqual([]);
  });
});

describe('normalizeOrigin', () => {
  it('normalizeOrigin treats ssh and https as one repo', () => {
    for (const url of [
      'git@github.com:o/r.git',
      'https://github.com/o/r',
      'https://github.com/o/r.git/',
      'ssh://git@github.com/o/r',
    ])
      expect(normalizeOrigin(url)).toBe('github.com/o/r');
  });

  it('lowercases the host only and keeps the port', () => {
    expect(normalizeOrigin('https://GitHub.com/Org/Repo')).toBe('github.com/Org/Repo');
    expect(normalizeOrigin('ssh://git@host:2222/o/r.git')).toBe('host:2222/o/r');
  });

  it('null stays null', () => {
    expect(normalizeOrigin(null)).toBeNull();
  });
});

describe('sidebarGroups', () => {
  const ws = (id: number, name: string, server = 'home', position = id): Workspace => ({
    id,
    server,
    name,
    label: name,
    position,
    repos: '',
    worktrees: '',
    color: '',
  });
  const at = (p: Project, over: Partial<Project>): Project => ({ ...p, ...over });
  const workspaces = [ws(1, 'main'), ws(2, 'infra'), ws(1, 'infra', 'b'), ws(2, 'other', 'b')];

  it('sidebarGroups merges remote projects by origin', () => {
    const home = at(proj(1, 'asterism', 0), { origin_url: 'git@github.com:o/asterism.git' });
    const remote = at(proj(1, 'asterism', 0), {
      server: 'b',
      workspace_id: 2,
      origin_url: 'https://github.com/o/asterism',
    });
    const groups = sidebarGroups([remote, home], workspaces, 1);
    expect(groups).toEqual([{ key: 'github.com/o/asterism', home, members: [home, remote] }]);
  });

  it('sidebarGroups places remote-only projects by workspace name', () => {
    const infra = at(proj(5, 'tools', 0), { server: 'b', workspace_id: 1 });
    const other = at(proj(6, 'misc', 0), { server: 'b', workspace_id: 2 });
    const keys = (active: number) =>
      sidebarGroups([infra, other], workspaces, active).map((g) => g.key);
    expect(keys(2)).toEqual(['b/5']);
    expect(keys(1)).toEqual(['b/6']);
  });

  it('keeps home projects with one origin apart', () => {
    const a = at(proj(1, 'r', 0), { origin_url: 'https://github.com/o/r' });
    const copy = at(proj(2, 'r', 0), { origin_url: 'https://github.com/o/r' });
    expect(sidebarGroups([a, copy], workspaces, 1).map((g) => g.members)).toEqual([[a], [copy]]);
  });
});
