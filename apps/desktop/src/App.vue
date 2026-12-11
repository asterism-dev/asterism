<script setup lang="ts">
import { Button } from '@asterism-dev/lumen';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { openUrl } from '@tauri-apps/plugin-opener';
import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from '@tauri-apps/plugin-notification';
import { computed, nextTick, onMounted, onUnmounted, ref } from 'vue';
import { api, app, errorMessage } from './api';
import FileTreeBar from './components/FileTreeBar.vue';
import MainDock from './components/MainDock.vue';
import PaneHandle from './components/PaneHandle.vue';
import ProjectPage from './components/ProjectPage.vue';
import Sidebar from './components/Sidebar.vue';
import TopBar from './components/TopBar.vue';
import { layoutEpoch, pruneLayouts, togglePane } from './dock/main';
import { SIDEBAR, clampWidth } from './dock/model';
import { sidebar } from './dock/sidebar';
import { isTreeOpen } from './fileTreeBar';
import AddProjectDialog from './components/AddProjectDialog.vue';
import ContextMenu from './components/ContextMenu.vue';
import NewTaskDialog from './components/NewTaskDialog.vue';
import QuitDialog from './components/QuitDialog.vue';
import SettingsView from './components/SettingsView.vue';
import {
  activeTab,
  adoptHomeServer,
  applyEvent,
  findProject,
  findTask,
  homeWorkspaces,
  isConnected,
  nextWaiting,
  refresh,
  selectSession,
  sessionTaskKey,
  state,
  taskProjectKey,
  toast,
} from './store';
import { entityKey, homeServer, keyOf, withServer } from './serverKey';
import { eventEffects, setHomeStatus, startServers, syncManaged } from './servers';
import { rowProject, sidebarGroups } from './projects';
import { colorVar } from './workspaces';
import { isScratch } from './scratch';
import { newTerminal } from './sessionActions';
import { matchAction, type GlobalActionId } from './shortcuts';
import { leaveSettings } from './settingsGuard';
import { homeHandlers } from './mobile/connection';
import { inTauri } from './platform';
import { startUpdater } from './updater';
import type { NodeEvent, NodeStatus, Session } from './types';

const unlisteners: UnlistenFn[] = [];
const accent = computed(() =>
  colorVar(homeWorkspaces(state).find((w) => w.id === state.activeWorkspace)?.color ?? ''),
);
const selectedTask = computed(() =>
  state.selectedTask === null ? null : (findTask(state, state.selectedTask) ?? null),
);
const quitRunning = ref<number | null>(null);
// Until the list loads, a machine event would make syncManaged drop every managed server.
// A browser cannot keep tokens, so pairing there would only mint devices on every visit.
let syncsManaged = false;
const columns = computed(() =>
  sidebar.open ? `${sidebar.width}px 0 minmax(0, 1fr)` : 'minmax(0, 1fr)',
);

async function notify(session: Session) {
  if (!inTauri) return;
  const taskKey = sessionTaskKey(session);
  const viewing = state.selectedTask === taskKey && activeTab(state, taskKey) === session.id;
  if (viewing && document.hasFocus()) return;
  const task = findTask(state, taskKey);
  const granted = (await isPermissionGranted()) || (await requestPermission()) === 'granted';
  if (granted)
    sendNotification({
      title: 'asterism',
      body: `${task?.title ?? 'A session'} is waiting for you`,
    });
}

function onStatus(status: NodeStatus) {
  const wasConnected = isConnected(state.node);
  state.node = status;
  if (!wasConnected && isConnected(status)) {
    if ('hello' in status) adoptHomeServer(status.hello.server_id || 'home');
    const server = homeServer();
    // Archived tasks keep their layout for a later restore, so only deleted tasks are pruned.
    api
      .machines()
      .then((machines) => {
        state.machines = machines.map((m) => withServer(server, m));
        syncsManaged = inTauri;
        if (syncsManaged) void syncManaged(server, state.machines);
      })
      .catch(() => {});
    refresh()
      .then(() => api.allTasks())
      .then((all) => pruneLayouts(all.map((t) => entityKey(server, t.id))))
      .catch((e) => toast(errorMessage(e)));
  }
  setHomeStatus(status);
}

const actions: Record<GlobalActionId, () => void> = {
  newTask: () => {
    const task = selectedTask.value;
    const first = sidebarGroups(state.projects, state.workspaces, state.activeWorkspace)[0];
    const project =
      task && !isScratch(task)
        ? findProject(state, taskProjectKey(task))
        : first && rowProject(first);
    if (project) state.newTaskFor = keyOf(project);
  },
  // A dialog that is already open may be mid-clone; switching its tab would orphan that work.
  newProject: () => (state.projectDialog ??= 'folder'),
  newTerminal,
  settings: () => (state.settingsOpen = true),
  search: () => {
    sidebar.open = true;
    void nextTick(() => document.getElementById('sidebar-search')?.focus());
  },
  nextWaiting: () => {
    const session = nextWaiting(state);
    if (session)
      leaveSettings()
        .then((left) => left && selectSession(state, session))
        .catch(() => {});
  },
  toggleSidebar: () => (sidebar.open = !sidebar.open),
  toggleDiff: () => {
    if (selectedTask.value && !isScratch(selectedTask.value)) togglePane('diff');
  },
};

