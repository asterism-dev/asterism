import { homeServer, keyOf } from './serverKey';
import type { ForgeStatus, Project, Task, Visibility, Workspace } from './types';

export const COLLAPSED_KEY = 'asterism.collapsedProjects';

// Saved keys are project entityKeys; home ones stay numbers so older saves keep loading.
export function loadCollapsed(): Record<string, boolean> {
  try {
    const ids: unknown = JSON.parse(localStorage.getItem(COLLAPSED_KEY) ?? '[]');
    return Array.isArray(ids)
      ? Object.fromEntries(
          ids
            .filter((id) => typeof id === 'number' || typeof id === 'string')
            .map((id) => [String(id), true]),
        )
      : {};
  } catch {
    return {};
  }
}

export function saveCollapsed(collapsed: Record<string, boolean>) {
  try {
    localStorage.setItem(
      COLLAPSED_KEY,
      JSON.stringify(
        Object.keys(collapsed)
          .filter((key) => collapsed[key])
          .map((key) => (/^\d+$/.test(key) ? Number(key) : key)),
      ),
    );
  } catch {
    // Storage can be unavailable; collapsing still works for this run.
  }
}

export type SortMode = 'alphabetical' | 'activity' | 'added';
export const SORT_KEY = 'asterism.sortMode';

export function loadSortMode(): SortMode {
  try {
    const mode = localStorage.getItem(SORT_KEY);
    return mode === 'alphabetical' || mode === 'activity' ? mode : 'added';
  } catch {
    return 'added';
  }
}

export function saveSortMode(mode: SortMode) {
  try {
    localStorage.setItem(SORT_KEY, mode);
  } catch {
    // Storage can be unavailable; the order still applies for this run.
  }
}

const byName = (a: string, b: string) =>
  a.localeCompare(b, undefined, { sensitivity: 'base', numeric: true });

export function sortTasks(tasks: Task[], mode: SortMode): Task[] {
  const key = (t: Task) => (mode === 'activity' ? t.last_activity_at : t.created_at);
  return [...tasks].sort(
    (a, b) => (mode === 'alphabetical' ? byName(a.title, b.title) : key(b) - key(a)) || b.id - a.id,
  );
}

const inProject = (p: Project, t: Task) => t.server === p.server && t.project_id === p.id;

/** `host/owner/repo` with a lowercase host, so ssh, scp-style and https spellings of one repo match. */
export function normalizeOrigin(url: string | null): string | null {
  if (!url) return null;
  let rest = url.trim();
  const scheme = rest.indexOf('://');
  if (scheme !== -1) rest = rest.slice(scheme + 3);
  else rest = rest.replace(/^([^/:]+):/, '$1/');
  const slash = rest.indexOf('/');
  const authority = slash === -1 ? rest : rest.slice(0, slash);
  const path = slash === -1 ? '' : rest.slice(slash);
  const host = authority.slice(authority.lastIndexOf('@') + 1).toLowerCase();
  return host + path.replace(/\/+$/, '').replace(/\.git$/, '');
}

/** One sidebar row: a home project and the other servers' projects of the same repo. */
export interface SidebarGroup {
  key: string;
  home: Project | null;
  members: Project[];
}

const byPosition = (a: Workspace, b: Workspace) => a.position - b.position || a.id - b.id;

function placedGroups(projects: Project[], workspaces: Workspace[]) {
  const home = homeServer();
  const homeWorkspaces = workspaces.filter((w) => w.server === home).sort(byPosition);
  const place = (p: Project) => {
    if (p.server === home) return p.workspace_id;
    const name = workspaces.find((w) => w.server === p.server && w.id === p.workspace_id)?.name;
    return (homeWorkspaces.find((w) => w.name === name) ?? homeWorkspaces[0])?.id ?? null;
  };
  const groups = new Map<string, SidebarGroup & { workspace: number | null }>();
  const ordered = [
    ...projects.filter((p) => p.server === home),
    ...projects.filter((p) => p.server !== home),
  ];
  for (const p of ordered) {
    const origin = normalizeOrigin(p.origin_url);
    const isHome = p.server === home;
    // Two home projects of one repo (e.g. a copy in another workspace) stay separate rows.
    const key = origin !== null && !(isHome && groups.has(origin)) ? origin : keyOf(p);
    const group = groups.get(key);
    if (group) group.members.push(p);
    else groups.set(key, { key, home: isHome ? p : null, members: [p], workspace: place(p) });
  }
  return [...groups.values()];
}

/** The active home workspace's rows; remote projects join by origin or sit in the home workspace of the same name. */
export function sidebarGroups(
  projects: Project[],
  workspaces: Workspace[],
  activeWorkspace: number | null,
): SidebarGroup[] {
  return placedGroups(projects, workspaces)
    .filter((g) => g.workspace === activeWorkspace)
    .map(({ key, home, members }) => ({ key, home, members }));
}

/** Each project's entityKey → the home workspace whose sidebar shows it. */
export function projectWorkspaces(
  projects: Project[],
  workspaces: Workspace[],
): Map<string, number | null> {
  return new Map(
    placedGroups(projects, workspaces).flatMap((g) =>
      g.members.map((m) => [keyOf(m), g.workspace] as const),
    ),
  );
}

