<script setup lang="ts">
import { ChevronDown, ChevronRight, Folder, FolderOpen } from '@lucide/vue';
import { computed, ref, watch } from 'vue';
import { apiFor, errorMessage } from '../api';
import { parseKey } from '../serverKey';
import { openFile } from '../dock/main';
import { fileIcon } from '../fileIcons';
import type { DirEntry } from '../types';

const props = defineProps<{ taskKey: string; entry: DirEntry; depth: number; reload: number }>();
const icon = computed(() => fileIcon(props.entry.name));

const expanded = ref(false);
const children = ref<DirEntry[]>([]);
const error = ref('');

async function load() {
  try {
    const { server, id } = parseKey(props.taskKey);
    children.value = await apiFor(server).listDir(id, props.entry.path);
    error.value = '';
  } catch (e) {
    error.value = errorMessage(e);
  }
}

function click() {
  if (props.entry.kind === 'file') {
    void openFile(props.taskKey, props.entry.path);
    return;
  }
  expanded.value = !expanded.value;
  if (expanded.value) void load();
}

watch(
  () => props.reload,
  () => {
    if (expanded.value) void load();
  },
);
</script>

<template>
  <button
    class="node"
    :class="{ ignored: entry.ignored, changed: entry.changed && entry.kind === 'file' }"
    :style="{ paddingLeft: `${8 + depth * 12}px` }"
    :title="entry.path"
    @click="click"
  >
    <template v-if="entry.kind === 'dir'">
      <ChevronDown v-if="expanded" /><ChevronRight v-else /><FolderOpen v-if="expanded" /><Folder
        v-else
      />
    </template>
    <template v-else
      ><span class="spacer" /><component :is="icon.icon" :style="{ color: icon.color }"
    /></template>
    <span class="name">{{ entry.name }}</span>
    <span v-if="entry.kind === 'dir' && entry.changed" class="dot" />
  </button>
  <template v-if="expanded">
    <p v-if="error" class="muted msg" :style="{ paddingLeft: `${20 + depth * 12}px` }">
      {{ error }}
    </p>
    <FileTreeNode
      v-for="child in children"
      :key="child.path"
      :task-key="taskKey"
      :entry="child"
      :depth="depth + 1"
      :reload="reload"
    />
  </template>
</template>

<style scoped>
.node {
  display: flex;
  align-items: center;
  justify-content: flex-start;
  gap: 4px;
  width: 100%;
  border: 0;
  background: transparent;
  color: var(--text);
  padding-top: 2px;
  padding-bottom: 2px;
  padding-right: 8px;
  text-align: left;
  border-radius: 0;
}
.node:hover {
  background: var(--select);
}
.node svg {
  width: 14px;
  height: 14px;
  flex: none;
}
.spacer {
  width: 14px;
  flex: none;
}
.name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ignored {
  opacity: 0.55;
}
.changed {
  color: var(--accent);
}
.dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--accent);
  flex: none;
}
.msg {
  margin: 0;
  font-size: 12px;
}
</style>