function onKey(e: KeyboardEvent) {
  // xterm doesn't swallow every chord it ignores, so the terminal rule is applied here too.
  const inTerminal = e.target instanceof Element && e.target.closest('.xterm') !== null;
  const action = matchAction(e, { inTerminal });
  if (!action || action === 'confirm') return;
  e.preventDefault();
  actions[action]();
}

function onQuitRequested() {
  const running = state.sessions.filter(
    (s) => s.status !== 'exited' && s.status !== 'hibernated',
  ).length;
  if (running === 0) app.quit(true).catch((e) => toast(errorMessage(e)));
  else quitRunning.value = running;
}

function restart() {
  app.restartDaemon().catch((e) => toast(errorMessage(e)));
}

const reload = () => window.location.reload();

function onEvent(event: NodeEvent) {
  const server = homeServer();
  const restored =
    event.method === 'task.changed' &&
    !event.params.archived &&
    !findTask(state, entityKey(server, event.params.id));
  eventEffects(server, event);
  // Only the desktop app opens these; a browser would block the unrequested popup.
  if (inTauri && event.method === 'session.open_url')
    openUrl(event.params.url).catch((err) => toast(errorMessage(err)));
  const waiting = applyEvent(state, server, event);
  if (syncsManaged && (event.method === 'machine.changed' || event.method === 'machine.removed'))
    void syncManaged(server, state.machines);
  // Archiving dropped the task's sessions from the store; a restore needs them back.
  if (restored) refresh().catch(() => {});
  if (waiting) notify(waiting).catch(() => {});
}

onMounted(async () => {
  window.addEventListener('keydown', onKey);
  // In a browser the page's own server is the only one, already connected by web/main.ts.
  if (!inTauri) {
    Object.assign(homeHandlers, { onStatus, onEvent });
    return;
  }
  startUpdater().catch((e) => console.warn('updater', e));
  unlisteners.push(await listen<NodeStatus>('node-status', (e) => onStatus(e.payload)));
  unlisteners.push(await listen<NodeEvent>('node-event', (e) => onEvent(e.payload)));
  unlisteners.push(await listen('quit-requested', onQuitRequested));
  startServers({
    secrets: app.keychain,
    storage: localStorage,
    onWaiting: (s) => notify(s).catch(() => {}),
  });
  onStatus(await app.nodeStatus());
});

onUnmounted(() => {
  unlisteners.forEach((unlisten) => unlisten());
  window.removeEventListener('keydown', onKey);
});
</script>

<template>
  <div class="app">
    <div v-if="accent" class="workspace-accent" :style="{ background: accent }" />
    <div v-if="state.node.state === 'update_available'" class="banner">
      <template v-if="state.node.hello.daemon_version === state.node.bundled_version">
        Daemon is from another build ({{ state.node.hello.daemon_build || 'unknown' }} →
        {{ state.node.bundled_build }}).
      </template>
      <template v-else
        >Daemon update ready ({{ state.node.hello.daemon_version }} →
        {{ state.node.bundled_version }}).</template
      >
      <Button @click="restart">Restart daemon</Button>
    </div>
    <div v-else-if="state.node.state === 'incompatible'" class="banner error">
      {{ state.node.message }}
      <Button v-if="inTauri" @click="restart">Restart daemon</Button>
      <Button v-else @click="reload">Reload</Button>
    </div>
    <div class="workbench" :style="{ gridTemplateColumns: columns }">
      <template v-if="sidebar.open">
        <Sidebar />
        <PaneHandle
          side="left"
          :width="sidebar.width"
          @resize="sidebar.width = clampWidth($event)"
          @reset="sidebar.width = SIDEBAR.initial"
        />
      </template>
      <SettingsView v-if="state.settingsOpen" />
      <!-- v-show keeps terminals attached while Settings is open. -->
      <main v-show="!state.settingsOpen" class="main">
        <TopBar />
        <ProjectPage v-if="state.projectPage !== null" :project-key="state.projectPage" />
        <div v-else-if="selectedTask" class="main-row">
          <MainDock :key="`${keyOf(selectedTask)}-${layoutEpoch}`" :task="selectedTask" />
          <FileTreeBar
            v-if="!isScratch(selectedTask) && isTreeOpen(keyOf(selectedTask))"
            :task-key="keyOf(selectedTask)"
          />
        </div>
        <p v-else class="empty">Select a task, or create one with + Task.</p>
      </main>
    </div>
    <NewTaskDialog
      v-if="state.newTaskFor !== null"
      :project-key="state.newTaskFor"
      @close="state.newTaskFor = null"
    />
    <AddProjectDialog v-if="state.projectDialog" />
    <QuitDialog v-if="quitRunning !== null" :running="quitRunning" @close="quitRunning = null" />
    <ContextMenu />
    <div class="toasts">
      <div v-for="t in state.toasts" :key="t.id" class="toast">{{ t.message }}</div>
    </div>
  </div>
</template>
