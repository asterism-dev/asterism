<script setup lang="ts">
import { Button, TextInput } from '@asterism-dev/lumen';
import { ask } from '@tauri-apps/plugin-dialog';
import { openUrl, revealItemInDir } from '@tauri-apps/plugin-opener';
import {
  ArrowDownUp,
  Bell,
  BookOpen,
  ChevronDown,
  ChevronRight,
  Plus,
  Settings,
} from '@lucide/vue';
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue';
import { app, apiFor, errorMessage } from '../api';
import { inTauri } from '../platform';
import { homeServer, keyOf } from '../serverKey';
import {
  agentsOf,
  applyPrList,
  isConnected,
  notificationBadgeCount,
  showMenu,
  state,
  taskSessions,
  taskStatus,
  toast,
} from '../store';
import {
  groupProjects,
  loadCollapsed,
  loadSortMode,
  relativeTime,
  saveCollapsed,
  saveSortMode,
  sidebarGroups,
  type ProjectGroup,
  type SortMode,
} from '../projects';
import { loadMoreOpen, saveMoreOpen } from '../workspaces';
import { leaveSettings } from '../settingsGuard';
import { isScratch, scratchGroups } from '../scratch';
import { newTerminal, startSession } from '../sessionActions';
import { withHint } from '../shortcuts';
import { archiveTask, deleteTask, hibernateTask } from '../taskActions';
import Kbd from './Kbd.vue';
import NotificationsView from './NotificationsView.vue';
import ServerBadge from './ServerBadge.vue';
import PrBadge from './PrBadge.vue';
import StatusIndicator from './StatusIndicator.vue';
import WorkspaceRail from './WorkspaceRail.vue';
import { DOCS_URL, installUpdate, updateLabel, updater } from '../updater';
import { serverOnline } from '../servers';
import type { Project, Task } from '../types';

const connected = computed(() => isConnected(state.node));
const nodeName = computed(() =>
  'hello' in state.node ? state.node.hello.hostname : 'This computer',
);
const badgeCount = computed(() => notificationBadgeCount(state));
const offlineLabel = computed(() => {
  switch (state.node.state) {
    case 'connecting':
      return 'starting…';
    case 'disconnected':
      return state.node.reason;
    case 'incompatible':
      return 'incompatible daemon';
    default:
      return '';
  }
});
const sortMode = ref<SortMode>(loadSortMode());
const query = ref('');
const searching = computed(() => query.value.trim() !== '');
const sidebarRows = computed(() =>
  sidebarGroups(state.projects, state.workspaces, state.activeWorkspace),
);
const grouped = computed(() =>
  groupProjects(sidebarRows.value, state.tasks, query.value, sortMode.value),
);
const online = (server: string) =>
  server === homeServer() ? connected.value : serverOnline(server);
// A remote-only row has nowhere to create a task while its server is offline.
const newTaskBlocked = (p: Project) => p.server !== homeServer() && !online(p.server);
// A row folds when all its servers' projects are folded, so expanding any member opens it.
const isCollapsed = (g: ProjectGroup) => g.members.every((p) => state.collapsed[keyOf(p)]);
const moreOpen = reactive<Record<number, boolean>>({});
const showIdle = computed(
  () => state.activeWorkspace !== null && !!moreOpen[state.activeWorkspace],
);
const rows = computed(() => [
  ...grouped.value.active,
  ...(grouped.value.idle.length ? ['more' as const] : []),
  ...(showIdle.value ? grouped.value.idle : []),
]);
function toggleMore() {
  if (state.activeWorkspace !== null) moreOpen[state.activeWorkspace] = !showIdle.value;
}
const terminals = computed(() => scratchGroups(state.tasks).flatMap((g) => g.tasks));
const renaming = ref<string | null>(null);
const renameText = ref('');
const vFocus = {
  mounted: (el: HTMLElement) => {
    el.focus();
    if (el instanceof HTMLInputElement) el.select();
  },
};

