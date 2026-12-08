<script setup lang="ts">
import { Button, SegmentedControl } from '@asterism-dev/lumen';
import { ask } from '@tauri-apps/plugin-dialog';
import { openUrl } from '@tauri-apps/plugin-opener';
import { computed, ref, watch } from 'vue';
import { api, errorMessage } from '../api';
import { blankCustomAgent, BASE_AGENTS } from '../settingsForm';
import { leaveSettings } from '../settingsGuard';
import { showMenu, state, toast } from '../store';
import { setTheme, themeChoice, type ThemeChoice } from '../theme';
import { checkForUpdates, installUpdate, RELEASES_URL, updateLabel, updater } from '../updater';
import type { AgentPreset, CustomAgent } from '../types';
import AgentSettings from './AgentSettings.vue';
import CustomAgentForm from './CustomAgentForm.vue';
import IntegrationsSettings from './IntegrationsSettings.vue';
import PathsSettings from './PathsSettings.vue';
import ShortcutsSettings from './ShortcutsSettings.vue';
import MachinesSettings from './MachinesSettings.vue';
import RemoteSettings from './RemoteSettings.vue';

type Section =
  | 'interface'
  | 'shortcuts'
  | 'paths'
  | 'remote'
  | 'machines'
  | 'sessions'
  | 'integrations'
  | 'about';
const section = ref<Section>('interface');
const sessionKind = ref(BASE_AGENTS[0]);
const presets = ref<AgentPreset[]>([]);
let formKey = 0;
const editing = ref<{ key: number; id: string; agent: CustomAgent; existing: boolean } | null>(
  null,
);
const agentInfo = computed(() => state.agents.find((a) => a.name === sessionKind.value));

watch(
  () => state.integrationsRequested,
  (requested) => {
    if (!requested) return;
    section.value = 'integrations';
    state.integrationsRequested = false;
  },
  { immediate: true },
);

api.agentPresets().then(
  (list) => (presets.value = list),
  () => {},
);

const agentOptions = computed(() => [
  ...BASE_AGENTS.map((name) => ({
    value: name,
    label: name.charAt(0).toUpperCase() + name.slice(1),
  })),
  ...state.agents.map((a) => ({ value: a.name, label: a.display_name || a.name })),
]);
const themes: { value: ThemeChoice; label: string }[] = [
  { value: 'system', label: 'System' },
  { value: 'light', label: 'Light' },
  { value: 'dark', label: 'Dark' },
];

async function discardChanges(): Promise<boolean> {
  return (
    !state.settingsDirty ||
    ask('Discard unsaved settings changes?', { title: 'Settings', kind: 'warning' })
  );
}

async function pick(name: string) {
  if (name === sessionKind.value && !editing.value) return;
  if (!(await discardChanges())) return;
  editing.value = null;
  sessionKind.value = name;
}

async function openForm(id: string, agent: CustomAgent, existing = false) {
  if (!(await discardChanges())) return;
  state.settingsDirty = false;
  editing.value = { key: ++formKey, id, agent, existing };
}

function addMenu(e: MouseEvent) {
  showMenu(e, [
    ...presets.value.map((p) => ({
      label: `From preset → ${p.agent.display_name || p.id}`,
      action: () => void openForm(p.id, p.agent),
    })),
    { label: 'Blank', action: () => void openForm('', blankCustomAgent()) },
  ]);
}

async function agentSaved(id: string) {
  state.agents = await api.agents();
  state.settingsDirty = false;
  editing.value = null;
  sessionKind.value = id;
}

async function deleteAgent(id: string) {
  const confirmed = await ask(`Delete agent ${id}?`, { title: 'Delete agent', kind: 'warning' });
  if (!confirmed) return;
  try {
    await api.removeCustomAgent(id);
    state.agents = await api.agents();
    sessionKind.value = BASE_AGENTS[0];
  } catch (e) {
    toast(errorMessage(e));
  }
}

async function open(next: Section) {
  if (next === section.value || !(await discardChanges())) return;
  state.settingsDirty = false;
  section.value = next;
}
</script>

