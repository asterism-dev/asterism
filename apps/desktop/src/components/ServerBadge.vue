<script setup lang="ts">
import { Badge, StatusDot } from '@asterism-dev/lumen';
import { computed } from 'vue';
import { managedState, serverOnline, servers, serverStatusLabel } from '../servers';

const props = defineProps<{ server: string }>();
const conn = computed(() => servers[props.server]);
const name = computed(() => conn.value?.entry.name || props.server);
const online = computed(() => serverOnline(props.server));
const hibernated = computed(() => !online.value && managedState(props.server) === 'hibernated');
</script>

<template>
  <Badge
    tone="muted"
    class="server-badge"
    :class="{ offline: !online }"
    :title="conn ? `${name} · ${serverStatusLabel(conn)}` : name"
  >
    <StatusDot v-if="!online" tone="exited" />{{ name
    }}<template v-if="hibernated"> · Hibernated</template>
  </Badge>
</template>

<style scoped>
.server-badge {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
.server-badge.offline {
  opacity: 0.55;
}
</style>