function startRename(t: Task) {
  renameText.value = t.title;
  renaming.value = keyOf(t);
}

function saveRename(t: Task) {
  const title = renameText.value.trim();
  renaming.value = null;
  if (title && title !== t.title) apiFor(t.server).renameTask(t.id, title).catch(report);
}

const now = ref(Date.now() / 1000);
let clock: ReturnType<typeof setInterval> | undefined;
const formatDate = (seconds: number) =>
  new Date(seconds * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
const report = (e: unknown) => toast(errorMessage(e));

function openIssue(url: string) {
  openUrl(url).catch(report);
}

onMounted(() => {
  Object.assign(state.collapsed, loadCollapsed());
  Object.assign(moreOpen, loadMoreOpen());
  clock = setInterval(() => (now.value = Date.now() / 1000), 60_000);
});
onUnmounted(() => clearInterval(clock));
watch(sortMode, saveSortMode);
watch(moreOpen, saveMoreOpen, { deep: true });

const SORT_LABELS: Record<SortMode, string> = {
  alphabetical: 'Alphabetical',
  activity: 'Activity',
  added: 'Last added',
};

function sortMenu(e: MouseEvent) {
  showMenu(
    e,
    (Object.keys(SORT_LABELS) as SortMode[]).map((mode) => ({
      label: SORT_LABELS[mode],
      checked: sortMode.value === mode,
      action: () => (sortMode.value = mode),
    })),
  );
}
watch(() => state.collapsed, saveCollapsed, { deep: true });

function toggle(g: ProjectGroup) {
  const fold = !isCollapsed(g);
  for (const key of g.members.map(keyOf)) {
    if (fold) state.collapsed[key] = true;
    else delete state.collapsed[key];
  }
}

function openTask(t: Task) {
  leaveSettings()
    .then((left) => {
      if (!left) return;
      state.projectPage = null;
      state.selectedTask = keyOf(t);
    })
    .catch(report);
}

function openProject(p: Project) {
  leaveSettings()
    .then((left) => {
      if (left) state.projectPage = keyOf(p);
    })
    .catch(report);
}

async function restartDaemon() {
  const confirmed = await ask(
    'Restart the asterism daemon? Running sessions may stop or be resumed.',
    {
      title: 'Restart daemon',
      kind: 'warning',
    },
  );
  if (confirmed) app.restartDaemon().catch(report);
}

async function removeProject(p: Project) {
  const confirmed = await ask(`Remove "${p.name}" from asterism?`, {
    title: 'Remove project',
    kind: 'warning',
  });
  if (confirmed) apiFor(p.server).removeProject(p.id).catch(report);
}

function nodeMenu(e: MouseEvent) {
  showMenu(e, [
    { label: 'Settings…', action: () => (state.settingsOpen = true) },
    ...(inTauri ? [{ label: 'Restart daemon', danger: true, action: restartDaemon }] : []),
  ]);
}

function projectMenu(e: MouseEvent, p: Project) {
  const offline = !online(p.server);
  showMenu(e, [
    { label: 'Open project page', action: () => openProject(p) },
    {
      label: 'New task…',
      disabled: newTaskBlocked(p),
      action: () => (state.newTaskFor = keyOf(p)),
    },
    {
      label: 'Refresh PR status',
      disabled: offline,
      action: () =>
        apiFor(p.server)
          .refreshPrs(p.id)
          .then((l) => applyPrList(state, p.server, l, p.id))
          .catch(report),
    },
    ...(inTauri && p.server === homeServer()
      ? [{ label: 'Reveal in file manager', action: () => revealItemInDir(p.path).catch(report) }]
      : []),
    { label: 'Remove project', danger: true, disabled: offline, action: () => removeProject(p) },
  ]);
}

function taskMenu(e: MouseEvent, t: Task) {
  const disabled = !online(t.server);
  const scratch = isScratch(t);
  showMenu(e, [
    ...agentsOf(state, t.server)
      .filter((a) => a.available)
      .map((a) => ({
        label: `New ${a.display_name || a.name} session`,
        disabled,
        action: () => startSession(keyOf(t), { type: 'agent', name: a.name }),
      })),
    { label: 'New shell', disabled, action: () => startSession(keyOf(t), { type: 'shell' }) },
    ...(scratch
      ? [{ label: 'Rename', disabled, action: () => startRename(t) }]
      : [
          ...(inTauri && t.server === homeServer()
            ? [
                {
                  label: 'Reveal worktree',
                  action: () => revealItemInDir(t.worktree_path).catch(report),
                },
              ]
            : []),
          {
            label: 'Copy branch name',
            action: () =>
              navigator.clipboard
                .writeText(t.branch)
                .then(() => toast(`Copied ${t.branch}`), report),
          },
        ]),
    { label: 'Hibernate task', disabled, action: () => hibernateTask(t) },
    { label: 'Archive task', disabled, action: () => archiveTask(t) },
    { label: 'Delete task', danger: true, disabled, action: () => deleteTask(t) },
  ]);
}
</script>

<template>
  <aside class="sidebar">
    <WorkspaceRail />
    <div class="sidebar-main">
      <div class="sidebar-scroll">
        <div class="row node-row" :class="{ offline: !connected }" @contextmenu="nodeMenu">
          <span class="name">{{ nodeName }}</span>
          <span v-if="!connected" class="muted offline-label" :title="offlineLabel">{{
            offlineLabel
          }}</span>
          <Button
            variant="ghost"
            size="sm"
            class="add"
            :class="{ active: state.notificationsOpen }"
            title="Notifications"
            :aria-label="badgeCount ? `Notifications (${badgeCount})` : 'Notifications'"
            :icon="Bell"
            :aria-pressed="state.notificationsOpen"
            @click="state.notificationsOpen = !state.notificationsOpen"
          >
            <span v-if="badgeCount" class="bell-count">{{ badgeCount }}</span>
          </Button>
          <Button
            variant="ghost"
            size="sm"
            :icon="ArrowDownUp"
            :title="`Sort: ${SORT_LABELS[sortMode]}`"
            aria-label="Sort projects and tasks"
            @click.stop="sortMenu"
          />
        </div>
        <NotificationsView v-if="state.notificationsOpen" :now="now" />
        <template v-else>
          <div class="search-wrap">
            <TextInput
              id="sidebar-search"
              v-model="query"
              class="search"
              type="search"
              placeholder="Search projects and tasks"
              aria-label="Search projects and tasks"
              @keydown.esc="query = ''"
            />
            <Kbd v-if="!query" action="search" class="search-kbd" />
          </div>
          <div class="row section-row">
            <span class="name section-name">Terminals</span>
            <Button
              variant="ghost"
              size="sm"
              :icon="Plus"
              :title="withHint('New terminal', 'newTerminal')"
              aria-label="New terminal"
              @click="newTerminal"
            />
          </div>
          <div
            v-for="t in terminals"
            :key="keyOf(t)"
            class="row task-row terminal-row"
            :class="{
              selected: state.selectedTask === keyOf(t),
              hibernated: taskStatus(state, keyOf(t)) === 'hibernated',
              offline: !online(t.server),
            }"
            @click="openTask(t)"
            @contextmenu="taskMenu($event, t)"
          >
            <div class="line">
              <TextInput
                v-if="renaming === keyOf(t)"
                v-model="renameText"
                v-focus
                class="rename"
                aria-label="Terminal name"
                @keydown.enter="saveRename(t)"
                @keydown.esc="renaming = null"
                @blur="renaming = null"
              />
              <span v-else class="name" @dblclick="startRename(t)">{{ t.title }}</span>
              <StatusIndicator :status="taskStatus(state, keyOf(t))" />
              <span
                class="age muted"
                :title="`${taskSessions(state, keyOf(t)).length} session(s) · Last activity ${formatDate(t.last_activity_at)}`"
              >
                {{ taskSessions(state, keyOf(t)).length }}
              </span>
            </div>
            <div v-if="t.server !== homeServer()" class="line meta">
              <ServerBadge :server="t.server" />
            </div>
          </div>
          <div class="row section-row">
            <span class="name section-name">Projects</span>
            <Button
              variant="ghost"
              size="sm"
              :icon="Plus"
              :title="withHint('Add project', 'newProject')"
              aria-label="Add project"
              @click="state.projectDialog = 'folder'"
            />
          </div>
          <template v-for="item in rows" :key="item === 'more' ? 'more' : item.key">
            <button
              v-if="item === 'more'"
              type="button"
              class="row more-row"
              :aria-expanded="showIdle"
              @click="toggleMore"
            >
              <ChevronDown v-if="showIdle" /><ChevronRight v-else />{{ grouped.idle.length }} more
              {{ grouped.idle.length === 1 ? 'project' : 'projects' }}
            </button>
            <div v-else class="project" :class="{ offline: !online(item.project.server) }">
              <div class="row project-row" @contextmenu="projectMenu($event, item.project)">
                <button
                  type="button"
                  class="disclosure"
                  :aria-expanded="!isCollapsed(item)"
                  :aria-label="
                    isCollapsed(item)
                      ? `Expand ${item.project.name}`
                      : `Collapse ${item.project.name}`
                  "
                  @click="toggle(item)"
                >
                  <ChevronRight v-if="isCollapsed(item) && !searching" /><ChevronDown v-else />
                </button>
                <span
                  class="name"
                  :class="{ current: state.projectPage === keyOf(item.project) }"
                  @click="openProject(item.project)"
                  >{{ item.project.name }}</span
                >
                <Button
                  variant="ghost"
                  size="sm"
                  class="hover-action"
                  :icon="Plus"
                  :title="withHint('New task', 'newTask')"
                  :disabled="newTaskBlocked(item.project)"
                  @click="state.newTaskFor = keyOf(item.project)"
                >
                  Task
                </Button>
              </div>
              <template v-if="searching || !isCollapsed(item)">
                <div
                  v-for="t in item.tasks"
                  :key="keyOf(t)"
                  class="row task-row"
                  :class="{
                    selected: state.selectedTask === keyOf(t),
                    hibernated: taskStatus(state, keyOf(t)) === 'hibernated',
                  }"
                  @click="openTask(t)"
                  @contextmenu="taskMenu($event, t)"
                >
                  <div class="line">
                    <span class="name">{{ t.title }}</span>
                    <StatusIndicator :status="taskStatus(state, keyOf(t))" />
                    <span
                      class="age muted"
                      :title="`Created ${formatDate(t.created_at)} · Last activity ${formatDate(t.last_activity_at)}`"
                    >
                      {{ relativeTime(t.last_activity_at, now) }}
                    </span>
                  </div>
                  <div
                    v-if="t.issue || state.prs[keyOf(t)] || t.server !== homeServer()"
                    class="line meta"
                  >
                    <a
                      v-if="t.issue"
                      class="issue-key muted"
                      :href="t.issue.url"
                      :title="t.issue.url"
                      @click.prevent.stop="openIssue(t.issue.url)"
                      >{{ t.issue.key }}</a
                    >
                    <PrBadge v-if="state.prs[keyOf(t)]" :pr="state.prs[keyOf(t)]!" />
                    <ServerBadge v-if="t.server !== homeServer()" :server="t.server" />
                  </div>
                </div>
              </template>
            </div>
          </template>
          <p v-if="searching && !rows.length" class="hint muted">No matches</p>
          <p v-if="connected && !sidebarRows.length" class="hint">
            Click + to add, clone or create a project.
          </p>
        </template>
      </div>
      <Button
        variant="ghost"
        class="settings-button"
        :class="{ active: state.settingsOpen }"
        :icon="Settings"
        @click="state.settingsOpen = true"
      >
        Settings<Kbd action="settings" />
      </Button>
      <div class="version-row">
        <Button
          variant="ghost"
          size="sm"
          class="docs-link"
          :icon="BookOpen"
          title="Open documentation"
          @click="openUrl(DOCS_URL).catch(report)"
        >
          Docs
        </Button>
        <div class="version-info">
          <Button
            v-if="updater.available"
            size="sm"
            :disabled="updater.installing"
            @click="installUpdate()"
          >
            {{ updateLabel() }}
          </Button>
          <span v-if="updater.current" class="muted">v{{ updater.current }}</span>
        </div>
      </div>
    </div>
  </aside>
