<script setup lang="ts">
import { Button, Checkbox, Field, Select, TextInput } from '@asterism-dev/lumen';
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue';
import { api, errorMessage } from '../api';
import { activityFor } from '../activity';
import { sourceOwnerRepo, targetPath } from '../projects';
import { entityKey, homeServer } from '../serverKey';
import { homeWorkspaces, state, toast } from '../store';
import ActivitySteps from './ActivitySteps.vue';
import Kbd from './Kbd.vue';
import type { ForgeInfo, ForgeRepo, ForgeStatus } from '../types';

const props = defineProps<{ workspaceId: number | null }>();
const emit = defineEmits<{ close: []; busy: [boolean] }>();

const source = ref('');
const initialize = ref(true);
const forges = ref<ForgeInfo[]>([]);
const forge = ref('');
const status = ref<ForgeStatus | null>(null);
const owner = ref('');
const repos = ref<ForgeRepo[]>([]);
const filter = ref('');
const defaultRepos = ref('');
const reposRoot = computed(
  () => homeWorkspaces(state).find((w) => w.id === props.workspaceId)?.repos || defaultRepos.value,
);
const error = ref<string | null>(null);
const busy = ref(false);
const input = ref<InstanceType<typeof TextInput>>();
const token = ref('');
const activity = computed(() => activityFor(state.activities, token.value));
let closed = false;
onUnmounted(() => (closed = true));

const owners = computed(() =>
  status.value?.account ? [status.value.account, ...status.value.owners] : [],
);
const forgeOptions = computed(() =>
  forges.value.map((f) => ({ value: f.id, label: f.display_name })),
);
const ownerOptions = computed(() => owners.value.map((o) => ({ value: o, label: o })));
const forgeName = computed(
  () => forges.value.find((f) => f.id === forge.value)?.display_name ?? 'remote',
);
const parsed = computed(() => sourceOwnerRepo(source.value));
const preview = computed(() =>
  parsed.value && reposRoot.value
    ? targetPath(reposRoot.value, parsed.value.owner, parsed.value.repo)
    : '',
);
const shown = computed(() => {
  const needle = filter.value.trim().toLowerCase();
  return repos.value.filter(
    (r) => !needle || `${r.owner}/${r.name}`.toLowerCase().includes(needle),
  );
});

async function loadRepos() {
  repos.value = [];
  error.value = null;
  const [f, o] = [forge.value, owner.value];
  if (!f || !o) return;
  try {
    const list = await api.forgeRepos(f, o);
    if (forge.value === f && owner.value === o) repos.value = list;
  } catch (e) {
    if (forge.value === f && owner.value === o) error.value = errorMessage(e);
  }
}

async function loadStatus() {
  status.value = null;
  owner.value = '';
  repos.value = [];
  const f = forge.value;
  if (!f) return;
  try {
    const next = await api.forgeStatus(f);
    if (forge.value !== f) return;
    status.value = next;
    owner.value = next.account ?? '';
  } catch (e) {
    if (forge.value === f) error.value = errorMessage(e);
  }
}

onMounted(async () => {
  input.value?.$el.focus();
  try {
    const [list, config] = await Promise.all([api.forges(), api.nodeConfig()]);
    forges.value = list;
    defaultRepos.value = config.config.paths.repos;
    forge.value = list[0]?.id ?? '';
  } catch (e) {
    error.value = errorMessage(e);
  }
});

watch(forge, loadStatus);
watch(owner, loadRepos);

async function clone() {
  if (!parsed.value) {
    error.value = 'Enter owner/repo or a git URL.';
    return;
  }
  busy.value = true;
  error.value = null;
  const { owner: o, repo: r } = parsed.value;
  token.value = crypto.randomUUID();
  try {
    const project = await api.cloneProject(
      source.value.trim(),
      forge.value || undefined,
      props.workspaceId ?? undefined,
      token.value,
    );
    // The clone already succeeded, so an init failure must not leave the form retrying it.
    const init = initialize.value
      ? await api
          .initializeProject(project.id)
          .catch((e) => ({ initialized: false, remote_error: errorMessage(e) }))
      : null;
    if (closed) return;
    delete state.collapsed[entityKey(homeServer(), project.id)];
    toast(
      init?.remote_error
        ? `Cloned ${o}/${r}; initialization incomplete: ${init.remote_error}`
        : init?.initialized
          ? `Cloned ${o}/${r} and created an initial commit`
          : `Cloned ${o}/${r}`,
    );
    emit('close');
  } catch (e) {
    if (!closed) error.value = errorMessage(e);
  } finally {
    busy.value = false;
    if (error.value && !closed) {
      await nextTick();
      input.value?.$el.focus();
    }
  }
}
watch(busy, (b) => emit('busy', b));
</script>

<template>
  <form class="add-form" @submit.prevent="clone">
    <Field label="Repository">
      <TextInput
        ref="input"
        v-model="source"
        placeholder="owner/repo or https://… / git@…"
        spellcheck="false"
        :disabled="busy"
      />
    </Field>
    <p v-if="preview" class="muted mono">→ {{ preview }}</p>
    <Field v-if="forges.length > 1" label="Forge">
      <Select v-model="forge" :options="forgeOptions" :disabled="busy" />
    </Field>
    <template v-if="status?.authenticated">
      <Field label="Browse">
        <Select v-model="owner" :options="ownerOptions" :disabled="busy" />
      </Field>
      <TextInput
        v-model="filter"
        placeholder="Filter repositories"
        aria-label="Filter repositories"
        :disabled="busy"
        @keydown.enter.prevent
      />
      <ul class="repo-list">
        <li v-for="r in shown" :key="`${r.owner}/${r.name}`">
          <button type="button" :disabled="busy" @click="source = `${r.owner}/${r.name}`">
            {{ r.owner }}/{{ r.name }} <span v-if="r.private" class="muted">private</span>
            <span v-if="r.description" class="muted">— {{ r.description }}</span>
          </button>
        </li>
      </ul>
    </template>
    <p v-else-if="status" class="muted">
      {{ status.error ?? `${forgeName} is not available` }} — you can still clone by URL.
    </p>
    <Checkbox v-model="initialize" :disabled="busy">
      Initialize repository
      <span class="muted">— commit a README and push it if the repository is empty</span>
    </Checkbox>
    <ActivitySteps v-if="activity && (busy || error)" :steps="activity.steps" />
    <p v-if="error" class="error">{{ error }}</p>
    <div class="actions">
      <Button :disabled="busy" @click="emit('close')">Cancel</Button>
      <Button type="submit" :disabled="busy">
        {{ busy ? 'Cloning…' : 'Clone' }}<Kbd v-if="!busy" action="confirm" />
      </Button>
    </div>
  </form>
</template>

<style scoped>
.actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}
</style>
