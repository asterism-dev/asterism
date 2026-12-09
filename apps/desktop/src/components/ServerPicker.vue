<script setup lang="ts">
import { Select } from '@asterism-dev/lumen';
import { computed } from 'vue';
import { servers } from '../servers';

defineProps<{ modelValue: string }>();
defineEmits<{ 'update:modelValue': [id: string] }>();

const options = computed(() =>
  Object.values(servers).map(({ entry }) => ({ value: entry.id, label: entry.name || entry.id })),
);
</script>

<template>
  <Select
    v-if="options.length > 1"
    :model-value="modelValue"
    :options="options"
    aria-label="Server"
    @update:model-value="$emit('update:modelValue', $event as string)"
  />
</template>
