import { reactive, ref } from 'vue';
import { read, write } from './dock/storage';

const WIDTH_KEY = 'asterism.fileTree.width';
const openKey = (taskKey: string) => `asterism.fileTree.${taskKey}`;

export const TREE_WIDTH = { initial: 260, min: 180, max: 600 };

const clamp = (width: number) =>
  Math.round(Math.min(TREE_WIDTH.max, Math.max(TREE_WIDTH.min, width)));

const stored = Number(read(WIDTH_KEY));
export const treeWidth = ref(
  Number.isFinite(stored) && stored > 0 ? clamp(stored) : TREE_WIDTH.initial,
);

export function setTreeWidth(width: number) {
  treeWidth.value = clamp(width);
  write(WIDTH_KEY, String(treeWidth.value));
}

const open = reactive<Record<string, boolean>>({});

export function isTreeOpen(taskKey: string): boolean {
  return (open[taskKey] ??= read(openKey(taskKey)) === '1');
}

export function setTreeOpen(taskKey: string, value: boolean) {
  open[taskKey] = value;
  write(openKey(taskKey), value ? '1' : '0');
}
