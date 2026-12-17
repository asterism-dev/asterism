import { Channel, invoke } from '@tauri-apps/api/core';
import type {
  AgentConfig,
  AgentConfigRaw,
  AgentInfo,
  AgentPreset,
  CustomAgent,
  IntegrationInfo,
  IntegrationSettings,
  CheckLog,
  CommentTarget,
  DiffSide,
  ForgeInfo,
  ForgeRepo,
  ForgeStatus,
  IssueDetails,
  IssueHit,
  NodeConfig,
  NodeConfigInfo,
  NodeStats,
  NodeStatus,
  NotificationEntry,
  PrList,
  PrListState,
  PrSearchResult,
  Project,
  ProjectBranches,
  ProjectCreateResult,
  ProjectInitializeResult,
  RemoteConfig,
  Machine,
  MachineProviderInfo,
  MachineUpdatePreview,
  ProviderVmChoice,
  RemoteDevice,
  RemoteInterface,
  RemotePairing,
  RemoteStatus,
  RemoteTarget,
  ReviewCommitsResult,
  ReviewFileContentsResult,
  ReviewEvent,
  ReviewResult,
  ReviewSource,
  Session,
  SessionAttachResult,
  SessionKind,
  SessionReadResult,
  SettingValue,
  Subagent,
  Task,
  TaskCreateRequest,
  Activity,
  DirEntry,
  DiffStat,
  TaskCreateResult,
  TaskDeleteCheck,
  TaskDeleteResult,
  TaskFileResult,
  TaskSourceInfo,
  Workspace,
  Worktree,
  WorktreeSize,
  Wire,
} from './types';
import { homeServer } from './serverKey';

export class RpcError extends Error {
  constructor(
    public kind: string,
    message: string,
  ) {
    super(message);
  }
}

export function errorMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

export function decodeBase64(data: string): Uint8Array {
  return Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
}

async function command<T>(name: string, args: Record<string, unknown> = {}): Promise<T> {
  try {
    return await invoke<T>(name, args);
  } catch (e) {
    const err = e as { kind?: string; message?: string };
    throw new RpcError(err.kind ?? 'internal', err.message ?? String(e));
  }
}

export interface Transport {
  call<T>(method: string, params: Record<string, unknown>): Promise<T>;
  attach(sessionId: number, onOutput: (data: string) => void): Promise<SessionAttachResult>;
  detach(sessionId: number): Promise<void>;
}

const tauriTransport: Transport = {
  call: <T>(method: string, params: Record<string, unknown>) =>
    command<T>('node_call', { method, params }),
  attach: (sessionId, onOutput) => {
    const channel = new Channel<string>();
    channel.onmessage = onOutput;
    return command<SessionAttachResult>('session_attach', { sessionId, onOutput: channel });
  },
  detach: (sessionId) => command<void>('session_detach', { sessionId }),
};

