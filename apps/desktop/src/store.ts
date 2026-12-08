import { reactive } from 'vue';
import { upsertActivity } from './activity';
import { api } from './api';
import type {
  Activity,
  AgentInfo,
  Machine,
  NodeEvent,
  NodeStatus,
  NotificationEntry,
  PrList,
  Project,
  PullRequest,
  Session,
  SessionStatus,
  Subagent,
  Task,
  Workspace,
} from './types';
import {
  loadActiveWorkspace,
  loadWorkspaceTasks,
  resolveWorkspace,
  saveActiveWorkspace,
  saveWorkspaceTasks,
} from './workspaces';

export type Tab = number | null;
export type ProjectDialogTab = 'folder' | 'clone' | 'create';
export interface MenuItem {
  label: string;
  action: () => void;
  danger?: boolean;
  checked?: boolean;
}
export interface Toast {
  id: number;
  message: string;
}

export interface State {
  node: NodeStatus;
  projects: Project[];
  workspaces: Workspace[];
  machines: Machine[];
  /** Only the desktop app loads machines; elsewhere an empty list means unknown. */
  machinesLoaded: boolean;
  activeWorkspace: number | null;
  workspaceTasks: Record<number, number>;
  tasks: Task[];
  sessions: Session[];
  agents: AgentInfo[];
  subagents: Record<number, Subagent[]>;
  selectedTaskId: number | null;
  selectedTab: Record<number, number>;
  tabOrder: Record<number, number[]>;
  toasts: Toast[];
  menu: { x: number; y: number; items: MenuItem[] } | null;
  newTaskFor: number | null;
  settingsOpen: boolean;
  integrationsRequested: boolean;
  settingsDirty: boolean;
  projectPage: number | null;
  tasksVersion: number;
  collapsed: Record<number, boolean>;
  projectDialog: ProjectDialogTab | null;
  prs: Record<number, PullRequest>;
  prErrors: Record<number, string>;
  reviewVersion: Record<number, number>;
  notifications: NotificationEntry[];
  notificationsOpen: boolean;
  activities: Activity[];
}

export function initialState(): State {
  return {
    node: { state: 'connecting' },
    projects: [],
    workspaces: [],
    machines: [],
    machinesLoaded: false,
    activeWorkspace: null,
    workspaceTasks: {},
    tasks: [],
    sessions: [],
    agents: [],
    subagents: {},
    selectedTaskId: null,
    selectedTab: {},
    tabOrder: {},
    toasts: [],
    menu: null,
    newTaskFor: null,
    settingsOpen: false,
    integrationsRequested: false,
    settingsDirty: false,
    projectPage: null,
    tasksVersion: 0,
    collapsed: {},
    projectDialog: null,
    prs: {},
    prErrors: {},
    reviewVersion: {},
    notifications: [],
    notificationsOpen: false,
    activities: [],
  };
}

export const state = reactive<State>(initialState());

const TOAST_MS = 6000;
const RANK: Record<SessionStatus, number> = {
  exited: 0,
  hibernated: 1,
  idle: 2,
  working: 3,
  waiting_input: 4,
};

export function isConnected(node: NodeStatus): boolean {
  return node.state === 'connected' || node.state === 'update_available';
}

export function aggregate(statuses: SessionStatus[]): SessionStatus | null {
  let best: SessionStatus | null = null;
  for (const status of statuses) {
    if (best === null || RANK[status] > RANK[best]) best = status;
  }
  return best;
}

export function taskStatus(s: State, taskId: number): SessionStatus | null {
  return aggregate(s.sessions.filter((x) => x.task_id === taskId).map((x) => x.status));
}

export function taskSessions(s: State, taskId: number): Session[] {
  const order = s.tabOrder[taskId] ?? [];
  const position = (id: number) => {
    const i = order.indexOf(id);
    return i === -1 ? Number.POSITIVE_INFINITY : i;
  };
  return s.sessions
    .filter((x) => x.task_id === taskId)
    .sort((a, b) => position(a.id) - position(b.id) || a.id - b.id);
}

/** The tab a task shows: the chosen one if it still exists, else its first live session, else the diff. */
export function activeTab(s: State, taskId: number): Tab {
  const sessions = taskSessions(s, taskId);
  const chosen = s.selectedTab[taskId];
  if (sessions.some((x) => x.id === chosen)) return chosen;
  return sessions.find((x) => x.status !== 'exited')?.id ?? sessions[0]?.id ?? null;
}

export function waitingSessions(s: State): Session[] {
  const known = new Set(s.tasks.map((t) => t.id));
  return s.sessions
    .filter((x) => x.status === 'waiting_input' && known.has(x.task_id))
    .sort((a, b) => a.id - b.id);
}

