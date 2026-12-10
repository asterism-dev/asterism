/// <reference types="vitest/config" />
import vue from '@vitejs/plugin-vue';
import { defineConfig } from 'vite';
import { tauriShims } from './vite.mobile.config';

// The full desktop UI for a browser; it lands next to the mobile page, so the mobile build runs first.
export default defineConfig({
  plugins: [vue()],
  clearScreen: false,
  resolve: { alias: tauriShims },
  build: {
    target: 'safari15',
    outDir: 'dist-mobile',
    emptyOutDir: false,
    rollupOptions: { input: 'web.html' },
  },
});
