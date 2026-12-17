import { ask } from '@tauri-apps/plugin-dialog';
import { apiFor, errorMessage } from './api';
import { isScratch } from './scratch';
import { managedState, wakeManaged, whenOnline } from './servers';
import { toast } from './store';
import type { Task } from './types';

const report = (e: unknown) => toast(errorMessage(e));

/** The server's api, once a hibernated managed server is woken and connected. */
async function awakeApi(server: string) {
  if (managedState(server) === 'hibernated') {
    await wakeManaged(server);
    await whenOnline(server);
  }
  return apiFor(server);
}

export function archiveTask(task: Task) {
  awakeApi(task.server)
    .then((api) => api.archiveTask(task.id))
    .catch(report);
}

// A hibernated server's sessions are asleep already; waking it would do the opposite.
export async function hibernateTask(task: Task) {
  if (managedState(task.server) === 'hibernated') return;
  await apiFor(task.server).hibernateTask(task.id).catch(report);
}

export function restoreTask(task: Task) {
  awakeApi(task.server)
    .then((api) => api.restoreTask(task.id))
    .catch(report);
}

export async function deleteTask(task: Task) {
  try {
    const api = await awakeApi(task.server);
    const check = await api.deleteCheck(task.id);
    const shared = check.shared_with.length > 0;
    const note = shared
      ? ` Its worktree stays: ${check.shared_with.length} other task(s) use it.`
      : check.dirty
        ? ' Its worktree has uncommitted changes, which will be lost.'
        : '';
    if (!(await ask(`Delete "${task.title}"?${note}`, { title: 'Delete task', kind: 'warning' })))
      return;
    let deleteBranch = false;
    if (check.branch_exists && !shared && !isScratch(task)) {
      const unmerged = check.unmerged_commits
        ? ` It has ${check.unmerged_commits} commit(s) not on ${task.base_branch}.`
        : '';
      deleteBranch = await ask(`Also delete branch ${check.branch}?${unmerged}`, {
        title: 'Delete branch',
        kind: 'warning',
      });
    }
    await api.deleteTasks([task.id], deleteBranch);
  } catch (e) {
    report(e);
  }
}

// Sequential: each call runs git against the same repo, and one failure shouldn't stop the rest.
async function eachTask(tasks: Task[], verb: string, run: (t: Task) => Promise<unknown>) {
  const problems: string[] = [];
  for (const task of tasks) {
    try {
      const warning = await run(task);
      if (typeof warning === 'string') problems.push(`${task.title}: ${warning}`);
    } catch (e) {
      problems.push(`${task.title}: ${errorMessage(e)}`);
    }
  }
  if (problems.length)
    toast(`${verb} ${tasks.length} task(s) with problems — ${problems.join('; ')}`);
}

export const archiveTasks = (tasks: Task[]) =>
  eachTask(tasks, 'Archived', async (t) => (await awakeApi(t.server)).archiveTask(t.id));

export const restoreTasks = (tasks: Task[]) =>
  eachTask(tasks, 'Restored', async (t) => (await awakeApi(t.server)).restoreTask(t.id));

/** Returns once each server has started; progress shows up as an activity. */
export const deleteTasks = (tasks: Task[], deleteBranches: boolean) =>
  Promise.all(
    [...new Set(tasks.map((t) => t.server))].map((server) =>
      awakeApi(server)
        .then((api) =>
          api.deleteTasks(
            tasks.filter((t) => t.server === server).map((t) => t.id),
            deleteBranches,
          ),
        )
        .catch(report),
    ),
  );
