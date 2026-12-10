export const inTauri: boolean = '__TAURI_INTERNALS__' in globalThis;
// Set only by vite.native.config.ts: the mobile app has no daemon of its own.
export const nativeMobile: boolean = import.meta.env.ASTERISM_NATIVE === '1';
export const desktopApp: boolean = inTauri && !nativeMobile;
