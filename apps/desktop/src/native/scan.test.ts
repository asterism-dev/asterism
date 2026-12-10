import { beforeEach, describe, expect, it, vi } from 'vitest';

const plugin = vi.hoisted(() => ({
  scan: vi.fn(),
  checkPermissions: vi.fn(),
  requestPermissions: vi.fn(),
  Format: { QRCode: 'QR_CODE' },
}));
vi.mock('@tauri-apps/plugin-barcode-scanner', () => plugin);

import { scanPairingUrl } from './scan';

beforeEach(() => vi.resetAllMocks());

describe('scanPairingUrl', () => {
  it('rejects without scanning when permission is denied', async () => {
    plugin.checkPermissions.mockResolvedValue('prompt');
    plugin.requestPermissions.mockResolvedValue('denied');
    await expect(scanPairingUrl()).rejects.toThrow('Camera access was denied');
    expect(plugin.scan).not.toHaveBeenCalled();
  });

  it('resolves the scanned content once granted', async () => {
    plugin.checkPermissions.mockResolvedValue('granted');
    plugin.scan.mockResolvedValue({ content: 'http://h:7420/#token=t', format: 'QR_CODE' });
    expect(await scanPairingUrl()).toBe('http://h:7420/#token=t');
    expect(plugin.requestPermissions).not.toHaveBeenCalled();
    expect(plugin.scan).toHaveBeenCalledWith({ formats: ['QR_CODE'] });
  });
});
