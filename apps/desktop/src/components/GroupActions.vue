<script setup lang="ts">
import { Button } from '@asterism-dev/lumen';
import type { DockviewApi, IDockviewGroupPanel } from 'dockview-vue';
import { Plus } from '@lucide/vue';
import { addTool, paneState } from '../dock/main';
import type { ToolPane } from '../dock/model';
import { isScratch } from '../scratch';
import { newSessionMenu } from '../sessionActions';
import { findTask, state } from '../store';

const props = defineProps<{ params: { group: IDockviewGroupPanel; containerApi: DockviewApi } }>();
const TOOLS: { pane: ToolPane; label: string }[] = [
  { pane: 'diff', label: 'Review' },
  { pane: 'activity', label: 'Resources' },
  { pane: 'agents', label: 'Agents' },
];

function open(e: MouseEvent) {
  const taskKey = state.selectedTask;
  if (taskKey === null) return;
  const { group, containerApi } = props.params;
  const task = findTask(state, taskKey);
  // A scratch area has no repo, so the review pane would only fail.
  const scratch = !!task && isScratch(task);
  const closedTools = TOOLS.filter(
    (t) => paneState(t.pane) === 'closed' && !(scratch && t.pane === 'diff'),
  ).map((t) => ({
    label: t.label,
    action: () => addTool(containerApi, t.pane, { group: group.id }),
  }));
  newSessionMenu(e, taskKey, group.id, closedTools, group.api.location.type === 'floating');
}
</script>

<template>
  <Button
    variant="ghost"
    size="sm"
    class="new-session"
    :icon="Plus"
    title="New tab"
    aria-label="New tab"
    @pointerdown.stop
    @click.stop="open"
  />
</template>

<style scoped>
.new-session {
  height: 100%;
  color: var(--muted);
}
.new-session:hover {
  color: var(--text);
}
</style>
