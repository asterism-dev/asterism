import { describe, expect, it } from 'vitest';
import {
  activeTab,
  aggregate,
  applyEvent,
  applyPrList,
  historyNotifications,
  initialState,
  nextWaiting,
  notificationBadgeCount,
  notificationTarget,
  selectSession,
  switchWorkspace,
  taskSessions,
  taskStatus,
  waitingNotifications,
  waitingSessions,
  findTask,
} from './store';
import { entityKey } from './serverKey';
import type {
  NotificationEntry,
  Project,
  PullRequest,
  Session,
  SessionStatus,
  Task,
} from './types';

const task = (id: number, projectId = 1): Task => ({
  id,
  project_id: projectId,
  title: `t${id}`,
  slug: `${id}`,
  branch: `asterism/${id}`,
  base_branch: 'main',
  worktree_path: `/wt/${id}`,
  prompt: null,
  issue: null,
  archived: false,
  created_at: 0,
  last_activity_at: 0,
  server: 'home',
});
const session = (id: number, taskId: number, status: SessionStatus = 'working'): Session => ({
  id,
  task_id: taskId,
  kind: { type: 'shell' },
  status,
  server: 'home',
});

describe('aggregate', () => {
  it('ranks waiting over working over idle over exited', () => {
    expect(aggregate([])).toBeNull();
    expect(aggregate(['idle', 'working'])).toBe('working');
    expect(aggregate(['exited', 'waiting_input', 'idle'])).toBe('waiting_input');
    expect(aggregate(['exited'])).toBe('exited');
  });

  it('rolls statuses up to tasks', () => {
    const s = initialState();
    s.tasks = [task(1), task(2)];
    s.sessions = [
      session(10, 1, 'idle'),
      session(11, 2, 'waiting_input'),
      session(12, 2, 'working'),
    ];
    expect(taskStatus(s, '1')).toBe('idle');
    expect(taskStatus(s, '2')).toBe('waiting_input');
    expect(taskStatus(s, '99')).toBeNull();
  });
});

describe('applyEvent', () => {
  it('reports a session only when it starts waiting', () => {
    const s = initialState();
    s.tasks = [task(1)];
    s.sessions = [session(10, 1)];
    const event = {
      method: 'session.status_changed',
      params: { session_id: 10, status: 'waiting_input' },
    } as const;
    expect(applyEvent(s, 'home', event)?.id).toBe(10);
    expect(applyEvent(s, 'home', event)).toBeNull();
    expect(s.sessions[0].status).toBe('waiting_input');
  });

  it('applies the hibernated status', () => {
    const s = initialState();
    s.tasks = [task(1)];
    s.sessions = [session(10, 1)];
    applyEvent(s, 'home', {
      method: 'session.status_changed',
      params: { session_id: 10, status: 'hibernated' },
    });
    expect(s.sessions[0].status).toBe('hibernated');
  });

  it('upserts sessions, tasks and projects', () => {
    const s = initialState();
    applyEvent(s, 'home', { method: 'session.changed', params: session(10, 1) });
    applyEvent(s, 'home', { method: 'session.changed', params: session(10, 1, 'idle') });
    applyEvent(s, 'home', { method: 'task.changed', params: task(1) });
    applyEvent(s, 'home', {
      method: 'project.changed',
      params: {
        id: 1,
        name: 'repo',
        path: '/repo',
        created_at: 0,
        default_base: null,
        workspace_id: 1,
        origin_url: null,
      },
    });
    expect(s.sessions).toEqual([session(10, 1, 'idle')]);
    expect(s.tasks).toEqual([task(1)]);
    expect(s.projects).toHaveLength(1);
  });

  it('leaves the project page when its project is removed', () => {
    const s = initialState();
    s.projectPage = '3';
    applyEvent(s, 'home', { method: 'project.removed', params: { project_id: 4 } });
    expect(s.projectPage).toBe('3');
    applyEvent(s, 'home', { method: 'project.removed', params: { project_id: 3 } });
    expect(s.projectPage).toBeNull();
  });

  it('drops removed tasks and bumps the task version', () => {
    const s = initialState();
    s.tasks = [task(1)];
    s.sessions = [session(10, 1)];
    applyEvent(s, 'home', { method: 'task.removed', params: { task_id: 1 } });
    expect(s.tasks).toEqual([]);
    expect(s.sessions).toEqual([]);
    expect(s.tasksVersion).toBe(1);
  });

  it('drops archived tasks with their sessions and selection', () => {
    const s = initialState();
    s.tasks = [task(1), task(2)];
    s.sessions = [session(10, 1), session(11, 2)];
    s.selectedTask = '1';
    applyEvent(s, 'home', { method: 'task.changed', params: { ...task(1), archived: true } });
    expect(s.tasks.map((t) => t.id)).toEqual([2]);
    expect(s.sessions.map((x) => x.id)).toEqual([11]);
    expect(s.selectedTask).toBeNull();
  });

  it('removes a project and its tasks', () => {
    const s = initialState();
    s.projects = [
      {
        id: 1,
        name: 'a',
        path: '/a',
        created_at: 0,
        default_base: null,
        workspace_id: 1,
        origin_url: null,
        server: 'home',
      },
      {
        id: 2,
        name: 'b',
        path: '/b',
        created_at: 0,
        default_base: null,
        workspace_id: 1,
        origin_url: null,
        server: 'home',
      },
    ];
    s.tasks = [task(1, 1), task(2, 2)];
    applyEvent(s, 'home', { method: 'project.removed', params: { project_id: 1 } });
    expect(s.projects.map((p) => p.id)).toEqual([2]);
    expect(s.tasks.map((t) => t.id)).toEqual([2]);
  });
});

