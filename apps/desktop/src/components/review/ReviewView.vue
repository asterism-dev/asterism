<script setup lang="ts">
import { Button, SegmentedControl } from '@asterism-dev/lumen';
import { openUrl } from '@tauri-apps/plugin-opener';
import { ExternalLink } from '@lucide/vue';
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import { apiFor, errorMessage } from '../../api';
import { keyOf } from '../../serverKey';
import { lastReviewTab, pollInterval, splitPatch, type ReviewTab } from '../../review';
import { state, taskStatus, toast } from '../../store';
import type {
  ReviewCommitsResult,
  ReviewResult,
  ReviewSource,
  ReviewThread,
  Task,
} from '../../types';
import ChecksTab from './ChecksTab.vue';
import CommitsTab from './CommitsTab.vue';
import ConversationTab from './ConversationTab.vue';
import FilesTab from './FilesTab.vue';
import ReviewSubmitBar from './ReviewSubmitBar.vue';
import ReviewTabs from './ReviewTabs.vue';
import SendToAgentDialog from './SendToAgentDialog.vue';

const props = defineProps<{ task: Task }>();
const pr = computed(() => state.prs[keyOf(props.task)] ?? null);
const source = ref<ReviewSource>(pr.value ? 'pr' : 'local');
const review = ref<ReviewResult | null>(null);
const commits = ref<ReviewCommitsResult | null>(null);
const error = ref<string | null>(null);
const commitsError = ref<string | null>(null);
const loading = ref(false);
const tab = ref<ReviewTab>(lastReviewTab.get(keyOf(props.task)) ?? 'files');
// undefined: all changes; null: uncommitted changes; string: one commit.
const commit = ref<string | null | undefined>(undefined);
const commitPatch = ref<string | null>(null);
const commitError = ref<string | null>(null);
const selected = ref(new Set<string>());
const sending = ref<{ threads: ReviewThread[]; prompt?: string } | null>(null);
let latestLoad = 0;
let timer: ReturnType<typeof setTimeout> | undefined;
let disposed = false;

const isPr = computed(() => review.value?.source === 'pr');
const files = computed(() => splitPatch(review.value?.patch ?? ''));
const additions = computed(() => files.value.reduce((n, f) => n + f.additions, 0));
const deletions = computed(() => files.value.reduce((n, f) => n + f.deletions, 0));
const tabs = computed(() => {
  const r = review.value;
  const list: { id: ReviewTab; label: string; count: number }[] = [
    {
      id: 'conversation',
      label: 'Conversation',
      count: (r?.conversation.length ?? 0) + (r?.threads.length ?? 0),
    },
    {
      id: 'commits',
      label: 'Commits',
      count: (commits.value?.commits.length ?? 0) + (commits.value?.uncommitted ? 1 : 0),
    },
  ];
  if (isPr.value) list.push({ id: 'checks', label: 'Checks', count: r?.checks.length ?? 0 });
  list.push({ id: 'files', label: 'Files changed', count: files.value.length });
  return list;
});

function schedule() {
  clearTimeout(timer);
  if (!disposed && source.value === 'pr') timer = setTimeout(load, pollInterval(review.value));
}

async function load() {
  const request = ++latestLoad;
  loading.value = true;
  try {
    let listError: string | null = null;
    const [result, list] = await Promise.all([
      apiFor(props.task.server).review(props.task.id, source.value),
      apiFor(props.task.server)
        .reviewCommits(props.task.id, source.value)
        .catch((e) => {
          listError = errorMessage(e);
          return null;
        }),
    ]);
    if (request !== latestLoad) return;
    review.value = result;
    commits.value = list;
    commitsError.value = listError;
    // The daemon falls back to local when the forge has no reviews.
    source.value = result.source;
    if (result.source === 'local' && tab.value === 'checks') tab.value = 'files';
    if (commit.value === null) fetchCommitDiff(null);
    error.value = null;
  } catch (e) {
    if (request === latestLoad) error.value = errorMessage(e);
  } finally {
    if (request === latestLoad) {
      loading.value = false;
      schedule();
    }
  }
}

async function fetchCommitDiff(sha: string | null) {
  try {
    const result = await apiFor(props.task.server).reviewCommitDiff(
      props.task.id,
      source.value,
      sha,
    );
    if (commit.value === sha) {
      commitPatch.value = result.patch;
      commitError.value = null;
    }
  } catch (e) {
    if (commit.value === sha) commitError.value = errorMessage(e);
  }
}

function openCommit(sha: string | null) {
  commit.value = sha;
  commitPatch.value = null;
  commitError.value = null;
  tab.value = 'files';
  return fetchCommitDiff(sha);
}

function showAll() {
  commit.value = undefined;
  commitPatch.value = null;
  commitError.value = null;
}

