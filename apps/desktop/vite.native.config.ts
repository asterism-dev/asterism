/// <reference types="vitest/config" />
import vue from '@vitejs/plugin-vue';
import { defineConfig } from 'vite';
import { tauriShims } from './vite.mobile.config';

const shim = (name: string) =>
  decodeURIComponent(new URL(`./src/mobile/shims/${name}`, import.meta.url).pathname);

// Plugins (keystore, scanner) call the real core API; the other Tauri modules stay shimmed.
export default defineConfig({
  plugins: [vue()],
  clearScreen: false,
  define: { 'import.meta.env.ASTERISM_NATIVE': JSON.stringify('1') },
  resolve: {
    alias: [
      ...tauriShims.filter((a) => a.find !== '@tauri-apps/api/core'),
      { find: /^.*\/dock\/main$/, replacement: shim('dock.ts') },
    ],
  },
  build: {
    target: 'safari15',
    outDir: 'dist-native',
    emptyOutDir: true,
    rollupOptions: { input: 'native.html' },
  },
});