describe('tabs and waiting sessions', () => {
  it("lists a task's sessions by id", () => {
    const s = initialState();
    s.sessions = [session(1, 7), session(2, 7), session(3, 7), session(4, 8)];
    expect(taskSessions(s, '7').map((x) => x.id)).toEqual([1, 2, 3]);
  });

  it('cycles through waiting sessions of known tasks', () => {
    const s = initialState();
    s.tasks = [task(1), task(2)];
    s.sessions = [
      session(10, 1, 'waiting_input'),
      session(11, 2, 'waiting_input'),
      session(12, 99, 'waiting_input'),
    ];
    expect(waitingSessions(s).map((x) => x.id)).toEqual([10, 11]);
    expect(nextWaiting(s)?.id).toBe(10);
    s.selectedTask = '1';
    s.selectedTab[1] = 10;
    expect(nextWaiting(s)?.id).toBe(11);
    s.selectedTask = '2';
    s.selectedTab[2] = 11;
    expect(nextWaiting(s)?.id).toBe(10);
  });

  it('cycles waiting sessions per server, not by raw id across servers', () => {
    const s = initialState();
    const on = <T extends object>(server: string, x: T) => ({ ...x, server });
    s.tasks = [task(1), on('b', task(1))];
    s.sessions = [
      session(5, 1, 'waiting_input'),
      session(9, 1, 'waiting_input'),
      on('b', session(7, 1, 'waiting_input')),
    ];
    const order = () => waitingSessions(s).map((x) => `${x.server}/${x.id}`);
    expect(order()).toEqual(['b/7', 'home/5', 'home/9']);
    s.selectedTask = entityKey('b', 1);
    s.selectedTab[entityKey('b', 1)] = 7;
    expect(nextWaiting(s)).toMatchObject({ server: 'home', id: 5 });
    s.selectedTask = '1';
    s.selectedTab[1] = 9;
    expect(nextWaiting(s)).toMatchObject({ server: 'b', id: 7 });
  });
});

describe('session removal', () => {
  it('drops the session and its tab state so the next tab is chosen', () => {
    const s = initialState();
    s.tasks = [task(1)];
    s.sessions = [session(10, 1), session(11, 1)];
    s.selectedTask = '1';
    s.selectedTab[1] = 10;
    s.tabOrder[1] = [10, 11];
    applyEvent(s, 'home', { method: 'session.removed', params: { session_id: 10 } });
    expect(s.sessions.map((x) => x.id)).toEqual([11]);
    expect(s.tabOrder[1]).toEqual([11]);
    expect(s.selectedTab[1]).toBeUndefined();
    expect(activeTab(s, '1')).toBe(11);
    expect(
      applyEvent(s, 'home', { method: 'session.removed', params: { session_id: 99 } }),
    ).toBeNull();
  });
});

