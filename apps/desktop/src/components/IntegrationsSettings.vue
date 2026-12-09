<script setup lang="ts">
import { ref } from 'vue';
import { apiFor, errorMessage } from '../api';
import { state } from '../store';
import type { IntegrationInfo } from '../types';
import IntegrationSettingsForm from './IntegrationSettingsForm.vue';

const props = defineProps<{ server: string }>();
const integrations = ref<IntegrationInfo[] | null>(null);
const error = ref<string | null>(null);
const dirtyNames = ref(new Set<string>());

async function load() {
  try {
    integrations.value = await apiFor(props.server).integrations();
    error.value = null;
  } catch (e) {
    error.value = errorMessage(e);
  }
}

function setDirty(name: string, dirty: boolean) {
  if (dirty) dirtyNames.value.add(name);
  else dirtyNames.value.delete(name);
  state.settingsDirty = dirtyNames.value.size > 0;
}

const capability = (c: string) => c.replace(':', ': ').replaceAll('_', ' ');

void load();
</script>

<template>
  <div class="integrations">
    <p v-if="error" class="error">{{ error }}</p>
    <p v-else-if="integrations && !integrations.length" class="muted">No integrations.</p>
    <section v-for="i in integrations ?? []" :key="i.name" class="integration">
      <h3>
        {{ i.display_name || i.name }}
        <span
          v-if="i.needs_setup.length"
          class="needs-setup"
          :title="`Missing: ${i.needs_setup.join(', ')}`"
          >needs setup</span
        >
      </h3>
      <p class="muted">{{ i.description }}</p>
      <p v-if="i.capabilities.length" class="capabilities">
        <span v-for="c in i.capabilities" :key="c" class="chip">{{ capability(c) }}</span>
      </p>
      <IntegrationSettingsForm
        :server="server"
        :name="i.name"
        @saved="load"
        @dirty="(dirty) => setDirty(i.name, dirty)"
      />
    </section>
  </div>
</template>

<style scoped>
.integration {
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 12px;
  margin-bottom: 12px;
}
.integration h3 {
  display: flex;
  align-items: center;
  gap: 8px;
}
.integration p {
  margin: 0 0 8px;
}
.needs-setup {
  font-size: 11px;
  font-weight: 400;
  color: var(--waiting, var(--accent));
  border: 1px solid currentColor;
  border-radius: 999px;
  padding: 0 6px;
}
.capabilities {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
}
.chip {
  font-size: 11px;
  color: var(--muted);
  background: var(--select);
  border-radius: 4px;
  padding: 1px 6px;
}
</style>
