import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({ tasks: [] as unknown[], projects: [] as unknown[] }));
vi.mock('./api', () => {
  const fake = {
    projects: async () => mocks.projects,
    workspaces: async () => [
      { id: 1, name: 'a', label: 'A', position: 1, repos: '', worktrees: '', color: '' },
      { id: 2, name: 'b', label: 'B', position: 2, repos: '', worktrees: '', color: '' },
    ],
    tasks: async () => mocks.tasks,
    sessions: async () => [],
    agents: async () => [],
    notifications: async () => [],
    activities: async () => [],
    machines: async () => {
      throw new Error('forbidden');
    },
    prList: async () => ({ prs: [], errors: [] }),
  };
  return { api: fake, apiFor: () => fake, errorMessage: String };
});

import { refresh, refreshServer, state } from './store';

describe('refresh', () => {
  beforeEach(() => {
    mocks.projects = [
      { id: 1, workspace_id: 1 },
      { id: 2, workspace_id: 2 },
    ];
    mocks.tasks = [
      { id: 10, project_id: 1 },
      { id: 20, project_id: 2 },
    ];
    state.activeWorkspace = 1;
    state.workspaceTasks = {};
  });

  it('drops a selected task from another workspace', async () => {
    state.selectedTask = '20';
    await refresh();
    expect(state.selectedTask).toBeNull();
  });

  it('keeps a selected task in the active workspace', async () => {
    state.selectedTask = '10';
    await refresh();
    expect(state.selectedTask).toBe('10');
  });

  it('keeps a selected scratch area', async () => {
    mocks.tasks = [...mocks.tasks, { id: 30, project_id: null }];
    state.selectedTask = '30';
    await refresh();
    expect(state.selectedTask).toBe('30');
  });

  it('reselects a remembered scratch area', async () => {
    mocks.tasks = [...mocks.tasks, { id: 30, project_id: null }];
    const stored = new Map([['asterism.workspaceTasks', JSON.stringify({ 1: '30' })]]);
    vi.stubGlobal('localStorage', { getItem: (k: string) => stored.get(k) ?? null });
    state.selectedTask = null;
    try {
      await refresh();
    } finally {
      vi.unstubAllGlobals();
    }
    expect(state.selectedTask).toBe('30');
  });

  it('refreshServer replaces only that server', async () => {
    state.tasks = [{ id: 10, project_id: 1, server: 'b' } as never];
    await refreshServer('home');
    expect(state.tasks.map((t) => [t.server, t.id])).toEqual([
      ['b', 10],
      ['home', 10],
      ['home', 20],
    ]);
  });
});

describe('remote refresh', () => {
  it('keeps the active workspace and selection', async () => {
    mocks.projects = [
      { id: 1, workspace_id: 1 },
      { id: 2, workspace_id: 2 },
    ];
    mocks.tasks = [
      { id: 10, project_id: 1 },
      { id: 20, project_id: 2 },
    ];
    await refresh();
    state.activeWorkspace = 2;
    state.selectedTask = '20';
    await refreshServer('b');
    expect(state.activeWorkspace).toBe(2);
    expect(state.selectedTask).toBe('20');
  });
});