describe('collapsed projects', () => {
  it('expands the project of a session that is jumped to', () => {
    const s = initialState();
    s.tasks = [task(1, 7)];
    s.collapsed[7] = true;
    selectSession(s, session(10, 1, 'waiting_input'));
    expect(s.collapsed[7]).toBeUndefined();
    expect(s.selectedTask).toBe('1');
  });
});

describe('pull requests', () => {
  it('applies pr.changed and project lists', () => {
    const s = initialState();
    const p: PullRequest = {
      number: 3,
      url: 'u',
      title: 't',
      state: 'open',
      review: 'none',
      checks: { state: 'success', failing: [] },
    };
    applyEvent(s, 'home', { method: 'pr.changed', params: { task_id: 1, pr: p } });
    expect(s.prs[1].number).toBe(3);
    applyEvent(s, 'home', { method: 'pr.changed', params: { task_id: 1, pr: null } });
    expect(s.prs[1]).toBeUndefined();
    applyPrList(
      s,
      'home',
      {
        prs: [{ task_id: 2, branch: 'b', pr: p }],
        errors: [{ project_id: 5, message: 'gh: not logged in' }],
      },
      5,
    );
    expect([s.prs[2].number, s.prErrors[5]]).toEqual([3, 'gh: not logged in']);
    applyPrList(s, 'home', { prs: [], errors: [] }, 5);
    expect(s.prErrors[5]).toBeUndefined();
  });
});

describe('review.changed', () => {
  it('bumps the per-task review version', () => {
    const s = initialState();
    applyEvent(s, 'home', { method: 'review.changed', params: { task_id: 3 } });
    applyEvent(s, 'home', { method: 'review.changed', params: { task_id: 3 } });
    expect(s.reviewVersion).toEqual({ 3: 2 });
  });
});

const entry = (id: number, over: Partial<NotificationEntry> = {}): NotificationEntry => ({
  id,
  kind: 'waiting',
  created_at: id,
  task_id: 1,
  session_id: 10,
  task_title: 't1',
  project_name: 'p',
  resolved_at: null,
  read_at: null,
  server: 'home',
  ...over,
});

describe('activities', () => {
  it('activity.changed upserts into state.activities', () => {
    const s = initialState();
    const a = {
      id: 1,
      kind: 'clone' as const,
      title: 't',
      token: null,
      project_id: null,
      task_id: null,
      started_at: 1,
      finished_at: null,
      status: 'running' as const,
      steps: [],
      server: 'home',
    };
    applyEvent(s, 'home', { method: 'activity.changed', params: a });
    applyEvent(s, 'home', { method: 'activity.changed', params: { ...a, status: 'done' } });
    expect(s.activities).toEqual([{ ...a, status: 'done' }]);
  });
});

describe('notifications', () => {
  it('notification events upsert and remove', () => {
    const s = initialState();
    applyEvent(s, 'home', { method: 'notification.changed', params: entry(1) });
    applyEvent(s, 'home', { method: 'notification.changed', params: entry(1, { resolved_at: 5 }) });
    expect(s.notifications).toEqual([entry(1, { resolved_at: 5 })]);
    applyEvent(s, 'home', { method: 'notification.removed', params: { id: 1 } });
    expect(s.notifications).toEqual([]);
  });

  it('waiting and history are split and sorted', () => {
    const s = initialState();
    s.notifications = [
      entry(1, { created_at: 200 }),
      entry(2, { created_at: 100 }),
      entry(3, { created_at: 50, resolved_at: 60, read_at: 60 }),
      entry(4, { kind: 'test', created_at: 300 }),
    ];
    expect(waitingNotifications(s).map((n) => n.id)).toEqual([2, 1]);
    expect(historyNotifications(s).map((n) => n.id)).toEqual([4, 3]);
  });

  it('badge counts waiting plus unread history', () => {
    const s = initialState();
    s.notifications = [
      entry(1),
      entry(2),
      entry(3, { kind: 'test' }),
      entry(4, { kind: 'test', read_at: 9 }),
      entry(5, { resolved_at: 9, read_at: 9 }),
    ];
    expect(notificationBadgeCount(s)).toBe(3);
  });

  it('entry_target_is_null_for_unknown_task', () => {
    const s = initialState();
    const n = entry(1, { task_id: 99, session_id: 77 });
    expect(notificationTarget(s, n)).toBeNull();
    s.tasks = [task(99)];
    expect(notificationTarget(s, n)).toEqual({ taskKey: '99' });
    s.sessions = [session(77, 99)];
    expect(notificationTarget(s, n)).toEqual({ session: s.sessions[0] });
  });

  it('archived task rows stay inert even when their session is loaded', () => {
    const s = initialState();
    s.sessions = [session(77, 99)];
    expect(notificationTarget(s, entry(1, { task_id: 99, session_id: 77 }))).toBeNull();
  });
});

