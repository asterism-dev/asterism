<script setup lang="ts">
import { Button } from '@asterism-dev/lumen';
import { Server } from '@lucide/vue';
import { ref } from 'vue';
import MobileLayout from '../mobile/MobileLayout.vue';
import { servers } from '../servers';
import ServersScreen from './ServersScreen.vue';

const showServers = ref(false);
</script>

<template>
  <ServersScreen
    v-if="showServers || !Object.keys(servers).length"
    :closable="!!Object.keys(servers).length"
    @close="showServers = false"
  />
  <MobileLayout v-else>
    <template #top>
      <header class="bar">
        <h1>asterism</h1>
        <Button variant="ghost" :icon="Server" aria-label="Servers" @click="showServers = true" />
      </header>
    </template>
  </MobileLayout>
</template>

<style scoped>
.bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 4px 12px;
}
.bar h1 {
  margin: 0;
  font-size: 1rem;
}
</style>