function select(id: string, on: boolean) {
  const next = new Set(selected.value);
  if (on) next.add(id);
  else next.delete(id);
  selected.value = next;
}

function sendSelection() {
  const threads = review.value?.threads ?? [];
  sending.value = {
    threads: selected.value.size
      ? threads.filter((t) => selected.value.has(t.id))
      : threads.filter((t) => !t.resolved),
  };
}

function openExternal(url: string) {
  openUrl(url).catch((e) => toast(errorMessage(e)));
}

watch(tab, (t) => lastReviewTab.set(keyOf(props.task), t));
watch(source, (next) => {
  if (review.value?.source === next) return;
  selected.value = new Set();
  showAll();
  load();
});
watch(() => state.reviewVersion[keyOf(props.task)], load);
// ponytail: reloads when the task's sessions settle instead of watching the worktree; add a daemon fs-watch event if agents edit while idle.
watch(
  () => taskStatus(state, keyOf(props.task)),
  (status) => {
    if (status !== 'working' && source.value === 'local') load();
  },
);
onMounted(load);
onUnmounted(() => {
  disposed = true;
  clearTimeout(timer);
});
</script>

<template>
  <div class="review-view">
    <header class="head">
      <h3 class="title">
        <template v-if="isPr && review">
          <span class="muted">#{{ review.pr }}</span> {{ review.title }}
          <Button
            v-if="review.url"
            variant="ghost"
            size="sm"
            :icon="ExternalLink"
            title="Open in browser"
            aria-label="Open in browser"
            @click="openExternal(review.url)"
          />
        </template>
        <template v-else>{{ task.title }}</template>
      </h3>
      <span class="spacer" />
      <SegmentedControl
        v-if="pr && (!review || review.reviews_supported)"
        v-model="source"
        :options="[
          { value: 'pr', label: `PR #${pr.number}` },
          { value: 'local', label: 'Local' },
        ]"
      />
      <Button size="sm" :disabled="loading" @click="load">Refresh</Button>
    </header>
    <p v-if="review?.local_ahead" class="hint">The worktree differs from the pull request.</p>
    <ReviewSubmitBar
      v-if="isPr && review?.reviews_supported"
      :server="task.server"
      :task-id="task.id"
      :review="review"
    />
    <ReviewTabs
      v-if="review"
      :tabs="tabs"
      :active="tab"
      :additions="additions"
      :deletions="deletions"
      @select="(t) => (tab = t)"
    />
    <p v-if="error" class="error message">
      {{ error }} <Button size="sm" @click="load">Retry</Button>
    </p>
    <div v-if="review" class="content">
      <ConversationTab
        v-if="tab === 'conversation'"
        :server="task.server"
        :task-id="task.id"
        :review="review"
        :selected="selected"
        @select="select"
        @to-agent="(t) => (sending = { threads: t })"
      />
      <p v-else-if="tab === 'commits' && !commits" class="error message">
        {{ commitsError ?? 'Loading…' }}
        <Button v-if="commitsError" size="sm" @click="load">Retry</Button>
      </p>
      <CommitsTab
        v-else-if="tab === 'commits' && commits"
        :commits="commits"
        :checks="review.commit_checks"
        :source="review.source"
        :current="commit"
        @open="openCommit"
      />
      <ChecksTab
        v-else-if="tab === 'checks' && isPr"
        :server="task.server"
        :task-id="task.id"
        :checks="review.checks"
        @to-agent="(prompt) => (sending = { threads: [], prompt })"
      />
      <template v-else-if="tab === 'files'">
        <p v-if="commitError" class="error message">
          {{ commitError }} <Button size="sm" @click="showAll">Show all changes</Button>
        </p>
        <p v-else-if="commit !== undefined && commitPatch === null" class="muted message">
          Loading…
        </p>
        <FilesTab
          v-else
          :server="task.server"
          :task-id="task.id"
          :review="review"
          :patch="commit === undefined ? review.patch : (commitPatch ?? '')"
          :commit="commit"
          :selected="selected"
          @select="select"
          @to-agent="(t) => (sending = { threads: t })"
          @send-selection="sendSelection"
          @show-all="showAll"
        />
      </template>
    </div>
    <SendToAgentDialog
      v-if="sending && review"
      :server="task.server"
      :task-id="task.id"
      :source="review.source"
      :threads="sending.threads"
      :initial-prompt="sending.prompt"
      @close="sending = null"
    />
  </div>
</template>

<style scoped>
.review-view {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
}
.head {
  display: flex;
  gap: 10px;
  align-items: center;
  padding: 8px 14px;
}
.title {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.spacer {
  flex: 1;
}
.hint,
.message {
  padding: 0 14px;
}
.content {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
}
</style>