const project = (id: number, workspaceId: number): Project => ({
  id,
  name: `p${id}`,
  path: `/p${id}`,
  created_at: 0,
  default_base: null,
  workspace_id: workspaceId,
  origin_url: null,
  server: 'home',
});
const wsState = () => {
  const s = initialState();
  s.projects = [project(1, 1), project(2, 2)];
  s.tasks = [task(10, 1), task(20, 2)];
  s.workspaces = [1, 2].map((id) => ({
    id,
    name: `w${id}`,
    label: `W${id}`,
    position: id,
    repos: '',
    worktrees: '',
    color: '',
    server: 'home',
  }));
  s.activeWorkspace = 1;
  s.selectedTask = '10';
  return s;
};

describe('workspaces', () => {
  it('restores the last task per workspace on switch', () => {
    const s = wsState();
    switchWorkspace(s, 2);
    expect(s.selectedTask).toBeNull();
    s.selectedTask = '20';
    switchWorkspace(s, 1);
    expect(s.selectedTask).toBe('10');
    expect(s.workspaceTasks).toEqual({ 1: '10', 2: '20' });
  });

  it('restores a remembered scratch area in any workspace', () => {
    const s = wsState();
    s.tasks.push({ ...task(30, 1), project_id: null });
    s.selectedTask = '30';
    switchWorkspace(s, 2);
    s.selectedTask = '20';
    switchWorkspace(s, 1);
    expect(s.selectedTask).toBe('30');
  });

  it('selects nothing when the remembered task is gone', () => {
    const s = wsState();
    s.tasks = [task(10, 1)];
    s.workspaceTasks = { 2: '20' };
    switchWorkspace(s, 2);
    expect(s.selectedTask).toBeNull();
  });

  it('switches workspace when selecting a session elsewhere', () => {
    const s = wsState();
    selectSession(s, session(5, 20));
    expect(s.activeWorkspace).toBe(2);
    expect(s.selectedTask).toBe('20');
  });

  it('deselects a task whose project moved to another workspace', () => {
    const s = wsState();
    s.projectPage = '1';
    applyEvent(s, 'home', {
      method: 'project.changed',
      params: { ...project(1, 1), workspace_id: 2 },
    });
    expect(s.selectedTask).toBeNull();
    expect(s.projectPage).toBeNull();
  });

  it('falls back when the active workspace is removed', () => {
    const s = wsState();
    s.activeWorkspace = 2;
    applyEvent(s, 'home', { method: 'workspace.removed', params: { workspace_id: 2 } });
    expect(s.activeWorkspace).toBe(1);
  });
});

describe('servers', () => {
  it('store keeps same ids on two servers apart', () => {
    const s = initialState();
    s.tasks = [task(1), { ...task(1), server: 'b' }];
    s.sessions = [session(10, 1), { ...session(10, 1), server: 'b' }];
    applyEvent(s, 'b', { method: 'task.removed', params: { task_id: 1 } });
    expect(s.tasks.map((t) => t.server)).toEqual(['home']);
    expect(s.sessions.map((x) => x.server)).toEqual(['home']);

    s.tasks.push({ ...task(1), server: 'b' });
    s.selectedTask = entityKey('b', 1);
    expect(findTask(s, s.selectedTask)?.server).toBe('b');
  });
});
