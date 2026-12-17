import { beforeEach, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({ calls: [] as string[], hibernated: new Set<string>() }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ ask: async () => true }));
vi.mock('./store', () => ({ toast: (m: string) => mocks.calls.push(`toast ${m}`) }));
vi.mock('./servers', () => ({
  managedState: (id: string) => (mocks.hibernated.has(id) ? 'hibernated' : 'ready'),
  wakeManaged: async (id: string) => {
    mocks.calls.push(`wake ${id}`);
  },
  whenOnline: async (id: string) => {
    mocks.calls.push(`online ${id}`);
    mocks.hibernated.delete(id);
  },
}));
vi.mock('./api', () => ({
  errorMessage: String,
  apiFor: (server: string) => {
    const call = (name: string) => async () => {
      if (mocks.hibernated.has(server)) throw new Error(`${server} is offline`);
      mocks.calls.push(`${name} ${server}`);
      return { shared_with: [], dirty: false, branch_exists: false };
    };
    return {
      deleteCheck: call('deleteCheck'),
      deleteTasks: call('deleteTasks'),
      archiveTask: call('archiveTask'),
      restoreTask: call('restoreTask'),
      hibernateTask: call('hibernateTask'),
    };
  },
}));

import { deleteTask, deleteTasks, hibernateTask, restoreTask, restoreTasks } from './taskActions';
import type { Task } from './types';

const task = (server: string) => ({ id: 1, title: 't', server }) as unknown as Task;

beforeEach(() => {
  mocks.calls = [];
  mocks.hibernated = new Set(['vm']);
});

it('wakes a hibernated server before deleting its task', async () => {
  await deleteTask(task('vm'));
  expect(mocks.calls).toEqual(['wake vm', 'online vm', 'deleteCheck vm', 'deleteTasks vm']);
});

it('wakes a hibernated server before bulk deleting', async () => {
  await deleteTasks([task('vm'), task('home')], false);
  const vm = mocks.calls.filter((c) => c.endsWith(' vm'));
  expect(vm).toEqual(['wake vm', 'online vm', 'deleteTasks vm']);
  expect(mocks.calls).toContain('deleteTasks home');
});

it('wakes a hibernated server before restoring', async () => {
  await restoreTasks([task('vm')]);
  expect(mocks.calls).toEqual(['wake vm', 'online vm', 'restoreTask vm']);
});

it('hibernates a task on an awake server', async () => {
  await hibernateTask(task('home'));
  expect(mocks.calls).toEqual(['hibernateTask home']);
});

it('reports an offline server instead of waking it to hibernate a task', async () => {
  await hibernateTask(task('vm'));
  expect(mocks.calls).toEqual(['toast Error: vm is offline']);
});

it('leaves a server that is awake alone', async () => {
  restoreTask(task('home'));
  await vi.waitFor(() => expect(mocks.calls).toEqual(['restoreTask home']));
});