export function nextWaiting(s: State): Session | null {
  const waiting = waitingSessions(s);
  if (!waiting.length) return null;
  const tab = s.selectedTaskId === null ? undefined : s.selectedTab[s.selectedTaskId];
  const current = tab ?? -1;
  return waiting.find((x) => x.id > current) ?? waiting[0];
}

const isActiveWaiting = (n: NotificationEntry) => n.kind === 'waiting' && n.resolved_at === null;

export function waitingNotifications(s: State): NotificationEntry[] {
  return s.notifications
    .filter(isActiveWaiting)
    .sort((a, b) => a.created_at - b.created_at || a.id - b.id);
}

export function historyNotifications(s: State): NotificationEntry[] {
  return s.notifications
    .filter((n) => !isActiveWaiting(n))
    .sort((a, b) => b.created_at - a.created_at || b.id - a.id);
}

export function notificationBadgeCount(s: State): number {
  return s.notifications.filter((n) => isActiveWaiting(n) || n.read_at === null).length;
}

export function notificationTarget(
  s: State,
  n: NotificationEntry,
): { session: Session } | { taskId: number } | null {
  const taskId = n.task_id;
  // Sessions of archived tasks are still listed, so the task decides whether the row is live.
  if (taskId === null || !s.tasks.some((t) => t.id === taskId)) return null;
  const session = s.sessions.find((x) => x.id === n.session_id);
  return session ? { session } : { taskId };
}

export function sessionLabel(session: Session): string {
  if (session.kind.type === 'agent') return session.kind.name;
  if (session.kind.type === 'shell') return 'shell';
  return session.kind.argv[0] ?? 'command';
}

export function taskWorkspace(s: State, taskId: number): number | null {
  const projectId = s.tasks.find((t) => t.id === taskId)?.project_id;
  return s.projects.find((p) => p.id === projectId)?.workspace_id ?? null;
}

export function switchWorkspace(s: State, id: number) {
  if (s.activeWorkspace === id) return;
  if (s.activeWorkspace !== null && s.selectedTaskId !== null)
    s.workspaceTasks[s.activeWorkspace] = s.selectedTaskId;
  s.activeWorkspace = id;
  s.projectPage = null;
  const remembered = s.workspaceTasks[id];
  s.selectedTaskId =
    remembered !== undefined && taskWorkspace(s, remembered) === id ? remembered : null;
  saveActiveWorkspace(id);
  saveWorkspaceTasks(s.workspaceTasks);
}

export function selectSession(s: State, session: Session) {
  const ws = taskWorkspace(s, session.task_id);
  if (ws !== null) switchWorkspace(s, ws);
  s.projectPage = null;
  s.selectedTaskId = session.task_id;
  s.selectedTab[session.task_id] = session.id;
  const projectId = s.tasks.find((t) => t.id === session.task_id)?.project_id;
  if (projectId !== undefined) delete s.collapsed[projectId];
}

function upsert<T extends { id: number }>(list: T[], item: T) {
  const i = list.findIndex((x) => x.id === item.id);
  if (i === -1) list.push(item);
  else list[i] = item;
}

export function addTask(s: State, task: Task) {
  if (!task.archived) upsert(s.tasks, task);
}

export function addSession(s: State, session: Session) {
  upsert(s.sessions, session);
  selectSession(s, session);
}

function dropTask(s: State, taskId: number) {
  s.tasks = s.tasks.filter((t) => t.id !== taskId);
  s.sessions = s.sessions.filter((x) => x.task_id !== taskId);
  delete s.selectedTab[taskId];
  delete s.tabOrder[taskId];
  if (s.selectedTaskId === taskId) s.selectedTaskId = null;
}

