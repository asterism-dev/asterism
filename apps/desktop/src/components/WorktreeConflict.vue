<script setup lang="ts">
import { Button, SegmentedControl, Switch } from '@asterism-dev/lumen';
import { computed, ref } from 'vue';
import { TriangleAlert } from '@lucide/vue';
import { apiFor, errorMessage } from '../api';
import { entityKey } from '../serverKey';
import { floatKey, workspaceKey } from '../dock/model';
import { remove } from '../dock/storage';
import type { TaskDeleteCheck, WorktreeTask } from '../types';
import { replaceBlocked, type ConflictChoice, type WorktreeConflict } from '../worktreeConflict';

const props = defineProps<{ server: string; conflict: WorktreeConflict }>();
const choice = defineModel<ConflictChoice>({ required: true });
const emit = defineEmits<{ deleted: [] }>();

const blocked = computed(() => replaceBlocked(props.conflict));
const pending = ref<WorktreeTask | null>(null);
const check = ref<TaskDeleteCheck | null>(null);
const deleteBranch = ref(false);
const error = ref<string | null>(null);

const label = (c: ConflictChoice) =>
  c === 'reuse'
    ? 'Reuse'
    : c === 'suffix'
      ? `Create additional (${props.conflict.suffixed ?? '—'})`
      : 'Replace';
const options = computed(() =>
  props.conflict.choices.map((c) => ({
    value: c,
    label: label(c),
    disabled: c === 'replace' && blocked.value,
    title: c === 'replace' && blocked.value ? 'Delete the task using it first' : undefined,
  })),
);

async function startDelete(task: WorktreeTask) {
  pending.value = task;
  check.value = null;
  deleteBranch.value = false;
  error.value = null;
  try {
    check.value = await apiFor(props.server).deleteCheck(task.id);
  } catch (e) {
    error.value = errorMessage(e);
  }
}

async function confirmDelete() {
  const task = pending.value;
  if (!task) return;
  try {
    await apiFor(props.server).deleteTask(task.id, deleteBranch.value);
    remove(workspaceKey(entityKey(props.server, task.id)));
    remove(floatKey(entityKey(props.server, task.id)));
    pending.value = null;
    emit('deleted');
  } catch (e) {
    error.value = errorMessage(e);
  }
}
</script>

<template>
  <div class="conflict">
    <p class="title">
      <TriangleAlert :size="14" />
      {{ conflict.worktree ? 'Worktree' : 'Branch' }}
      <span class="mono">{{ conflict.name }}</span> already exists
    </p>
    <SegmentedControl
      v-model="choice"
      :options="options"
      size="sm"
      aria-label="Existing worktree"
    />
    <p v-if="choice === 'replace'" class="warning">
      Discards uncommitted changes and local commits in {{ conflict.name }}.
    </p>
    <ul v-if="conflict.worktree?.tasks.length" class="owners">
      <li v-for="t in conflict.worktree.tasks" :key="t.id">
        <div class="row">
          <span
            >Belongs to <strong>{{ t.title }}</strong> ·
            {{ t.archived ? 'archived' : 'active' }}</span
          >
          <Button v-if="pending?.id !== t.id" variant="danger" @click="startDelete(t)">
            Delete task
          </Button>
        </div>
        <div v-if="pending?.id === t.id" class="confirm">
          <p v-if="!check && !error" class="muted">Checking…</p>
          <template v-if="check">
            <p v-if="check.shared_with.length" class="muted">
              The worktree stays: {{ check.shared_with.length }} other task(s) use it.
            </p>
            <p v-else-if="check.dirty" class="warning">Uncommitted changes will be lost.</p>
            <Switch v-if="check.branch_exists && !check.shared_with.length" v-model="deleteBranch">
              Also delete branch <span class="mono">{{ check.branch }}</span>
              <span v-if="check.unmerged_commits" class="warning"
                >({{ check.unmerged_commits }} unmerged commit(s))</span
              >
            </Switch>
            <div class="row">
              <Button @click="pending = null">Cancel</Button>
              <Button variant="danger" @click="confirmDelete">Delete</Button>
            </div>
          </template>
        </div>
      </li>
    </ul>
    <p v-if="error" class="error">{{ error }}</p>
  </div>
</template>

<style scoped>
.conflict {
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 8px;
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-size: 12px;
}
.conflict p {
  margin: 0;
}
.title {
  display: flex;
  align-items: center;
  gap: 6px;
}
.warning {
  color: var(--danger);
}
.owners {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.confirm {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding-left: 8px;
}
</style>
