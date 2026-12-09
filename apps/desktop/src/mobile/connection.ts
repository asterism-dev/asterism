import { ref } from 'vue';
import { errorMessage } from '../api';
import { entityKey, homeServer } from '../serverKey';
import { setHomeStatus, startServers, type SecretStore } from '../servers';
import {
  adoptHomeServer,
  applyEvent,
  findTask,
  isConnected,
  refresh,
  state,
  toast,
} from '../store';
import type { NodeEvent, NodeStatus } from '../types';
import { adoptPairing, clearToken, socketUrl, tokenFromHash } from './pairing';
import { WsTransport } from './wsTransport';

export const paired = ref(false);
export const revoked = ref(false);
let transport: WsTransport | null = null;

// The browser never pairs other servers, so its catalog stays empty and no token is ever stored.
const noSecrets: SecretStore = {
  get: async () => null,
  set: () => Promise.reject(new Error('Not available in the browser')),
  delete: async () => {},
};

function onStatus(status: NodeStatus) {
  const wasConnected = isConnected(state.node);
  state.node = status;
  if (!wasConnected && isConnected(status)) {
    if ('hello' in status) adoptHomeServer(status.hello.server_id || 'home');
    refresh().catch((e) => toast(errorMessage(e)));
  }
  setHomeStatus(status);
}

function onEvent(event: NodeEvent) {
  // Archiving dropped the task's sessions from the store; a restore needs them back.
  const restored =
    event.method === 'task.changed' &&
    !event.params.archived &&
    !findTask(state, entityKey(homeServer(), event.params.id));
  applyEvent(state, homeServer(), event);
  if (restored) refresh().catch(() => {});
}

/** The web build swaps in the desktop app's handlers once it mounts. */
export const homeHandlers = { onStatus, onEvent };

export function connect(token: string | null) {
  transport?.stop();
  transport = null;
  paired.value = token !== null;
  if (!token) return;
  revoked.value = false;
  transport = new WsTransport({
    url: socketUrl(location),
    token,
    onStatus: (status) => homeHandlers.onStatus(status),
    onEvent: (event) => homeHandlers.onEvent(event),
    onUnauthorized: () => {
      clearToken(localStorage);
      paired.value = false;
      revoked.value = true;
    },
  });
  startServers({ home: transport, secrets: noSecrets, storage: localStorage });
  transport.start();
}

/** Re-pairs when a pairing URL is opened on an already loaded page. */
export function listenForPairing() {
  window.addEventListener('hashchange', () => {
    const token = tokenFromHash(location.hash);
    if (!token) return;
    connect(adoptPairing(location, history, localStorage));
    // replaceState does not fire hashchange; the router needs to see "#/".
    window.dispatchEvent(new HashChangeEvent('hashchange'));
  });
}
