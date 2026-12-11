import { reactive } from 'vue';
import { upsertActivity } from './activity';
import { apiFor } from './api';
import { projectWorkspaces } from './projects';
import { isScratch } from './scratch';
import { entityKey, homeServer, keyOf, parseKey, setHomeServer, withServer } from './serverKey';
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
  disabled?: boolean;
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
  activeWorkspace: number | null;
  /** Workspace id → entityKey of the task last selected there. */
  workspaceTasks: Record<number, string>;
  tasks: Task[];
  sessions: Session[];
  agents: AgentInfo[];
  /** Paired servers' agents by server id; the home server's are `agents`. */
  serverAgents: Record<string, AgentInfo[]>;
  // String-keyed maps below use `entityKey`; session ids in values belong to the key's server.
  subagents: Record<string, Subagent[]>;
  selectedTask: string | null;
  selectedTab: Record<string, number>;
  tabOrder: Record<string, number[]>;
  toasts: Toast[];
  menu: { x: number; y: number; items: MenuItem[] } | null;
  newTaskFor: string | null;
  settingsOpen: boolean;
  integrationsRequested: boolean;
  settingsDirty: boolean;
  projectPage: string | null;
  tasksVersion: number;
  collapsed: Record<string, boolean>;
  projectDialog: ProjectDialogTab | null;
  prs: Record<string, PullRequest>;
  prErrors: Record<string, string>;
  reviewVersion: Record<string, number>;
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
    activeWorkspace: null,
    workspaceTasks: {},
    tasks: [],
    sessions: [],
    agents: [],
    serverAgents: {},
    subagents: {},
    selectedTask: null,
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

const matches = (key: string) => {
  const { server, id } = parseKey(key);
  return (x: { server: string; id: number }) => x.server === server && x.id === id;
};

export const findTask = (s: State, key: string) => s.tasks.find(matches(key));
export const findSession = (s: State, key: string) => s.sessions.find(matches(key));
export const findProject = (s: State, key: string) => s.projects.find(matches(key));

/** Dock panes only ever show the selected task, so their session ids belong to its server. */
export function selectedSession(s: State, sessionId: number | undefined): Session | undefined {
  if (s.selectedTask === null || sessionId === undefined) return undefined;
  return findSession(s, entityKey(parseKey(s.selectedTask).server, sessionId));
}

export const sessionTaskKey = (x: Session) => entityKey(x.server, x.task_id);
// A scratch task gets '', which matches no project.
export const taskProjectKey = (t: Task) =>
  t.project_id === null ? '' : entityKey(t.server, t.project_id);

export function taskStatus(s: State, taskKey: string): SessionStatus | null {
  return aggregate(s.sessions.filter((x) => sessionTaskKey(x) === taskKey).map((x) => x.status));
}

export function taskSessions(s: State, taskKey: string): Session[] {
  const order = s.tabOrder[taskKey] ?? [];
  const position = (id: number) => {
    const i = order.indexOf(id);
    return i === -1 ? Number.POSITIVE_INFINITY : i;
  };
  return s.sessions
    .filter((x) => sessionTaskKey(x) === taskKey)
    .sort((a, b) => position(a.id) - position(b.id) || a.id - b.id);
}

/** The tab a task shows: the chosen one if it still exists, else its first live session, else the diff. */
export function activeTab(s: State, taskKey: string): Tab {
  const sessions = taskSessions(s, taskKey);
  const chosen = s.selectedTab[taskKey];
  if (sessions.some((x) => x.id === chosen)) return chosen;
  return sessions.find((x) => x.status !== 'exited')?.id ?? sessions[0]?.id ?? null;
}

type ServerRef = { server: string; id: number };
const byServerAndId = (a: ServerRef, b: ServerRef) =>
  a.server < b.server ? -1 : a.server > b.server ? 1 : a.id - b.id;

export function waitingSessions(s: State): Session[] {
  const known = new Set(s.tasks.map(keyOf));
  return s.sessions
    .filter((x) => x.status === 'waiting_input' && known.has(sessionTaskKey(x)))
    .sort(byServerAndId);
}

