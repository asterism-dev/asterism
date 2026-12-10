<script setup lang="ts">
import { Button, TextInput } from '@asterism-dev/lumen';
import { ask } from '@tauri-apps/plugin-dialog';
import { ref } from 'vue';
import { errorMessage } from '../api';
import { inTauri } from '../platform';
import { homeServer } from '../serverKey';
import {
  managedFailures,
  managedState,
  pairServer,
  removeServer,
  serverList,
  servers,
  serverStatusLabel,
  wakeManaged,
} from '../servers';
import { toast } from '../store';
import type { ServerConn } from '../servers';

const pairingUrl = ref('');
const error = ref<string | null>(null);
const adding = ref(false);
const waking = ref<string | null>(null);

const hello = (c: ServerConn) => ('hello' in c.status ? c.status.hello : null);

async function add() {
  adding.value = true;
  error.value = null;
  try {
    const entry = await pairServer(pairingUrl.value);
    pairingUrl.value = '';
    toast(`Paired with ${entry.name}`);
  } catch (e) {
    error.value = errorMessage(e);
  } finally {
    adding.value = false;
  }
}

async function wake(id: string) {
  waking.value = id;
  try {
    await wakeManaged(id);
  } catch (e) {
    toast(errorMessage(e));
  } finally {
    waking.value = null;
  }
}

function focusAdd() {
  document.getElementById('pair-url')?.focus();
}

async function remove(c: ServerConn) {
  const name = c.entry.name || c.entry.url;
  if (!(await ask(`Remove ${name}?`, { title: 'Remove server', kind: 'warning' }))) return;
  try {
    await removeServer(c.entry.id);
  } catch (e) {
    toast(errorMessage(e));
  }
}
</script>

<template>
  <div class="servers">
    <section v-for="c in serverList()" :key="c.entry.id" class="server">
      <h3>
        {{ c.entry.name || c.entry.url }}
        <span v-if="c.entry.id === homeServer()" class="muted">(this computer)</span>
      </h3>
      <p class="muted">
        {{ serverStatusLabel(c) }}
        <template v-if="hello(c)">
          · {{ hello(c)?.hostname }} · {{ hello(c)?.daemon_version }}</template
        >
      </p>
      <div v-if="c.entry.id !== homeServer()" class="actions">
        <Button
          v-if="managedState(c.entry.id) === 'hibernated'"
          :disabled="waking === c.entry.id"
          @click="wake(c.entry.id)"
        >
          Wake
        </Button>
        <Button
          v-if="
            (c.status.state === 'revoked' || c.status.state === 'disconnected') &&
            managedState(c.entry.id) !== 'hibernated'
          "
          @click="focusAdd"
        >
          Pair again
        </Button>
        <Button v-if="!c.entry.managedBy" variant="danger" @click="remove(c)">Remove</Button>
        <p v-else class="muted">
          Managed by {{ servers[c.entry.managedBy.server]?.entry.name || 'another server' }}; remove
          it in Settings → Machines there.
        </p>
      </div>
    </section>
    <section v-for="(f, id) in managedFailures" :key="id" class="server">
      <h3>{{ f.name }}</h3>
      <p class="error">Could not pair: {{ f.error }}</p>
    </section>
    <section v-if="inTauri">
      <h3>Add server</h3>
      <p class="muted">
        On the other server, create a device in Settings → Remote access and paste its pairing URL.
      </p>
      <div class="actions">
        <TextInput
          id="pair-url"
          v-model="pairingUrl"
          placeholder="https://host/#token=…"
          spellcheck="false"
          @keydown.enter="add"
        />
        <Button :disabled="adding || !pairingUrl.trim()" @click="add">Add server</Button>
      </div>
      <p v-if="error" class="error">{{ error }}</p>
    </section>
  </div>
</template>

<style scoped>
.server {
  margin-bottom: 18px;
}
.actions {
  display: flex;
  gap: 8px;
}
</style>
