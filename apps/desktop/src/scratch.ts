import { sortTasks } from './projects';
import { homeServer } from './serverKey';
import type { Task } from './types';

export const isScratch = (t: Task) => t.project_id === null;

export function scratchGroups(tasks: Task[]): { server: string; tasks: Task[] }[] {
  const byServer = new Map<string, Task[]>();
  for (const t of tasks)
    if (isScratch(t) && !t.archived) byServer.set(t.server, [...(byServer.get(t.server) ?? []), t]);
  const home = homeServer();
  return [...byServer.keys()]
    .sort((a, b) => Number(b === home) - Number(a === home) || a.localeCompare(b))
    .map((server) => ({ server, tasks: sortTasks(byServer.get(server) ?? [], 'activity') }));
}
