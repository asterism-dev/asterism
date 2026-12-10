import { createApp } from 'vue';
import '../styles.css';
import '@asterism-dev/lumen/style.css';
import { startServers } from '../servers';
import { initTheme } from '../theme';
import NativeApp from './NativeApp.vue';
import { keystoreSecrets } from './secrets';

initTheme();
startServers({ secrets: keystoreSecrets(), storage: localStorage });
createApp(NativeApp).mount('#app');