export function nextWaiting(s: State): Session | null {
  const waiting = waitingSessions(s);
  if (!waiting.length) return null;
  const tab = s.selectedTask === null ? undefined : s.selectedTab[s.selectedTask];
  if (s.selectedTask === null || tab === undefined) return waiting[0];
  const current = { server: parseKey(s.selectedTask).server, id: tab };
  return waiting.find((x) => byServerAndId(x, current) > 0) ?? waiting[0];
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
): { session: Session } | { taskKey: string } | null {
  if (n.task_id === null) return null;
  const taskKey = entityKey(n.server, n.task_id);
  // Sessions of archived tasks are still listed, so the task decides whether the row is live.
  if (!findTask(s, taskKey)) return null;
  const session =
    n.session_id === null ? undefined : findSession(s, entityKey(n.server, n.session_id));
  return session ? { session } : { taskKey };
}

export function sessionLabel(session: Session): string {
  if (session.kind.type === 'agent') return session.kind.name;
  if (session.kind.type === 'shell') return 'shell';
  return session.kind.argv[0] ?? 'command';
}

/** Workspace ids are per server, so only the home server's workspaces are shown and switched between. */
export const homeWorkspaces = (s: State) => s.workspaces.filter((w) => w.server === homeServer());

export const agentsOf = (s: State, server: string) =>
  server === homeServer() ? s.agents : (s.serverAgents[server] ?? []);

export function taskWorkspace(s: State, taskKey: string): number | null {
  const task = findTask(s, taskKey);
  if (!task) return null;
  return projectWorkspaces(s.projects, s.workspaces).get(taskProjectKey(task)) ?? null;
}

export function switchWorkspace(s: State, id: number) {
  if (s.activeWorkspace === id) return;
  if (s.activeWorkspace !== null && s.selectedTask !== null)
    s.workspaceTasks[s.activeWorkspace] = s.selectedTask;
  s.activeWorkspace = id;
  s.projectPage = null;
  const remembered = s.workspaceTasks[id];
  const task = remembered === undefined ? undefined : findTask(s, remembered);
  // Scratch areas belong to no workspace, so every workspace may keep one selected.
  s.selectedTask =
    task && (isScratch(task) || taskWorkspace(s, keyOf(task)) === id) ? keyOf(task) : null;
  saveActiveWorkspace(id);
  saveWorkspaceTasks(s.workspaceTasks);
}

export function selectSession(s: State, session: Session) {
  const taskKey = sessionTaskKey(session);
  const ws = taskWorkspace(s, taskKey);
  if (ws !== null) switchWorkspace(s, ws);
  s.projectPage = null;
  s.selectedTask = taskKey;
  s.selectedTab[taskKey] = session.id;
  const task = findTask(s, taskKey);
  if (task) delete s.collapsed[taskProjectKey(task)];
}

