import { afterEach, describe, expect, it } from 'vitest';
import { isScratch, scratchGroups } from './scratch';
import { setHomeServer } from './serverKey';
import type { Task } from './types';

const task = (
  id: number,
  server: string,
  project_id: number | null,
  activity: number,
  archived = false,
) =>
  ({
    id,
    server,
    project_id,
    last_activity_at: activity,
    created_at: 0,
    archived,
    title: `t${id}`,
  }) as Task;

afterEach(() => setHomeServer('home'));

describe('isScratch', () => {
  it('is true only for project-less tasks', () => {
    expect(isScratch(task(1, 'home', null, 0))).toBe(true);
    expect(isScratch(task(2, 'home', 0, 0))).toBe(false);
    expect(isScratch(task(3, 'home', 7, 0))).toBe(false);
  });
});

describe('scratchGroups', () => {
  it('groups live scratch tasks per server, home first, newest activity first', () => {
    setHomeServer('me');
    const tasks = [
      task(1, 'b-remote', null, 5),
      task(2, 'me', null, 1),
      task(3, 'me', 4, 9),
      task(4, 'me', null, 3),
      task(5, 'me', null, 8, true),
      task(6, 'a-remote', null, 2),
    ];
    expect(scratchGroups(tasks).map((g) => [g.server, g.tasks.map((t) => t.id)])).toEqual([
      ['me', [4, 2]],
      ['a-remote', [6]],
      ['b-remote', [1]],
    ]);
  });

  it('is empty without scratch tasks', () => {
    expect(scratchGroups([task(1, 'home', 1, 0)])).toEqual([]);
  });
});
