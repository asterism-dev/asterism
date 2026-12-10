import {
  checkPermissions,
  Format,
  requestPermissions,
  scan,
} from '@tauri-apps/plugin-barcode-scanner';

export async function scanPairingUrl(): Promise<string> {
  let permission = await checkPermissions();
  if (permission !== 'granted') permission = await requestPermissions();
  if (permission !== 'granted') throw new Error('Camera access was denied');
  return (await scan({ formats: [Format.QRCode] })).content;
}
