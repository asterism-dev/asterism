<script setup lang="ts">
import { ref, watch } from 'vue';
import { apiFor, errorMessage } from '../api';
import { parseKey } from '../serverKey';
import { TREE_WIDTH, setTreeWidth, treeWidth } from '../fileTreeBar';
import { state, taskStatus } from '../store';
import type { DirEntry } from '../types';
import FileTreeNode from './FileTreeNode.vue';
import PaneHandle from './PaneHandle.vue';

const props = defineProps<{ taskKey: string }>();

const root = ref<DirEntry[]>([]);
const error = ref('');
const reload = ref(0);

watch(
  [
    () => props.taskKey,
    () => state.reviewVersion[props.taskKey],
    () => taskStatus(state, props.taskKey) !== 'working',
  ],
  ([key], [prevKey]) => {
    if (key !== prevKey) root.value = [];
    reload.value++;
    const { server, id } = parseKey(key);
    apiFor(server)
      .listDir(id, '')
      .then((entries) => {
        if (props.taskKey !== key) return;
        root.value = entries;
        error.value = '';
      })
      .catch((e) => {
        if (props.taskKey === key) error.value = errorMessage(e);
      });
  },
  { immediate: true },
);
</script>

<template>
  <PaneHandle
    side="right"
    :width="treeWidth"
    @resize="setTreeWidth"
    @reset="setTreeWidth(TREE_WIDTH.initial)"
  />
  <aside class="file-tree" :style="{ width: `${treeWidth}px` }">
    <p v-if="error" class="muted msg">{{ error }}</p>
    <FileTreeNode
      v-for="entry in root"
      :key="entry.path"
      :task-key="taskKey"
      :entry="entry"
      :depth="0"
      :reload="reload"
    />
  </aside>
</template>

<style scoped>
.file-tree {
  flex: none;
  overflow: auto;
  padding: 6px 0;
  border-left: 1px solid var(--border);
  background: var(--panel);
  font-size: 13px;
}
.msg {
  margin: 0;
  padding: 0 10px;
  font-size: 12px;
}
</style>
