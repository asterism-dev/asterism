import { beforeEach, describe, expect, it, vi } from 'vitest';

const plugin = vi.hoisted(() => ({
  getItem: vi.fn(),
  setItem: vi.fn(),
  deleteItem: vi.fn(),
}));
vi.mock('tauri-plugin-secure-keystore', () => plugin);

import { keystoreSecrets } from './secrets';

beforeEach(() => vi.resetAllMocks());

describe('keystoreSecrets', () => {
  it('a missing key resolves null', async () => {
    plugin.getItem.mockResolvedValue(null);
    expect(await keystoreSecrets().get('abc')).toBeNull();
    expect(plugin.getItem).toHaveBeenCalledWith('server-token:abc');
  });

  it('stores and reads under the server-token key', async () => {
    const store = new Map<string, string>();
    plugin.setItem.mockImplementation(async (k: string, v: string) => void store.set(k, v));
    plugin.getItem.mockImplementation(async (k: string) => store.get(k) ?? null);
    const secrets = keystoreSecrets();
    await secrets.set('abc', 'tok');
    expect(plugin.setItem).toHaveBeenCalledWith('server-token:abc', 'tok');
    expect(await secrets.get('abc')).toBe('tok');
  });

  it('delete removes the key', async () => {
    plugin.deleteItem.mockResolvedValue(undefined);
    await keystoreSecrets().delete('abc');
    expect(plugin.deleteItem).toHaveBeenCalledWith('server-token:abc');
  });
});
