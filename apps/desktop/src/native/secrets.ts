import { deleteItem, getItem, setItem } from 'tauri-plugin-secure-keystore';
import type { SecretStore } from '../servers';

const keyFor = (id: string) => `server-token:${id}`;

export function keystoreSecrets(): SecretStore {
  return {
    get: (id) => getItem(keyFor(id)),
    set: (id, token) => setItem(keyFor(id), token),
    delete: (id) => deleteItem(keyFor(id)),
  };
}