function upsert<T extends { server: string; id: number }>(list: T[], item: T) {
  const i = list.findIndex((x) => x.server === item.server && x.id === item.id);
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

function dropTask(s: State, server: string, taskId: number) {
  const key = entityKey(server, taskId);
  s.tasks = s.tasks.filter((t) => keyOf(t) !== key);
  s.sessions = s.sessions.filter((x) => sessionTaskKey(x) !== key);
  delete s.selectedTab[key];
  delete s.tabOrder[key];
  if (s.selectedTask === key) s.selectedTask = null;
}

/** Applies a daemon event from `server`; returns the session that just started waiting for the user, if any. */
export function applyEvent(s: State, server: string, event: NodeEvent): Session | null {
  const key = (id: number) => entityKey(server, id);
  switch (event.method) {
    case 'review.changed': {
      const task = key(event.params.task_id);
      s.reviewVersion[task] = (s.reviewVersion[task] ?? 0) + 1;
      return null;
    }
    case 'pr.changed':
      if (event.params.pr) s.prs[key(event.params.task_id)] = event.params.pr;
      else delete s.prs[key(event.params.task_id)];
      return null;
    case 'session.status_changed': {
      const session = findSession(s, key(event.params.session_id));
      if (!session) return null;
      const started = session.status !== 'waiting_input' && event.params.status === 'waiting_input';
      session.status = event.params.status;
      return started ? session : null;
    }
    case 'session.changed':
      upsert(s.sessions, withServer(server, event.params));
      return null;
    case 'session.removed': {
      const removed = findSession(s, key(event.params.session_id));
      if (!removed) return null;
      s.sessions = s.sessions.filter((x) => x !== removed);
      delete s.subagents[keyOf(removed)];
      const task = sessionTaskKey(removed);
      const order = s.tabOrder[task];
      if (order) s.tabOrder[task] = order.filter((id) => id !== removed.id);
      if (s.selectedTab[task] === removed.id) delete s.selectedTab[task];
      return null;
    }
    case 'task.changed':
      s.tasksVersion++;
      if (event.params.archived) dropTask(s, server, event.params.id);
      else upsert(s.tasks, withServer(server, event.params));
      return null;
    case 'task.removed':
      s.tasksVersion++;
      dropTask(s, server, event.params.task_id);
      return null;
    case 'workspace.changed':
      upsert(s.workspaces, withServer(server, event.params));
      s.workspaces.sort((a, b) => a.position - b.position || a.id - b.id);
      return null;
    case 'workspace.removed':
      s.workspaces = s.workspaces.filter(
        (w) => !(w.server === server && w.id === event.params.workspace_id),
      );
      if (server === homeServer() && s.activeWorkspace === event.params.workspace_id)
        s.activeWorkspace = resolveWorkspace(homeWorkspaces(s), null);
      return null;
    case 'project.changed': {
      const project = withServer(server, event.params);
      upsert(s.projects, project);
      const workspace = projectWorkspaces(s.projects, s.workspaces).get(keyOf(project));
      if (s.activeWorkspace !== null && workspace !== s.activeWorkspace) {
        const selected = s.selectedTask === null ? undefined : findTask(s, s.selectedTask);
        if (selected && taskProjectKey(selected) === keyOf(project)) s.selectedTask = null;
        if (s.projectPage === keyOf(project)) s.projectPage = null;
      }
      return null;
    }
    case 'project.removed': {
      const project = key(event.params.project_id);
      if (s.projectPage === project) s.projectPage = null;
      s.projects = s.projects.filter((p) => keyOf(p) !== project);
      for (const t of s.tasks.filter((t) => taskProjectKey(t) === project))
        dropTask(s, server, t.id);
      return null;
    }
    case 'session.open_url':
      return null;
    case 'subagent.started':
    case 'subagent.updated': {
      const session = key(event.params.session_id);
      const subagent = withServer(server, event.params.subagent);
      const list = s.subagents[session] ?? [];
      s.subagents[session] = [...list.filter((x) => x.id !== subagent.id), subagent];
      return null;
    }
    case 'notification.changed':
      upsert(s.notifications, withServer(server, event.params));
      return null;
    case 'activity.changed':
      s.activities = upsertActivity(s.activities, withServer(server, event.params));
      return null;
    case 'machine.changed':
      upsert(s.machines, withServer(server, event.params));
      return null;
    case 'machine.removed':
      s.machines = s.machines.filter(
        (m) => !(m.server === server && m.id === event.params.machine_id),
      );
      return null;
    case 'notification.removed':
      s.notifications = s.notifications.filter(
        (n) => !(n.server === server && n.id === event.params.id),
      );
      return null;
  }
}

/** A project list replaces only that project's error; the full list (`null`) replaces everything from `server`. */
export function applyPrList(s: State, server: string, list: PrList, projectId: number | null) {
  const key = (id: number) => entityKey(server, id);
  if (projectId === null) {
    const fromServer = (k: string) => parseKey(k).server === server;
    for (const k of Object.keys(s.prs).filter(fromServer)) delete s.prs[k];
    for (const k of Object.keys(s.prErrors).filter(fromServer)) delete s.prErrors[k];
  } else {
    delete s.prErrors[key(projectId)];
  }
  for (const p of list.prs) s.prs[key(p.task_id)] = p.pr;
  for (const e of list.errors) s.prErrors[key(e.project_id)] = e.message;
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
export async function loadSubagents(sessionKey: string) {
  const { server, id } = parseKey(sessionKey);
  const loaded = (await apiFor(server).subagents(id)).map((x) => withServer(server, x));
  const current = state.subagents[sessionKey] ?? [];
  state.subagents[sessionKey] = [
    ...loaded.filter((x) => !current.some((c) => c.id === x.id)),
    ...current,
  ];
}

/** Sets the home server's id; a home daemon that comes back with a new id (e.g. upgraded) takes over what was loaded. */
export function adoptHomeServer(id: string) {
  const prev = homeServer();
  setHomeServer(id);
  if (prev === id) return;
  const { projects, workspaces, machines, tasks, sessions, notifications, activities } = state;
  for (const list of [projects, workspaces, machines, tasks, sessions, notifications, activities])
    for (const x of list) if (x.server === prev) x.server = id;
}

/** Reloads `server`'s entities; other servers' entities stay. */
export async function refreshServer(server: string) {
  const api = apiFor(server);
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
  const merge = <T extends { server: string }>(current: T[], fresh: Omit<T, 'server'>[]): T[] => [
    ...current.filter((x) => x.server !== server),
    ...fresh.map((x) => withServer(server, x) as T),
  ];
  state.notifications = merge(state.notifications, notifications);
  state.activities = merge(state.activities, activities);
  const home = server === homeServer();
  if (home) state.agents = agents;
  else state.serverAgents[server] = agents;
  state.projects = merge(state.projects, projects);
  state.workspaces = merge(state.workspaces, workspaces);
  if (home) {
    state.activeWorkspace = resolveWorkspace(homeWorkspaces(state), loadActiveWorkspace());
    state.workspaceTasks = loadWorkspaceTasks();
  }
  state.tasks = merge(state.tasks, tasks);
  state.sessions = merge(state.sessions, sessions);
  api
    .prList()
    .then((l) => applyPrList(state, server, l, null))
    .catch(() => {});
  if (!home) {
    // A paired server coming back must not move the user; only its own vanished task is let go.
    if (state.selectedTask !== null && !findTask(state, state.selectedTask))
      state.selectedTask = null;
    return;
  }
  const inActive = (key: string) => {
    const task = findTask(state, key);
    return !!task && (isScratch(task) || taskWorkspace(state, key) === state.activeWorkspace);
  };
  if (state.selectedTask !== null && !inActive(state.selectedTask)) state.selectedTask = null;
  if (state.selectedTask === null && state.activeWorkspace !== null) {
    const last = state.workspaceTasks[state.activeWorkspace];
    if (last !== undefined && inActive(last)) state.selectedTask = last;
  }
}

/** Forgets everything loaded from `server`. */
export function dropServer(s: State, server: string) {
  const keep = <T extends { server: string }>(list: T[]) => list.filter((x) => x.server !== server);
  s.projects = keep(s.projects);
  s.workspaces = keep(s.workspaces);
  s.machines = keep(s.machines);
  s.tasks = keep(s.tasks);
  s.sessions = keep(s.sessions);
  s.notifications = keep(s.notifications);
  s.activities = keep(s.activities);
  const fromServer = (k: string) => parseKey(k).server === server;
  for (const map of [
    s.subagents,
    s.selectedTab,
    s.tabOrder,
    s.collapsed,
    s.prs,
    s.prErrors,
    s.reviewVersion,
  ])
    for (const k of Object.keys(map).filter(fromServer)) delete map[k];
  if (s.selectedTask !== null && fromServer(s.selectedTask)) s.selectedTask = null;
  if (s.projectPage !== null && fromServer(s.projectPage)) s.projectPage = null;
  if (s.newTaskFor !== null && fromServer(s.newTaskFor)) s.newTaskFor = null;
  delete s.serverAgents[server];
}

export const refresh = () => refreshServer(homeServer());
