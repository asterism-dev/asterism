import { createApp } from 'vue';
import '../styles.css';
import '@asterism-dev/lumen/style.css';
import { initTheme } from '../theme';
import { connect, listenForPairing } from './connection';
import MobileApp from './MobileApp.vue';
import { adoptPairing } from './pairing';

initTheme();
listenForPairing();
connect(adoptPairing(location, history, localStorage));
createApp(MobileApp).mount('#app');
