import { groupProjects, projectWorkspaces, type ProjectGroup, type SortMode } from '../projects';
import { keyOf } from '../serverKey';
import type { ServerConn } from '../servers';
import { scratchGroups } from '../scratch';
import { isConnected } from '../store';
import type { Project, Task, Workspace } from '../types';

export interface ServerSection {
  server: ServerConn;
  online: boolean;
  active: ProjectGroup[];
  idle: ProjectGroup[];
  terminals: Task[];
}

/** One row per project, so same-origin projects of different servers never share a header. */
export function serverSections(
  conns: ServerConn[],
  projects: Project[],
  workspaces: Workspace[],
  activeWorkspace: number | null,
  tasks: Task[],
  query: string,
  mode: SortMode,
): ServerSection[] {
  const placed = projectWorkspaces(projects, workspaces);
  const needle = query.trim().toLowerCase();
  const searching = needle !== '';
  const scratch = scratchGroups(tasks);
  return conns
    .map((server) => {
      const rows = projects
        .filter((p) => p.server === server.entry.id && placed.get(keyOf(p)) === activeWorkspace)
        .map((p) => ({ key: keyOf(p), home: null, members: [p] }));
      return {
        server,
        online: server.status.state !== 'revoked' && isConnected(server.status),
        terminals: (scratch.find((g) => g.server === server.entry.id)?.tasks ?? []).filter((t) =>
          t.title.toLowerCase().includes(needle),
        ),
        ...groupProjects(rows, tasks, query, mode),
      };
    })
    .filter((s) => !(searching && s.online && !s.active.length && !s.terminals.length));
}
