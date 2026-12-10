<script setup lang="ts">
import { Button, Field, TextInput, Textarea } from '@asterism-dev/lumen';
import { computed, ref, watch } from 'vue';
import { apiFor, errorMessage } from '../api';
import { customAgentForm, customAgentFrom, type CustomAgentForm } from '../settingsForm';
import { state } from '../store';
import type { CustomAgent } from '../types';

// An existing agent keeps its id; a new one picks it here.
const props = defineProps<{ server: string; id: string; agent: CustomAgent; existing?: boolean }>();
const emit = defineEmits<{ saved: [id: string]; cancel: [] }>();

const agentId = ref(props.id);
const form = ref<CustomAgentForm>(customAgentForm(props.agent));
const saved = JSON.stringify([props.id, customAgentForm(props.agent)]);
const dirty = computed(() => JSON.stringify([agentId.value, form.value]) !== saved);
const error = ref<string | null>(null);
const saving = ref(false);

watch(
  dirty,
  (value) => {
    state.settingsDirty = value;
  },
  { immediate: true },
);

async function save() {
  saving.value = true;
  try {
    await apiFor(props.server).setCustomAgent(
      agentId.value.trim(),
      customAgentFrom(form.value),
      props.existing,
    );
    error.value = null;
    emit('saved', agentId.value.trim());
  } catch (e) {
    error.value = errorMessage(e);
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <form class="add-form" @submit.prevent="save">
    <Field label="Id" hint="Identifies the agent in config.toml.">
      <TextInput v-model="agentId" :disabled="existing" spellcheck="false" placeholder="opencode" />
    </Field>
    <Field label="Display name">
      <TextInput v-model="form.displayName" placeholder="OpenCode" />
    </Field>
    <Field label="Binary" hint="Executable to launch.">
      <TextInput v-model="form.binary" spellcheck="false" placeholder="opencode" />
    </Field>
    <Field label="Start" hint="Command template, one token per line, e.g. {binary} and {args...}.">
      <Textarea v-model="form.start" class="json" :rows="3" spellcheck="false" />
    </Field>
    <Field label="Prompt" hint="Tokens added when a prompt is given, one per line, e.g. {prompt}.">
      <Textarea v-model="form.prompt" class="json" :rows="3" spellcheck="false" />
    </Field>
    <Field
      label="Resume"
      hint="Tokens that resume a session, one per line; empty if it cannot resume. {agent_ref} is the id the agent reports by running asterism hook <event> --agent-ref <id>; without it sessions are neither hibernated nor resumed."
    >
      <Textarea v-model="form.resume" class="json" :rows="3" spellcheck="false" />
    </Field>
    <Field
      label="Waiting patterns"
      hint="Output matching one of these, one per line, marks the session as waiting."
    >
      <Textarea v-model="form.waitingPatterns" class="json" :rows="3" spellcheck="false" />
    </Field>
    <Field label="Background marker">
      <TextInput v-model="form.backgroundMarker" spellcheck="false" />
    </Field>
    <Field
      label="Reserved arguments"
      hint="One per line; users cannot set these in agent parameters."
    >
      <Textarea v-model="form.reservedArgs" class="json" :rows="3" spellcheck="false" />
    </Field>
    <p v-if="error" class="error">{{ error }}</p>
    <div class="save-bar">
      <Button variant="accent" :disabled="saving || !agentId.trim()" @click="save"
        >Save agent</Button
      >
      <Button @click="emit('cancel')">Cancel</Button>
    </div>
  </form>
</template>
