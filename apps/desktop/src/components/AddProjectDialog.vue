<script setup lang="ts">
import { Button, Dialog, Field, SegmentedControl, Select } from '@asterism-dev/lumen';
import { open } from '@tauri-apps/plugin-dialog';
import { computed, onMounted, onUnmounted, ref } from 'vue';
import { activityFor } from '../activity';
import { apiFor, errorMessage } from '../api';
import { entityKey, homeServer, keyOf, withServer } from '../serverKey';
import type { Project } from '../types';
import { matchAction } from '../shortcuts';
import { homeWorkspaces, state, type ProjectDialogTab } from '../store';
import ActivitySteps from './ActivitySteps.vue';
import CloneForm from './CloneForm.vue';
import CreateRepoForm from './CreateRepoForm.vue';
import Kbd from './Kbd.vue';

const TABS: { value: ProjectDialogTab; label: string }[] = [
  { value: 'folder', label: 'Add folder' },
  { value: 'clone', label: 'Clone repository' },
  { value: 'create', label: 'New repository' },
];

const workspaceId = ref<number | null>(state.activeWorkspace);
const existing = ref<Project | null>(null);
const existingIn = computed(
  () =>
    homeWorkspaces(state).find((w) => w.id === existing.value?.workspace_id)?.name ??
    'another workspace',
);
const workspaceOptions = computed(() =>
  homeWorkspaces(state).map((w) => ({ value: w.id, label: w.name })),
);
const tabOptions = computed(() =>
  TABS.map((t) => ({ ...t, disabled: busy.value && state.projectDialog !== t.value })),
);
const chosenName = computed(
  () => homeWorkspaces(state).find((w) => w.id === workspaceId.value)?.name,
);
const busy = ref(false);
const token = ref('');
const activity = computed(() => activityFor(state.activities, token.value));
const error = ref<string | null>(null);
const chooseButton = ref<InstanceType<typeof Button>>();
const form = ref<InstanceType<typeof CloneForm> | InstanceType<typeof CreateRepoForm>>();
let closed = false;

// On window, like NewTaskDialog: WebKit doesn't focus clicked buttons, so focus often sits on body.
function onKey(e: KeyboardEvent) {
  if (matchAction(e) !== 'confirm' || busy.value) return;
  e.preventDefault();
  if (existing.value) return;
  if (state.projectDialog === 'folder') void chooseFolder();
  // Clicking (not requestSubmit) respects the button's disabled state and works on Safari 15.
  else form.value?.$el.querySelector('button[type="submit"]')?.click();
}

onMounted(() => {
  chooseButton.value?.$el.focus();
  window.addEventListener('keydown', onKey);
});
onUnmounted(() => {
  closed = true;
  window.removeEventListener('keydown', onKey);
});

function close() {
  state.projectDialog = null;
}

function select(tab: ProjectDialogTab) {
  if (busy.value) return;
  existing.value = null;
  error.value = null;
  state.projectDialog = tab;
}

async function resolveExisting(action: 'move' | 'clone') {
  if (!existing.value || workspaceId.value === null) return;
  busy.value = true;
  error.value = null;
  try {
    token.value = crypto.randomUUID();
    const { server, id } = existing.value;
    const project =
      action === 'move'
        ? await apiFor(server).moveProject(id, workspaceId.value)
        : await apiFor(server).cloneCopy(id, workspaceId.value, token.value);
    if (closed) return;
    delete state.collapsed[entityKey(server, project.id)];
    state.projectDialog = null;
  } catch (e) {
    if (!closed) error.value = errorMessage(e);
  } finally {
    busy.value = false;
  }
}

async function chooseFolder() {
  error.value = null;
  const path = await open({ directory: true, multiple: false });
  if (typeof path !== 'string') return;
  busy.value = true;
  try {
    // New projects go to the home server.
    const server = homeServer();
    const project = withServer(
      server,
      await apiFor(server).addProject(path, workspaceId.value ?? undefined),
    );
    delete state.collapsed[keyOf(project)];
    // The daemon returns an already-known project unchanged, so a mismatch means it lives elsewhere.
    if (workspaceId.value !== null && project.workspace_id !== workspaceId.value)
      existing.value = project;
    else state.projectDialog = null;
  } catch (e) {
    error.value = errorMessage(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <Dialog :open="true" title="Add project" @update:open="(o) => !o && close()">
    <Field label="Workspace">
      <Select
        v-model="workspaceId"
        :options="workspaceOptions"
        placeholder="Choose workspace"
        :disabled="busy"
      />
    </Field>
    <SegmentedControl
      :model-value="state.projectDialog ?? 'folder'"
      :options="tabOptions"
      class="tabs"
      aria-label="Add project"
      @update:model-value="select"
    />
    <div v-if="state.projectDialog === 'folder' && existing" class="add-form">
      <p>{{ existing.name }} is already in {{ existingIn }}.</p>
      <ActivitySteps v-if="activity && (busy || error)" :steps="activity.steps" />
      <p v-if="error" class="error">{{ error }}</p>
      <div class="actions">
        <Button :disabled="busy" @click="close">Cancel</Button>
        <Button :disabled="busy" @click="resolveExisting('clone')">Create a second clone</Button>
        <Button variant="accent" :disabled="busy" @click="resolveExisting('move')">
          Move to {{ chosenName }}
        </Button>
      </div>
    </div>
    <div v-else-if="state.projectDialog === 'folder'" class="add-form">
      <p class="muted">Add a git repository that already exists on this computer.</p>
      <p v-if="error" class="error">{{ error }}</p>
      <div class="actions">
        <Button :disabled="busy" @click="close">Cancel</Button>
        <Button ref="chooseButton" variant="accent" :disabled="busy" @click="chooseFolder">
          {{ busy ? 'Adding…' : 'Choose folder…' }}<Kbd v-if="!busy" action="confirm" />
        </Button>
      </div>
    </div>
    <CloneForm
      v-else-if="state.projectDialog === 'clone'"
      ref="form"
      :workspace-id="workspaceId"
      @busy="busy = $event"
      @close="state.projectDialog = null"
    />
    <CreateRepoForm
      v-else
      ref="form"
      :workspace-id="workspaceId"
      @busy="busy = $event"
      @close="state.projectDialog = null"
    />
  </Dialog>
</template>

<style scoped>
.tabs :deep(button) {
  flex: 1;
}
.actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}
</style>
