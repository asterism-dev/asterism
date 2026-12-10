import { describe, expect, it } from 'vitest';
import { buildTree, formatDuration } from './agentTree';
import type { Subagent } from './types';

const sub = (id: string, over: Partial<Subagent> = {}): Subagent => ({
  id,
  parent_id: null,
  kind: 'Explore',
  description: id,
  status: 'running',
  started_at: 1,
  ended_at: null,
  server: 'home',
  ...over,
});

describe('agent tree', () => {
  it('nests subagents under parents and splits finished ones', () => {
    const [node] = buildTree([
      {
        id: 1,
        kind: { type: 'agent', name: 'claude' },
        status: 'working',
        subagents: [
          sub('a'),
          sub('b', { status: 'done', ended_at: 5 }),
          sub('c', { parent_id: 'a' }),
          sub('d', { parent_id: 'gone' }),
        ],
      },
    ]);
    expect(node.label).toBe('claude');
    expect(node.running.map((n) => n.id)).toEqual(['a', 'd']);
    expect(node.running[0].children.map((n) => n.id)).toEqual(['c']);
    expect(node.finished.map((n) => n.id)).toEqual(['b']);
  });

  it('labels non-agent sessions and formats durations', () => {
    const [shell] = buildTree([{ id: 2, kind: { type: 'shell' }, status: 'idle', subagents: [] }]);
    expect(shell.label).toBe('shell');
    expect(formatDuration(5)).toBe('5s');
    expect(formatDuration(125)).toBe('2m 05s');
    expect(formatDuration(3720)).toBe('1h 02m');
  });
});