/** Applies a daemon event; returns the session that just started waiting for the user, if any. */
export function applyEvent(s: State, event: NodeEvent): Session | null {
  switch (event.method) {
    case 'review.changed':
      s.reviewVersion[event.params.task_id] = (s.reviewVersion[event.params.task_id] ?? 0) + 1;
      return null;
    case 'pr.changed':
      if (event.params.pr) s.prs[event.params.task_id] = event.params.pr;
      else delete s.prs[event.params.task_id];
      return null;
    case 'session.status_changed': {
      const session = s.sessions.find((x) => x.id === event.params.session_id);
      if (!session) return null;
      const started = session.status !== 'waiting_input' && event.params.status === 'waiting_input';
      session.status = event.params.status;
      return started ? session : null;
    }
    case 'session.changed':
      upsert(s.sessions, event.params);
      return null;
    case 'session.removed': {
      const removed = s.sessions.find((x) => x.id === event.params.session_id);
      if (!removed) return null;
      s.sessions = s.sessions.filter((x) => x.id !== removed.id);
      delete s.subagents[removed.id];
      const order = s.tabOrder[removed.task_id];
      if (order) s.tabOrder[removed.task_id] = order.filter((id) => id !== removed.id);
      if (s.selectedTab[removed.task_id] === removed.id) delete s.selectedTab[removed.task_id];
      return null;
    }
    case 'task.changed':
      s.tasksVersion++;
      if (event.params.archived) dropTask(s, event.params.id);
      else upsert(s.tasks, event.params);
      return null;
    case 'task.removed':
      s.tasksVersion++;
      dropTask(s, event.params.task_id);
      return null;
    case 'workspace.changed':
      upsert(s.workspaces, event.params);
      s.workspaces.sort((a, b) => a.position - b.position || a.id - b.id);
      return null;
    case 'workspace.removed':
      s.workspaces = s.workspaces.filter((w) => w.id !== event.params.workspace_id);
      if (s.activeWorkspace === event.params.workspace_id)
        s.activeWorkspace = resolveWorkspace(s.workspaces, null);
      return null;
    case 'project.changed': {
      upsert(s.projects, event.params);
      if (s.activeWorkspace !== null && event.params.workspace_id !== s.activeWorkspace) {
        const selected = s.tasks.find((t) => t.id === s.selectedTaskId);
        if (selected?.project_id === event.params.id) s.selectedTaskId = null;
        if (s.projectPage === event.params.id) s.projectPage = null;
      }
      return null;
    }
    case 'project.removed':
      if (s.projectPage === event.params.project_id) s.projectPage = null;
      s.projects = s.projects.filter((p) => p.id !== event.params.project_id);
      for (const t of s.tasks.filter((t) => t.project_id === event.params.project_id))
        dropTask(s, t.id);
      return null;
    case 'session.open_url':
      return null;
    case 'subagent.started':
    case 'subagent.updated': {
      const { session_id, subagent } = event.params;
      const list = s.subagents[session_id] ?? [];
      s.subagents[session_id] = [...list.filter((x) => x.id !== subagent.id), subagent];
      return null;
    }
    case 'notification.changed':
      upsert(s.notifications, event.params);
      return null;
    case 'activity.changed':
      s.activities = upsertActivity(s.activities, event.params);
      return null;
    case 'machine.changed':
      upsert(s.machines, event.params);
      return null;
    case 'machine.removed':
      s.machines = s.machines.filter((m) => m.id !== event.params.machine_id);
      return null;
    case 'notification.removed':
      s.notifications = s.notifications.filter((n) => n.id !== event.params.id);
      return null;
  }
}

/** A project list replaces only that project's error; the full list (`null`) replaces everything. */
export function applyPrList(s: State, list: PrList, projectId: number | null) {
  if (projectId === null) {
    s.prs = {};
    s.prErrors = {};
  } else {
    delete s.prErrors[projectId];
  }
  for (const p of list.prs) s.prs[p.task_id] = p.pr;
  for (const e of list.errors) s.prErrors[e.project_id] = e.message;
}

export function showMenu(event: MouseEvent, items: MenuItem[]) {
  event.preventDefault();
  event.stopPropagation();
  state.menu = items.length ? { x: event.clientX, y: event.clientY, items } : null;
}

let nextToastId = 1;

export function toast(message: string) {
  const id = nextToastId++;
  state.toasts.push({ id, message });
  setTimeout(() => {
    state.toasts = state.toasts.filter((t) => t.id !== id);
  }, TOAST_MS);
}

/** Merges into what events already delivered, which is newer than the reply. */
export async function loadSubagents(sessionId: number) {
  const loaded = await api.subagents(sessionId);
  const current = state.subagents[sessionId] ?? [];
  state.subagents[sessionId] = [
    ...loaded.filter((x) => !current.some((c) => c.id === x.id)),
    ...current,
  ];
}

export async function refresh() {
  const [projects, workspaces, tasks, sessions, agents, notifications, activities] =
    await Promise.all([
      api.projects(),
      api.workspaces(),
      api.tasks(),
      api.sessions(),
      api.agents(),
      api.notifications(),
      api.activities(),
    ]);
  state.notifications = notifications;
  state.activities = activities;
  state.agents = agents;
  state.projects = projects;
  state.workspaces = workspaces;
  state.activeWorkspace = resolveWorkspace(workspaces, loadActiveWorkspace());
  state.workspaceTasks = loadWorkspaceTasks();
  state.tasks = tasks;
  state.sessions = sessions;
  api
    .prList()
    .then((l) => applyPrList(state, l, null))
    .catch(() => {});
  const inActive = (id: number) => taskWorkspace(state, id) === state.activeWorkspace;
  if (state.selectedTaskId !== null && !inActive(state.selectedTaskId)) state.selectedTaskId = null;
  if (state.selectedTaskId === null && state.activeWorkspace !== null) {
    const last = state.workspaceTasks[state.activeWorkspace];
    if (last !== undefined && inActive(last)) state.selectedTaskId = last;
  }
}
