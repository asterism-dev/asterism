import type { Session, Subagent } from './types';

const FINISHED = new Set(['done', 'failed', 'ended']);

export function formatDuration(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  if (s < 60) return `${s}s`;
  const pad = (n: number) => String(n).padStart(2, '0');
  if (s < 3600) return `${Math.floor(s / 60)}m ${pad(s % 60)}s`;
  return `${Math.floor(s / 3600)}h ${pad(Math.floor((s % 3600) / 60))}m`;
}

function label(kind: Session['kind']): string {
  if (kind.type === 'agent') return kind.name;
  if (kind.type === 'command') return kind.argv[0] ?? 'command';
  return 'shell';
}

export interface SubagentNode extends Subagent {
  children: SubagentNode[];
}
export interface SessionTree {
  id: number;
  label: string;
  status: Session['status'];
  running: SubagentNode[];
  finished: SubagentNode[];
}

/** Sessions with their subagents nested under parents; finished roots are split off. */
export function buildTree(
  sessions: (Pick<Session, 'id' | 'kind' | 'status'> & { subagents: Subagent[] })[],
): SessionTree[] {
  return sessions.map((session) => {
    const ids = new Set(session.subagents.map((s) => s.id));
    const nodes = new Map<string, SubagentNode>(
      session.subagents.map((s) => [s.id, { ...s, children: [] }]),
    );
    const roots: SubagentNode[] = [];
    for (const node of nodes.values()) {
      const parent = node.parent_id && ids.has(node.parent_id) ? nodes.get(node.parent_id) : null;
      (parent ? parent.children : roots).push(node);
    }
    return {
      id: session.id,
      label: label(session.kind),
      status: session.status,
      running: roots.filter((n) => !FINISHED.has(n.status)),
      finished: roots.filter((n) => FINISHED.has(n.status)),
    };
  });
}
