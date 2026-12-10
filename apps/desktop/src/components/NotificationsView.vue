<script setup lang="ts">
import { Button, StatusDot } from '@asterism-dev/lumen';
import { ArrowLeft } from '@lucide/vue';
import { computed } from 'vue';
import { apiFor, errorMessage } from '../api';
import { entityKey, homeServer, keyOf } from '../serverKey';
import { relativeTime } from '../projects';
import { leaveSettings } from '../settingsGuard';
import {
  findSession,
  historyNotifications,
  notificationTarget,
  selectSession,
  sessionLabel,
  state,
  taskSessions,
  toast,
  waitingNotifications,
} from '../store';
import type { NotificationEntry } from '../types';
import ServerBadge from './ServerBadge.vue';

defineProps<{ now: number }>();

const report = (e: unknown) => toast(errorMessage(e));
const waiting = computed(() => waitingNotifications(state));
const history = computed(() => historyNotifications(state));
const hasUnread = computed(() => history.value.some((n) => n.read_at === null));
const groups = computed(() =>
  [
    { title: 'Waiting for you', entries: waiting.value },
    { title: 'History', entries: history.value },
  ].filter((g) => g.entries.length),
);

function detail(n: NotificationEntry): string {
  const session =
    n.session_id === null ? undefined : findSession(state, entityKey(n.server, n.session_id));
  const multiple =
    n.task_id !== null && taskSessions(state, entityKey(n.server, n.task_id)).length > 1;
  return [n.project_name, multiple && session ? sessionLabel(session) : null]
    .filter(Boolean)
    .join(' · ');
}

function open(n: NotificationEntry) {
  const target = notificationTarget(state, n);
  if (!target) return;
  // Waiting entries are never read; resolving them already set read_at.
  if (n.read_at === null && n.kind !== 'waiting')
    apiFor(n.server).readNotification(n.id).catch(report);
  leaveSettings()
    .then((left) => {
      if (!left) return;
      if ('session' in target) selectSession(state, target.session);
      else {
        state.projectPage = null;
        state.selectedTask = target.taskKey;
      }
    })
    .catch(report);
}

function readAll() {
  const servers = new Set(history.value.filter((n) => n.read_at === null).map((n) => n.server));
  for (const server of servers) apiFor(server).readAllNotifications().catch(report);
}
</script>

<template>
  <div class="notifications">
    <div class="row header">
      <Button
        variant="ghost"
        size="sm"
        :icon="ArrowLeft"
        aria-label="Back to projects"
        @click="state.notificationsOpen = false"
      />
      <span class="name">Notifications</span>
      <Button v-if="hasUnread" variant="ghost" size="sm" class="link" @click="readAll">
        Mark all read
      </Button>
    </div>
    <p v-if="!groups.length" class="hint muted">Nothing here.</p>
    <section v-for="g in groups" :key="g.title">
      <div class="group muted">{{ g.title }}</div>
      <div
        v-for="n in g.entries"
        :key="keyOf(n)"
        class="entry"
        :class="{
          resolved: n.resolved_at !== null,
          unread: n.read_at === null && n.kind !== 'waiting',
          inert: !notificationTarget(state, n),
        }"
        @click="open(n)"
      >
        <StatusDot class="dot" :tone="n.kind === 'waiting' ? 'waiting' : 'accent'" />
        <div class="text">
          <div class="title">{{ n.task_title ?? 'Unknown task' }}</div>
          <div class="muted">
            {{ detail(n) }}
            <ServerBadge v-if="n.server !== homeServer()" :server="n.server" />
          </div>
        </div>
        <span class="age muted">{{ relativeTime(n.created_at, now) }}</span>
      </div>
    </section>
  </div>
</template>

<style scoped>
.header .name {
  font-weight: 600;
}
.link {
  font-size: 12px;
}
.group {
  font-size: 11px;
  text-transform: uppercase;
  padding: 10px 6px 4px;
}
.entry {
  display: flex;
  gap: 8px;
  padding: 6px;
  border-radius: 6px;
  cursor: pointer;
}
.entry:hover {
  background: var(--select);
}
.entry.inert {
  cursor: default;
}
.entry.inert:hover {
  background: none;
}
.entry.resolved {
  opacity: 0.4;
}
.entry.unread .title {
  font-weight: 600;
}
.dot {
  margin-top: 5px;
}
.text {
  flex: 1;
  min-width: 0;
}
.text > div {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.text .muted {
  font-size: 12px;
}
.age {
  flex: none;
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}
.hint {
  padding: 6px;
}
</style>