</template>

<style scoped>
.sidebar {
  background: var(--panel);
  border-right: 1px solid var(--border);
  display: flex;
  min-height: 0;
}
.sidebar-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  min-height: 0;
}
.sidebar-scroll {
  flex: 1;
  overflow-y: auto;
  padding: 8px 6px;
}
.row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 4px 6px;
  border-radius: 6px;
  min-height: 28px;
}
.issue-key {
  flex: none;
  font-size: 11.5px;
  text-decoration: none;
}
.row .name {
  flex: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.node-row {
  font-weight: 600;
}
.project-row {
  margin-top: 8px;
  font-weight: 500;
}
.more-row {
  margin-top: 8px;
  width: 100%;
  justify-content: flex-start;
  border: 0;
  background: transparent;
  color: var(--muted);
}
.disclosure {
  border: 0;
  padding: 0 2px;
  background: transparent;
  width: 16px;
  color: var(--muted);
}
.project-row .name {
  cursor: pointer;
}
.project-row .name.current {
  font-weight: 600;
}
.task-row {
  flex-direction: column;
  align-items: stretch;
  gap: 1px;
  padding-left: 30px;
  cursor: default;
}
.task-row:hover,
.project-row:hover {
  background: var(--select);
}
.task-row.selected {
  background: var(--select);
}
.hover-action {
  visibility: hidden;
  font-size: 12px;
}
.row:hover .hover-action {
  visibility: visible;
}
.line {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}
.meta {
  font-size: 11.5px;
}
.terminal-row {
  padding-left: 12px;
}
.section-row {
  margin-top: 8px;
  font-weight: 500;
}
.section-name {
  color: var(--muted);
}
.rename {
  flex: 1;
  min-width: 0;
}
.task-row.hibernated .name {
  color: var(--muted);
}
.bell-count {
  position: absolute;
  top: -4px;
  right: -2px;
  font-size: 10px;
  line-height: 1;
  font-weight: 600;
  color: var(--waiting);
}
.add.active {
  color: var(--accent);
}
.add {
  position: relative;
  /* matches the icon-only siblings even though the count lives in the slot */
  padding: 4px;
}
.age {
  flex: none;
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}
.offline-label {
  flex-shrink: 1;
  min-width: 0;
  max-width: 50%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-weight: 400;
}
.offline {
  opacity: 0.55;
}
.hint {
  padding: 0 8px;
}
.search-wrap {
  position: relative;
}
.search-kbd {
  position: absolute;
  right: 8px;
  top: calc(50% + 2px);
  transform: translateY(-50%);
  pointer-events: none;
}
.search {
  width: 100%;
  margin: 6px 0 2px;
  box-sizing: border-box;
}
.settings-button {
  flex: none;
  margin: 0;
  padding: 8px 12px;
  width: 100%;
  text-align: left;
  border: 0;
  border-top: 1px solid var(--border);
  border-radius: 0;
}
.settings-button.active {
  background: var(--select);
}
.version-row {
  flex: none;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 2px 12px 8px;
  font-size: 12px;
}
.version-info {
  display: flex;
  align-items: center;
  gap: 8px;
}
.docs-link {
  color: var(--muted);
}
.docs-link:hover {
  color: var(--text);
}
</style>
