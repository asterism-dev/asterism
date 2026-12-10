<script setup lang="ts">
import { Button, TextInput } from '@asterism-dev/lumen';
import { ChevronLeft, ScanLine } from '@lucide/vue';
import { ref } from 'vue';
import { errorMessage } from '../api';
import {
  pairServer,
  removeServer,
  serverList,
  serverStatusLabel,
  type ServerConn,
} from '../servers';
import { toast } from '../store';
import { scanPairingUrl } from './scan';

defineProps<{ closable: boolean }>();
const emit = defineEmits<{ close: [] }>();

const input = ref('');
const error = ref('');
const busy = ref(false);

async function pair(url: string) {
  busy.value = true;
  error.value = '';
  try {
    const entry = await pairServer(url);
    input.value = '';
    toast(`Paired with ${entry.name}`);
    emit('close');
  } catch (e) {
    error.value = errorMessage(e);
  } finally {
    busy.value = false;
  }
}

async function scan() {
  error.value = '';
  busy.value = true;
  let url: string;
  try {
    url = await scanPairingUrl();
  } catch (e) {
    const message = errorMessage(e);
    // The scanner plugin rejects with a bare "cancelled" when the user backs out.
    error.value = /cancel/i.test(message) ? 'Scan cancelled' : message;
    return;
  } finally {
    busy.value = false;
  }
  await pair(url);
}

async function remove(c: ServerConn) {
  if (!window.confirm(`Remove ${c.entry.name || c.entry.url}?`)) return;
  try {
    await removeServer(c.entry.id);
  } catch (e) {
    toast(errorMessage(e));
  }
}
</script>

<template>
  <div class="screen">
    <header>
      <Button
        v-if="closable"
        variant="ghost"
        :icon="ChevronLeft"
        aria-label="Back"
        @click="emit('close')"
      />
      <h1>Servers</h1>
    </header>
    <section v-for="c in serverList()" :key="c.entry.id" class="server">
      <h3>{{ c.entry.name || c.entry.url }}</h3>
      <p class="muted">{{ serverStatusLabel(c) }}</p>
      <Button variant="danger" @click="remove(c)">Remove</Button>
    </section>
    <form @submit.prevent="pair(input)">
      <h3>Add server</h3>
      <p class="muted">
        On the server's desktop app, open Settings → Remote access, add this device and scan its QR
        code here, or paste the pairing link.
      </p>
      <Button type="button" :icon="ScanLine" :disabled="busy" @click="scan">Scan QR code</Button>
      <TextInput
        v-model="input"
        placeholder="Paste pairing link"
        aria-label="Pairing link"
        autocapitalize="off"
        autocorrect="off"
        spellcheck="false"
      />
      <Button type="submit" :disabled="busy || !input">Pair</Button>
      <p v-if="error" role="alert" class="error">{{ error }}</p>
    </form>
  </div>
</template>

<style scoped>
.screen {
  max-width: 28rem;
  margin: 0 auto;
  padding: calc(env(safe-area-inset-top) + 12px) 16px env(safe-area-inset-bottom);
}
header {
  display: flex;
  align-items: center;
  gap: 8px;
}
form {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
</style>
