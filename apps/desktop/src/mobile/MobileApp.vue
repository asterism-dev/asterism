<script setup lang="ts">
import { Button } from '@asterism-dev/lumen';
import { state } from '../store';
import { paired, revoked } from './connection';
import MobileLayout from './MobileLayout.vue';
import PairScreen from './PairScreen.vue';

const reload = () => window.location.reload();
</script>

<template>
  <PairScreen v-if="!paired" :revoked="revoked" />
  <MobileLayout v-else>
    <template #top>
      <div v-if="state.node.state === 'disconnected'" class="banner">
        Disconnected, reconnecting…
      </div>
      <div v-else-if="state.node.state === 'connecting'" class="banner">Connecting…</div>
      <div v-else-if="state.node.state === 'incompatible'" class="banner error">
        {{ state.node.message }} <Button @click="reload">Reload</Button>
      </div>
    </template>
  </MobileLayout>
</template>
