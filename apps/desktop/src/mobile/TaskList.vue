<script setup lang="ts">
import { Button, TextInput } from '@asterism-dev/lumen';
import { Plus } from '@lucide/vue';
import { computed, reactive, ref, watch } from 'vue';
import StatusIndicator from '../components/StatusIndicator.vue';
import { nativeMobile } from '../platform';
import { loadSortMode } from '../projects';
import { serverList, serverStatusLabel, type ServerConn } from '../servers';
import { keyOf } from '../serverKey';
import {
  homeWorkspaces,
  sessionTaskKey,
  state,
  switchWorkspace,
  taskStatus,
  waitingSessions,
} from '../store';
import { colorVar, loadMoreOpen, saveMoreOpen, waitingByWorkspace } from '../workspaces';
import { serverSections } from './serverGroups';
import { go, route } from './useRoute';

const query = ref('');
const sortMode = loadSortMode();
const waitingTasks = computed(() => new Set(waitingSessions(state).map(sessionTaskKey)));
// On native there is no home server, so no chips: a remote workspace would filter everything out.
const chips = computed(() => homeWorkspaces(state));
const waitingCounts = computed(() =>
  waitingByWorkspace(state.projects, state.workspaces, state.tasks, waitingSessions(state)),
);
const openByWorkspace = reactive<Record<number, boolean>>(loadMoreOpen());
const moreOpen = computed(
  () => state.activeWorkspace !== null && !!openByWorkspace[state.activeWorkspace],
);
function toggleMore() {
  if (state.activeWorkspace !== null) openByWorkspace[state.activeWorkspace] = !moreOpen.value;
}
watch(openByWorkspace, saveMoreOpen, { deep: true });
const sections = computed(() =>
  serverSections(
    serverList(),
    state.projects,
    state.workspaces,
    state.activeWorkspace,
    state.tasks,
    query.value,
    sortMode,
  ),
);
const idle = computed(() => sections.value.flatMap((s) => s.idle));
const nothingFound = computed(() =>
  sections.value.every((s) => !s.active.length && !s.idle.length && !s.terminals.length),
);
const selected = computed(() => (route.value.name === 'task' ? route.value.taskKey : null));
const offlineLabel = (online: boolean, c: ServerConn) =>
  online ? '' : ` · ${serverStatusLabel(c)}`;
</script>

<template>
  <nav class="task-list">
    <div v-if="chips.length > 1" class="workspaces">
      <Button
        v-for="w in chips"
        :key="w.id"
        type="button"
        class="chip"
        :class="{ active: state.activeWorkspace === w.id }"
        :aria-pressed="state.activeWorkspace === w.id"
        @click="switchWorkspace(state, w.id)"
      >
        <span v-if="w.color" class="dot" :style="{ background: colorVar(w.color) }" />
        {{ w.name }}
        <span v-if="state.activeWorkspace !== w.id && waitingCounts[w.id]" class="badge">
          {{ waitingCounts[w.id] }}<span class="sr-only"> waiting</span>
        </span>
      </Button>
    </div>
    <TextInput
      v-model="query"
      type="search"
      placeholder="Search projects and tasks"
      class="search"
    />
    <div v-for="sec in sections" :key="sec.server.entry.id" :class="{ offline: !sec.online }">
      <h3 v-if="sections.length > 1 || nativeMobile" class="server">
        {{ sec.server.entry.name }}{{ offlineLabel(sec.online, sec.server) }}
      </h3>
      <section v-if="sec.terminals.length">
        <header>
          <h2>Terminals</h2>
        </header>
        <button
          v-for="t in sec.terminals"
          :key="keyOf(t)"
          class="task"
          :class="{
            selected: keyOf(t) === selected,
            waiting: sec.online && waitingTasks.has(keyOf(t)),
          }"
          @click="go({ name: 'task', taskKey: keyOf(t), tab: 'sessions', sessionId: null })"
        >
          <span class="status"
            ><StatusIndicator :status="sec.online ? taskStatus(state, keyOf(t)) : null"
          /></span>
          <span class="title">{{ t.title }}</span>
        </button>
      </section>
      <section v-for="g in sec.active" :key="keyOf(g.project)">
        <header>
          <h2>{{ g.project.name }}</h2>
          <Button
            variant="ghost"
            :icon="Plus"
            aria-label="New task"
            @click="state.newTaskFor = keyOf(g.project)"
          />
        </header>
        <button
          v-for="t in g.tasks"
          :key="keyOf(t)"
          class="task"
          :class="{
            selected: keyOf(t) === selected,
            waiting: sec.online && waitingTasks.has(keyOf(t)),
          }"
          @click="go({ name: 'task', taskKey: keyOf(t), tab: 'sessions', sessionId: null })"
        >
          <span class="status"
            ><StatusIndicator :status="sec.online ? taskStatus(state, keyOf(t)) : null"
          /></span>
          <span class="title">{{ t.title }}</span>
        </button>
        <p v-if="!g.tasks.length" class="empty">No tasks</p>
      </section>
    </div>
    <button
      v-if="idle.length"
      type="button"
      class="more"
      :aria-expanded="moreOpen"
      @click="toggleMore"
    >
      <span aria-hidden="true">{{ moreOpen ? '⌄' : '›' }}</span> {{ idle.length }} more
      {{ idle.length === 1 ? 'project' : 'projects' }}
    </button>
    <template v-if="moreOpen">
      <section v-for="g in idle" :key="keyOf(g.project)">
        <header>
          <h2>{{ g.project.name }}</h2>
          <Button
            variant="ghost"
            :icon="Plus"
            aria-label="New task"
            @click="state.newTaskFor = keyOf(g.project)"
          />
        </header>
      </section>
    </template>
    <p v-if="nothingFound" class="empty">Nothing found</p>
  </nav>
</template>

<style scoped>
.task-list {
  overflow-y: auto;
  height: 100%;
  padding: 8px;
}
.workspaces {
  display: flex;
  gap: 8px;
  overflow-x: auto;
  margin-bottom: 8px;
}
.chip {
  flex: none;
  gap: 6px;
  padding: 0 14px;
  border-radius: 22px;
  white-space: nowrap;
}
.chip.active {
  background: var(--select);
}
.badge {
  background: var(--waiting);
  color: #1d1f27;
  padding: 0 6px;
  border-radius: 10px;
  font-size: 12px;
}
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip: rect(0 0 0 0);
}
.search {
  margin-bottom: 8px;
}
header {
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.offline {
  opacity: 0.5;
}
h3.server {
  margin: 8px 0 4px;
  font-size: 12px;
  opacity: 0.6;
}
h2 {
  font-size: 13px;
  text-transform: uppercase;
  opacity: 0.7;
}
.dot {
  display: inline-block;
  width: 8px;
  height: 8px;
  border-radius: 50%;
  margin-right: 6px;
}
.more {
  width: 100%;
  min-height: 44px;
  justify-content: flex-start;
  text-align: left;
  border: none;
  background: none;
  opacity: 0.7;
}
.task {
  display: flex;
  justify-content: flex-start;
  align-items: center;
  gap: 8px;
  width: 100%;
  min-height: 44px;
  text-align: left;
  border: none;
  background: none;
}
.status {
  display: inline-flex;
  justify-content: center;
  flex: none;
  width: 14px;
}
.task.selected {
  background: var(--select);
}
.task.waiting .title {
  font-weight: 600;
}
.title {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>
