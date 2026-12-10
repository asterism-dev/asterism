export type DetailTab = 'sessions' | 'terminal';
export type Route =
  { name: 'list' } | { name: 'task'; taskKey: string; tab: DetailTab; sessionId: number | null };

const id = (part?: string) => (part && /^\d+$/.test(part) ? Number(part) : null);

function decodeKey(part?: string): string | null {
  if (!part) return null;
  try {
    const key = decodeURIComponent(part);
    return /^(.+\/)?\d+$/.test(key) ? key : null;
  } catch {
    return null;
  }
}

export function parseRoute(hash: string): Route {
  const [kind, keyPart, tabPart, sessionPart] = hash.replace(/^#\/?/, '').split('/');
  const taskKey = kind === 't' ? decodeKey(keyPart) : null;
  if (taskKey === null) return { name: 'list' };
  if (tabPart === 'terminal')
    return { name: 'task', taskKey, tab: 'terminal', sessionId: id(sessionPart) };
  return { name: 'task', taskKey, tab: 'sessions', sessionId: null };
}

export function formatRoute(route: Route): string {
  if (route.name === 'list') return '#/';
  const base = `#/t/${encodeURIComponent(route.taskKey)}`;
  if (route.tab === 'sessions') return base;
  return route.sessionId === null ? `${base}/terminal` : `${base}/terminal/${route.sessionId}`;
}
