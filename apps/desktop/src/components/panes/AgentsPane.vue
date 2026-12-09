<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue';
import { buildTree, formatDuration, type SubagentNode } from '../../agentTree';
import { keyOf } from '../../serverKey';
import { loadSubagents, selectSession, state, taskSessions } from '../../store';
import StatusIndicator from '../StatusIndicator.vue';

defineProps<{ params: unknown }>();

const sessions = computed(() =>
  state.selectedTask === null ? [] : taskSessions(state, state.selectedTask),
);
const tree = computed(() =>
  buildTree(sessions.value.map((s) => ({ ...s, subagents: state.subagents[keyOf(s)] ?? [] }))),
);
const now = ref(Date.now() / 1000);
const timer = setInterval(() => (now.value = Date.now() / 1000), 1000);
onUnmounted(() => clearInterval(timer));

watch(
  () => sessions.value.map(keyOf).join(),
  () => sessions.value.forEach((s) => loadSubagents(keyOf(s)).catch(() => {})),
  { immediate: true },
);

function rows(nodes: SubagentNode[], depth = 0): { node: SubagentNode; depth: number }[] {
  return nodes.flatMap((node) => [{ node, depth }, ...rows(node.children, depth + 1)]);
}
function focus(id: number) {
  const session = sessions.value.find((s) => s.id === id);
  if (session) selectSession(state, session);
}
const elapsed = (n: SubagentNode) => formatDuration((n.ended_at ?? now.value) - n.started_at);
</script>

<template>
  <div class="pane agents">
    <p v-if="!tree.length" class="empty">No sessions in this task.</p>
    <ul v-else class="tree">
      <li v-for="s in tree" :key="s.id">
        <div class="row session" @click="focus(s.id)">
          <StatusIndicator :status="s.status" show-all />
          <span>{{ s.label }}</span>
        </div>
        <ul v-if="s.running.length">
          <li v-for="r in rows(s.running)" :key="r.node.id">
            <div class="row" :style="{ paddingLeft: `${(r.depth + 1) * 14}px` }">
              <span class="dot" :class="r.node.status" />
              <span class="kind">{{ r.node.kind || 'agent' }}</span>
              <span>{{ r.node.description }}</span>
              <span class="time">{{ elapsed(r.node) }}</span>
            </div>
          </li>
        </ul>
        <details v-if="s.finished.length">
          <summary>{{ s.finished.length }} finished</summary>
          <ul>
            <li v-for="r in rows(s.finished)" :key="r.node.id">
              <div class="row" :style="{ paddingLeft: `${(r.depth + 1) * 14}px` }">
                <span class="dot" :class="r.node.status" />
                <span class="kind">{{ r.node.kind || 'agent' }}</span>
                <span>{{ r.node.description }}</span>
                <span class="time">{{ elapsed(r.node) }}</span>
              </div>
            </li>
          </ul>
        </details>
      </li>
    </ul>
  </div>
</template>

<style scoped>
.agents {
  overflow-y: auto;
  padding: 8px 12px;
  font-size: 13px;
}
.tree,
.tree ul {
  list-style: none;
  margin: 0;
  padding: 0;
}
.row {
  display: flex;
  gap: 6px;
  align-items: center;
  padding: 2px 0;
}
.session {
  cursor: pointer;
  font-weight: 600;
}
.session:hover {
  color: var(--accent);
}
.dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  flex: none;
  background: var(--muted);
}
.running {
  background: var(--accent);
}
.failed {
  background: var(--danger);
}
.kind {
  color: var(--muted);
}
.time {
  margin-left: auto;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}
summary {
  color: var(--muted);
  cursor: pointer;
  padding: 2px 0 2px 14px;
}
</style>
