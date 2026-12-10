<script setup lang="ts">
import { Button } from '@asterism-dev/lumen';
import { computed, ref, watch } from 'vue';
import { apiFor, errorMessage } from '../api';
import { draftFrom, settingsPatch, type SettingsDraft } from '../settingsForm';
import { toast } from '../store';
import type { IntegrationSettings } from '../types';
import SettingField from './SettingField.vue';

const props = defineProps<{ server: string; name: string }>();
const emit = defineEmits<{ saved: []; dirty: [dirty: boolean] }>();

const settings = ref<IntegrationSettings | null>(null);
const draft = ref<SettingsDraft | null>(null);
const error = ref<string | null>(null);
const saved = ref('null');
const saving = ref(false);
const dirty = computed(() => JSON.stringify(draft.value) !== saved.value);

watch(dirty, (value) => emit('dirty', value));

async function load() {
  error.value = null;
  try {
    settings.value = await apiFor(props.server).integrationSettings(props.name);
    draft.value = draftFrom(settings.value);
    saved.value = JSON.stringify(draft.value);
  } catch (e) {
    error.value = errorMessage(e);
  }
}

async function save() {
  if (!settings.value || !draft.value) return;
  saving.value = true;
  try {
    await apiFor(props.server).setIntegrationSettings(
      props.name,
      settingsPatch(settings.value, draft.value),
    );
    await load();
    toast(`Saved ${props.name} settings`);
    emit('saved');
  } catch (e) {
    error.value = errorMessage(e);
  } finally {
    saving.value = false;
  }
}

watch(() => props.name, load, { immediate: true });
</script>

<template>
  <p v-if="error" class="error">{{ error }}</p>
  <form v-if="settings && draft && settings.schema.length" class="add-form" @submit.prevent="save">
    <SettingField
      v-for="spec in settings.schema"
      :key="spec.key"
      :spec="spec"
      :draft="draft"
      :secret-set="settings.secrets_set.includes(spec.key)"
    />
    <div class="save-bar">
      <Button :variant="dirty ? 'accent' : 'default'" :disabled="saving || !dirty" @click="save">
        Save
      </Button>
    </div>
  </form>
</template>