export function createApi(transport: Transport) {
  const call = <T>(method: string, params: Record<string, unknown> = {}): Promise<T> =>
    transport.call<T>(method, params);

  const queues = new Map<number, Promise<unknown>>();

  // Attach/detach for one session must reach the node in call order.
  function serialized<T>(sessionId: number, op: () => Promise<T>): Promise<T> {
    const run = (queues.get(sessionId) ?? Promise.resolve()).catch(() => {}).then(op);
    const tail = run.catch(() => {});
    queues.set(sessionId, tail);
    void tail.then(() => {
      if (queues.get(sessionId) === tail) queues.delete(sessionId);
    });
    return run;
  }

  const sendBuffers = new Map<number, string>();

  // Each keystroke is its own invoke and the daemon serves requests concurrently, so one send per session is in flight.
  async function send(sessionId: number, text: string): Promise<void> {
    const buffered = sendBuffers.get(sessionId);
    if (buffered !== undefined) {
      sendBuffers.set(sessionId, buffered + text);
      return;
    }
    let next = text;
    while (next) {
      sendBuffers.set(sessionId, '');
      await call<null>('session.send', { session_id: sessionId, text: next, submit: false }).catch(
        () => {},
      );
      next = sendBuffers.get(sessionId) ?? '';
    }
    sendBuffers.delete(sessionId);
  }

  return {
    subagents: (sessionId: number) =>
      call<Wire<Subagent>[]>('session.subagents', { session_id: sessionId }),
    projects: () => call<Wire<Project>[]>('project.list'),
    addProject: (path: string, workspaceId?: number) =>
      call<Wire<Project>>('project.add', { path, workspace_id: workspaceId ?? null }),
    workspaces: () => call<Wire<Workspace>[]>('workspace.list'),
    createWorkspace: (
      name: string,
      label: string,
      color: string,
      repos?: string,
      worktrees?: string,
    ) => call<Wire<Workspace>>('workspace.create', { name, label, color, repos, worktrees }),
    updateWorkspace: (w: Wire<Workspace>) =>
      call<Wire<Workspace>>('workspace.update', {
        workspace_id: w.id,
        name: w.name,
        label: w.label,
        repos: w.repos,
        worktrees: w.worktrees,
        color: w.color,
      }),
    deleteWorkspace: (id: number, moveTo: number) =>
      call<null>('workspace.delete', { workspace_id: id, move_to: moveTo }),
    moveProject: (projectId: number, workspaceId: number) =>
      call<Wire<Project>>('project.move', { project_id: projectId, workspace_id: workspaceId }),
    cloneCopy: (projectId: number, workspaceId: number, activityToken?: string) =>
      call<Wire<Project>>('project.clone_copy', {
        project_id: projectId,
        workspace_id: workspaceId,
        activity_token: activityToken,
      }),
    removeProject: (projectId: number) => call<null>('project.remove', { project_id: projectId }),
    ensureProject: (url: string) => call<Wire<Project>>('project.ensure', { url }),
    tasks: () => call<Wire<Task>[]>('task.list', { include_archived: false }),
    allTasks: () => call<Wire<Task>[]>('task.list', { include_archived: true }),
    notifications: () => call<Wire<NotificationEntry>[]>('notification.list'),
    readNotification: (id: number) => call<null>('notification.read', { id }),
    readAllNotifications: () => call<null>('notification.read_all'),
    createTask: (p: TaskCreateRequest) => call<TaskCreateResult>('task.create', p),
    createScratch: () => call<TaskCreateResult>('task.create_scratch'),
    renameTask: (taskId: number, title: string) =>
      call<Wire<Task>>('task.rename', { task_id: taskId, title }),
    searchPullRequests: (projectId: number, query: string, state: PrListState) =>
      call<PrSearchResult>('pr.search', { project_id: projectId, query, state }),
    taskSources: (projectId: number) =>
      call<TaskSourceInfo[]>('task_source.list', { project_id: projectId }),
    searchIssues: (projectId: number, source: string, query: string, assignedToMe: boolean) =>
      call<IssueHit[]>('task_source.search', {
        project_id: projectId,
        source,
        query,
        assigned_to_me: assignedToMe,
      }),
    getIssue: (projectId: number, source: string, key: string) =>
      call<IssueDetails>('task_source.get', { project_id: projectId, source, key }),
    projectBranches: (projectId: number) =>
      call<ProjectBranches>('project.branches', { project_id: projectId }),
    updateProject: (projectId: number, defaultBase: string | null) =>
      call<Wire<Project>>('project.update', { project_id: projectId, default_base: defaultBase }),
    archiveTask: (taskId: number) => call<Wire<Task>>('task.archive', { task_id: taskId }),
    hibernateTask: (taskId: number) => call<Wire<Task>>('task.hibernate', { task_id: taskId }),
    restoreTask: (taskId: number) => call<Wire<Task>>('task.restore', { task_id: taskId }),
    deleteCheck: (taskId: number) =>
      call<TaskDeleteCheck>('task.delete_check', { task_id: taskId }),
    deleteTask: (taskId: number, deleteBranch: boolean) =>
      call<TaskDeleteResult>('task.delete', { task_id: taskId, delete_branch: deleteBranch }),
    deleteTasks: (taskIds: number[], deleteBranch: boolean) =>
      call<number>('task.delete_many', { task_ids: taskIds, delete_branch: deleteBranch }),
    prList: (projectId?: number) => call<PrList>('pr.list', { project_id: projectId ?? null }),
    refreshPrs: (projectId: number) => call<PrList>('pr.refresh', { project_id: projectId }),
    projectTasks: (projectId: number) =>
      call<Wire<Task>[]>('task.list', { project_id: projectId, include_archived: true }),
    worktrees: (projectId: number) =>
      call<Worktree[]>('project.worktrees', { project_id: projectId }),
    worktreeSizes: (projectId: number) =>
      call<WorktreeSize[]>('project.worktree_sizes', { project_id: projectId }),
    removeWorktree: (projectId: number, path: string) =>
      call<void>('project.worktree_remove', { project_id: projectId, path }),
    pruneWorktrees: (projectId: number) =>
      call<void>('project.worktree_prune', { project_id: projectId }),
    file: (taskId: number, path: string, knownMtime: number | null = null) =>
      call<TaskFileResult>('task.file', { task_id: taskId, path, known_mtime: knownMtime }),
    listDir: (taskId: number, path: string) =>
      call<DirEntry[]>('task.list_dir', { task_id: taskId, path }),
    diffStat: (taskId: number) => call<DiffStat>('task.diff_stat', { task_id: taskId }),
    activities: () => call<Wire<Activity>[]>('activity.list'),
    sessions: () => call<Wire<Session>[]>('session.list'),
    startSession: (taskId: number, kind: SessionKind, prompt?: string) =>
      call<Wire<Session>>('session.start', { task_id: taskId, kind, prompt: prompt ?? null }),
    sendPrompt: (sessionId: number, text: string) =>
      call<null>('session.send', { session_id: sessionId, text, submit: true }),
    review: (taskId: number, source: ReviewSource) =>
      call<ReviewResult>('review.get', { task_id: taskId, source }),
    reviewComment: (p: {
      task_id: number;
      source: ReviewSource;
      path: string;
      line: number;
      side: DiffSide;
      body: string;
      target: CommentTarget;
    }) => call<null>('review.comment', p),
    reviewReply: (taskId: number, threadId: string, body: string) =>
      call<null>('review.reply', { task_id: taskId, thread_id: threadId, body }),
    reviewResolve: (taskId: number, threadId: string, resolved: boolean) =>
      call<null>('review.resolve', { task_id: taskId, thread_id: threadId, resolved }),
    reviewSetViewed: (taskId: number, source: ReviewSource, path: string, viewed: boolean) =>
      call<null>('review.set_viewed', { task_id: taskId, source, path, viewed }),
    reviewSubmit: (taskId: number, event: ReviewEvent, body: string) =>
      call<null>('review.submit', { task_id: taskId, event, body }),
    reviewPublish: (taskId: number, threadId: string, target: CommentTarget) =>
      call<null>('review.publish', { task_id: taskId, thread_id: threadId, target }),
    reviewPrompt: (taskId: number, source: ReviewSource, threadIds: string[]) =>
      call<{ prompt: string }>('review.prompt', { task_id: taskId, source, thread_ids: threadIds }),
    reviewCommits: (taskId: number, source: ReviewSource) =>
      call<ReviewCommitsResult>('review.commits', { task_id: taskId, source }),
    reviewCommitDiff: (taskId: number, source: ReviewSource, sha: string | null) =>
      call<{ patch: string }>('review.commit_diff', { task_id: taskId, source, sha }),
    reviewFileContents: (taskId: number, oldBlob: string) =>
      call<ReviewFileContentsResult>('review.file_contents', {
        task_id: taskId,
        old_blob: oldBlob,
      }),
    reviewAddComment: (taskId: number, body: string) =>
      call<null>('review.add_comment', { task_id: taskId, body }),
    reviewCheckLog: (taskId: number, checkId: string) =>
      call<CheckLog>('review.check_log', { task_id: taskId, check_id: checkId }),
    reviewCheckRerun: (taskId: number, checkId: string) =>
      call<null>('review.check_rerun', { task_id: taskId, check_id: checkId }),
    killSession: (sessionId: number) => call<null>('session.kill', { session_id: sessionId }),
    send,
    resize: (sessionId: number, rows: number, cols: number) =>
      call<null>('session.resize', { session_id: sessionId, rows, cols }),
    read: (sessionId: number, lines: number) =>
      call<SessionReadResult>('session.read', { session_id: sessionId, lines }),
    attach: (sessionId: number, onOutput: (data: string) => void) =>
      serialized(sessionId, () => transport.attach(sessionId, onOutput)),
    detach: (sessionId: number) => serialized(sessionId, () => transport.detach(sessionId)),
    agents: () => call<AgentInfo[]>('agent.list'),
    integrations: () => call<IntegrationInfo[]>('integration.list'),
    integrationSettings: (name: string) =>
      call<IntegrationSettings>('integration.settings', { name }),
    setIntegrationSettings: (name: string, values: Record<string, SettingValue | null>) =>
      call<null>('integration.set_settings', { name, values }),
    agentPresets: () => call<AgentPreset[]>('agent.presets'),
    setCustomAgent: (id: string, agent: CustomAgent, replace = false) =>
      call<null>('custom_agent.set', { id, agent, replace }),
    removeCustomAgent: (id: string) => call<null>('custom_agent.remove', { id }),
    agentConfig: (agent: string) => call<AgentConfig>('agent_config.get', { agent }),
    agentConfigRaw: (agent: string) => call<AgentConfigRaw>('agent_config.get_raw', { agent }),
    setAgentConfig: (agent: string, config: AgentConfig) =>
      call<null>('agent_config.set', { agent, config }),
    removeSession: (sessionId: number) => call<null>('session.remove', { session_id: sessionId }),
    nodeConfig: () => call<NodeConfigInfo>('node_config.get'),
    nodeStats: (pids: number[]) => call<NodeStats>('node.stats', { pids }),
    setNodeConfig: (config: NodeConfig) => call<null>('node_config.set', { config }),
    forges: () => call<ForgeInfo[]>('forge.list'),
    remoteStatus: () => call<RemoteStatus>('remote.status'),
    setRemoteConfig: (config: RemoteConfig) => call<null>('remote.config_set', { config }),
    remoteInterfaces: () => call<RemoteInterface[]>('remote.interfaces'),
    remoteDevices: () => call<RemoteDevice[]>('remote.device_list'),
    addRemoteDevice: (name: string) => call<RemotePairing>('remote.device_add', { name }),
    rotateRemoteDevice: (deviceId: number) =>
      call<RemotePairing>('remote.device_rotate', { device_id: deviceId }),
    removeRemoteDevice: (deviceId: number) =>
      call<null>('remote.device_remove', { device_id: deviceId }),
    machines: () => call<Wire<Machine>[]>('machine.list'),
    machineProviders: () => call<MachineProviderInfo[]>('machine_provider.list'),
    setMachineDeleteWithTasks: (machineId: number, deleteWithTasks: boolean) =>
      call<Wire<Machine>>('machine.set_delete_with_tasks', {
        machine_id: machineId,
        delete_with_tasks: deleteWithTasks,
      }),
    addMachine: (name: string, destination: string) =>
      call<Wire<Machine>>('machine.add', { name, destination }),
    removeMachine: (machineId: number) => call<null>('machine.remove', { machine_id: machineId }),
    retryMachine: (machineId: number) => call<null>('machine.retry', { machine_id: machineId }),
    machineUpdatePreview: (machineId: number) =>
      call<MachineUpdatePreview>('machine.update_preview', { machine_id: machineId }),
    updateMachine: (machineId: number) => call<null>('machine.update', { machine_id: machineId }),
    pairMachine: (id: number, name: string) =>
      call<{ url: string; server_id: string }>('machine.pair', { machine_id: id, name }),
    wakeMachine: (id: number) => call<Wire<Machine>>('machine.wake', { machine_id: id }),
    provisionMachine: (provider: string, vm: ProviderVmChoice, activityToken?: string) =>
      call<Wire<Machine>>('machine.provision', { provider, vm, activity_token: activityToken }),
    discardMachine: (id: number) => call<null>('machine.discard', { machine_id: id }),
    forgetMachine: (machineId: number) =>
      call<{ archived_task_ids: number[] }>('machine.forget', { machine_id: machineId }),
    testMachine: (destination: string) =>
      call<{ platform: string }>('machine.test', { destination }),
    forgeStatus: (forge: string) => call<ForgeStatus>('forge.status', { forge }),
    forgeRepos: (forge: string, owner: string) =>
      call<ForgeRepo[]>('forge.repos', { forge, owner }),
    cloneProject: (source: string, forge?: string, workspaceId?: number, activityToken?: string) =>
      call<Wire<Project>>('project.clone', {
        source,
        forge,
        workspace_id: workspaceId ?? null,
        activity_token: activityToken,
      }),
    initializeProject: (projectId: number) =>
      call<ProjectInitializeResult>('project.initialize', { project_id: projectId }),
    createProject: (name: string, remote: RemoteTarget | null, workspaceId?: number) =>
      call<ProjectCreateResult>('project.create', {
        name,
        remote,
        workspace_id: workspaceId ?? null,
      }),
  };
}

