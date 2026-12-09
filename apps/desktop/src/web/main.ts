import { createApp, h } from 'vue';
import App from '../App.vue';
import '../styles.css';
import '@asterism-dev/lumen/style.css';
import 'dockview-vue/dist/styles/dockview.css';
import { connect, listenForPairing, paired, revoked } from '../mobile/connection';
import { adoptPairing } from '../mobile/pairing';
import PairScreen from '../mobile/PairScreen.vue';
import { initTheme } from '../theme';
import { pickLayout } from './route';

if (pickLayout(window.innerWidth) === 'mobile') {
  location.replace(`mobile.html${location.hash}`);
} else {
  initTheme();
  listenForPairing();
  connect(adoptPairing(location, history, localStorage));
  createApp({
    render: () => (paired.value ? h(App) : h(PairScreen, { revoked: revoked.value })),
  }).mount('#app');
}