<template>
  <section class="settings-view">
    <header class="settings-header">
      <Button @click="leaveSettings()">← Back</Button>
      <h1>Settings</h1>
    </header>
    <div class="settings-body">
      <nav class="settings-nav">
        <Button
          variant="ghost"
          :class="{ active: section === 'interface' }"
          @click="open('interface')"
        >
          Interface
        </Button>
        <Button
          variant="ghost"
          :class="{ active: section === 'shortcuts' }"
          @click="open('shortcuts')"
        >
          Shortcuts
        </Button>
        <Button variant="ghost" :class="{ active: section === 'paths' }" @click="open('paths')"
          >Paths</Button
        >
        <Button variant="ghost" :class="{ active: section === 'remote' }" @click="open('remote')">
          Remote access
        </Button>
        <Button
          variant="ghost"
          :class="{ active: section === 'machines' }"
          @click="open('machines')"
        >
          Machines
        </Button>
        <Button
          variant="ghost"
          :class="{ active: section === 'sessions' }"
          @click="open('sessions')"
        >
          Sessions
        </Button>
        <Button
          variant="ghost"
          :class="{ active: section === 'integrations' }"
          @click="open('integrations')"
        >
          Integrations
        </Button>
        <Button variant="ghost" :class="{ active: section === 'about' }" @click="open('about')"
          >About</Button
        >
      </nav>
      <div v-if="section === 'interface'" class="settings-content">
        <section>
          <h3>Theme</h3>
          <SegmentedControl
            class="agent-picker"
            aria-label="Theme"
            :options="themes"
            :model-value="themeChoice"
            @update:model-value="setTheme"
          />
          <p class="muted">
            System follows your operating system's appearance. Terminals stay dark.
          </p>
        </section>
      </div>
      <div v-else-if="section === 'shortcuts'" class="settings-content">
        <ShortcutsSettings />
      </div>
      <div v-else-if="section === 'paths'" class="settings-content">
        <PathsSettings />
      </div>
      <div v-else-if="section === 'remote'" class="settings-content">
        <RemoteSettings />
      </div>
      <div v-else-if="section === 'machines'" class="settings-content">
        <MachinesSettings />
      </div>
      <div v-else-if="section === 'integrations'" class="settings-content">
        <IntegrationsSettings />
      </div>
      <div v-else-if="section === 'about'" class="settings-content">
        <section>
          <h3>asterism {{ updater.current }}</h3>
          <div class="about-actions">
            <Button
              :disabled="updater.checking || updater.installing"
              @click="checkForUpdates(true)"
            >
              {{ updater.checking ? 'Checking…' : 'Check for updates' }}
            </Button>
            <Button
              v-if="updater.available"
              :disabled="updater.installing"
              @click="installUpdate()"
            >
              {{ updateLabel() }}
            </Button>
          </div>
          <template v-if="updater.available">
            <p class="muted">Version {{ updater.available.version }} is available.</p>
            <pre v-if="updater.available.notes" class="release-notes">{{
              updater.available.notes
            }}</pre>
          </template>
          <p v-else-if="updater.checked" class="muted">You're up to date.</p>
          <p><a href="#" @click.prevent="openUrl(RELEASES_URL)">All releases</a></p>
        </section>
      </div>
      <div v-else class="settings-content">
        <div class="agent-bar">
          <SegmentedControl
            :options="agentOptions"
            :model-value="editing && !editing.existing ? '' : sessionKind"
            @update:model-value="pick"
          />
          <Button @click="addMenu">Add agent</Button>
        </div>
        <section v-if="editing" class="agent-definition">
          <h3>{{ editing.existing ? 'Edit definition' : 'New agent' }}</h3>
          <CustomAgentForm
            :id="editing.id"
            :key="editing.key"
            :agent="editing.agent"
            :existing="editing.existing"
            @saved="agentSaved"
            @cancel="editing = null"
          />
        </section>
        <template v-else>
          <p v-if="agentInfo && !agentInfo.available" class="muted">
            {{ agentInfo.display_name }} is not installed on this node.
          </p>
          <div v-if="agentInfo?.custom" class="agent-definition">
            <Button
              v-if="agentInfo.custom_agent"
              @click="openForm(agentInfo.name, agentInfo.custom_agent, true)"
            >
              Edit definition
            </Button>
            <Button variant="danger" @click="deleteAgent(agentInfo.name)">Delete</Button>
          </div>
          <AgentSettings :key="sessionKind" :agent="sessionKind" :info="agentInfo" />
        </template>
      </div>
    </div>
  </section>
</template>

<style scoped>
.settings-view {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-height: 0;
}
.settings-header {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 10px 14px;
  border-bottom: 1px solid var(--border);
  background: var(--panel);
}
.settings-header h1 {
  font-size: 15px;
  margin: 0;
}
.settings-body {
  display: grid;
  grid-template-columns: 160px 1fr;
  flex: 1;
  min-height: 0;
}
.settings-nav {
  border-right: 1px solid var(--border);
  padding: 10px 8px;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.settings-nav button {
  justify-content: flex-start;
}
.settings-nav button.active {
  background: var(--select);
}
.settings-content {
  overflow-y: auto;
  padding: 14px 18px;
}
.agent-picker {
  margin-bottom: 12px;
}
.agent-bar {
  display: flex;
  gap: 8px;
  margin-bottom: 12px;
}
.agent-definition {
  margin-bottom: 18px;
}
.settings-content h3 {
  font-size: 13px;
  margin: 0 0 6px;
}
.about-actions {
  display: flex;
  gap: 8px;
  margin: 8px 0;
}
.release-notes {
  white-space: pre-wrap;
  font-size: 12px;
  max-height: 240px;
  overflow-y: auto;
}
</style>