export type Api = ReturnType<typeof createApi>;

export const app = {
  nodeStatus: () => command<NodeStatus>('node_status'),
  restartDaemon: () => command<void>('restart_daemon'),
  appPid: () => command<number>('app_pid'),
  quit: (stopDaemon: boolean) => command<void>('quit', { stopDaemon }),
  /** Paired servers' tokens in the macOS keychain, by server id. */
  keychain: {
    get: (id: string) => command<string | null>('server_token_get', { id }),
    set: (id: string, token: string) => command<void>('server_token_set', { id, token }),
    delete: (id: string) => command<void>('server_token_delete', { id }),
  },
};

let homeApi = createApi(tauriTransport);
const servers = new Map<string, Api>();

/** Replaces the home server's transport; mobile serves over a WebSocket instead of Tauri. */
export function setTransport(next: Transport) {
  homeApi = createApi(next);
}

export function registerServer(server: string, serverApi: Api) {
  servers.set(server, serverApi);
}

export function unregisterServer(server: string) {
  servers.delete(server);
}

function disconnected(server: string): Transport {
  const fail = () =>
    Promise.reject(new RpcError('disconnected', `server ${server} is not connected`));
  return { call: fail, attach: fail, detach: fail };
}

export function apiFor(server: string): Api {
  return (
    servers.get(server) ?? (server === homeServer() ? homeApi : createApi(disconnected(server)))
  );
}

/** The home server's api, for home-only callers such as the Remote and Machines settings. */
export const api: Api = new Proxy({} as Api, {
  get: (_, key) => apiFor(homeServer())[key as keyof Api],
});
