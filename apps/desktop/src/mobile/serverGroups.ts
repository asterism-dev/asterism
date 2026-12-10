import type { ProjectGroup } from '../projects';
import type { ServerConn } from '../servers';

export function serverSections(
  conns: ServerConn[],
  groups: { active: ProjectGroup[] },
): { server: ServerConn; active: ProjectGroup[] }[] {
  return conns.map((server) => ({
    server,
    active: groups.active.filter((g) => g.project.server === server.entry.id),
  }));
}