export const rowProject = (g: SidebarGroup): Project => g.home ?? g.members[0];
const inGroup = (g: SidebarGroup, t: Task) => g.members.some((p) => inProject(p, t));

function groupActivity(g: SidebarGroup, tasks: Task[]): number {
  return tasks.reduce(
    (latest, t) => (inGroup(g, t) ? Math.max(latest, t.last_activity_at) : latest),
    rowProject(g).created_at,
  );
}

export function sortGroups(groups: SidebarGroup[], tasks: Task[], mode: SortMode): SidebarGroup[] {
  const key = (g: SidebarGroup) =>
    mode === 'activity' ? groupActivity(g, tasks) : rowProject(g).created_at;
  return [...groups].sort(
    (a, b) =>
      (mode === 'alphabetical'
        ? byName(rowProject(a).name, rowProject(b).name)
        : key(b) - key(a)) || rowProject(b).id - rowProject(a).id,
  );
}

/** The row's tasks shown for a search, or null to hide the row; a matching project name keeps all its tasks. */
export function filterTasks(group: SidebarGroup, tasks: Task[], query: string): Task[] | null {
  const q = query.trim().toLowerCase();
  const own = tasks.filter((t) => inGroup(group, t));
  if (!q || rowProject(group).name.toLowerCase().includes(q)) return own;
  const hits = own.filter(
    (t) => t.title.toLowerCase().includes(q) || t.branch.toLowerCase().includes(q),
  );
  return hits.length ? hits : null;
}

export type ProjectGroup = SidebarGroup & { project: Project; tasks: Task[] };

export function groupProjects(
  groups: SidebarGroup[],
  tasks: Task[],
  query: string,
  mode: SortMode,
): { active: ProjectGroup[]; idle: ProjectGroup[] } {
  const searching = query.trim() !== '';
  const active: ProjectGroup[] = [];
  const idle: ProjectGroup[] = [];
  for (const group of sortGroups(groups, tasks, mode)) {
    const shown = filterTasks(group, tasks, query);
    if (shown === null) continue;
    const project = rowProject(group);
    if (shown.length || searching)
      active.push({ ...group, project, tasks: sortTasks(shown, mode) });
    else idle.push({ ...group, project, tasks: [] });
  }
  return { active, idle };
}

const UNITS: [number, string][] = [
  [31_536_000, 'y'],
  [604_800, 'w'],
  [86_400, 'd'],
  [3_600, 'h'],
  [60, 'm'],
];

export function relativeTime(seconds: number, now: number): string {
  const elapsed = Math.max(0, now - seconds);
  const unit = UNITS.find(([size]) => elapsed >= size);
  return unit ? `${Math.floor(elapsed / unit[0])}${unit[1]}` : 'now';
}

const SAFE_NAME = /^[A-Za-z0-9._-]+$/;

export function repoNameError(name: string): string | null {
  if (!name) return 'Enter a name.';
  if (name === '.' || name === '..' || name.startsWith('-') || !SAFE_NAME.test(name)) {
    return "Use letters, digits, '.', '_' or '-' (not starting with '-').";
  }
  return null;
}

function urlPath(source: string): string | null {
  const scheme = source.indexOf('://');
  if (scheme !== -1) {
    const rest = source.slice(scheme + 3);
    const slash = rest.indexOf('/');
    return slash === -1 ? null : rest.slice(slash);
  }
  const colon = source.indexOf(':');
  if (colon > 0 && !source.slice(0, colon).includes('/')) return source.slice(colon + 1);
  return null;
}

function isGithub(source: string): boolean {
  const rest = source.indexOf('://') !== -1 ? source.slice(source.indexOf('://') + 3) : source;
  const authority = rest.split(/[/:]/)[0] || '';
  return authority.split('@').pop() === 'github.com';
}

export function sourceOwnerRepo(source: string): { owner: string; repo: string } | null {
  const trimmed = source.trim();
  // eslint-disable-next-line no-control-regex -- rejecting control characters is the point
  if (trimmed.startsWith('-') || /[\s\x00-\x1f\x7f]/.test(trimmed)) return null;

  let owner: string | undefined;
  let repo: string | undefined;
  const path = urlPath(trimmed);
  if (path !== null) {
    const segments = path
      .replace(/\/+$/, '')
      .replace(/\.git$/, '')
      .split('/')
      .filter(Boolean);
    if (segments.length < 2) return null;
    if (isGithub(trimmed)) {
      [owner, repo] = segments.slice(0, 2);
    } else {
      [owner, repo] = segments.slice(-2);
    }
  } else {
    const parts = trimmed.split('/');
    if (parts.length !== 2) return null;
    [owner, repo] = parts;
  }
  if (!owner || !repo || repoNameError(owner) || repoNameError(repo)) return null;
  return { owner, repo };
}

export function targetPath(root: string, owner: string, repo: string): string {
  return `${root.replace(/\/+$/, '')}/${owner}/${repo}`;
}

export function visibilityChoices(owner: string, status: ForgeStatus): Visibility[] {
  const ownerLower = owner.toLowerCase();
  const accountLower = status.account?.toLowerCase();
  const isOrg = status.owners.some((org) => org.toLowerCase() === ownerLower);
  const isNotOwn = !accountLower || ownerLower !== accountLower;
  return isOrg && isNotOwn ? ['private', 'public', 'internal'] : ['private', 'public'];
}
