import { describe, expect, it } from 'vitest';
import type { Project, Session, Task, Workspace } from './types';
import {
  colorVar,
  defaultFolders,
  nextFreeColor,
  resolveWorkspace,
  slugText,
  waitingByWorkspace,
} from './workspaces';

const ws_ = (id: number, position: number): Workspace => ({
  id,
  name: `w${id}`,
  label: `W${id}`,
  position,
  repos: '',
  worktrees: '',
  color: '',
  server: 'home',
});

describe('resolveWorkspace', () => {
  it('falls back to the first workspace when the stored one is gone', () => {
    const ws = [ws_(2, 1), ws_(1, 0)];
    expect(resolveWorkspace(ws, 2)).toBe(2);
    expect(resolveWorkspace(ws, 99)).toBe(1);
    expect(resolveWorkspace(ws, null)).toBe(1);
    expect(resolveWorkspace([], 1)).toBeNull();
  });
});

describe('waitingByWorkspace', () => {
  it('counts waiting sessions per workspace', () => {
    const projects = [
      { id: 1, workspace_id: 1, server: 'home' },
      { id: 2, workspace_id: 2, server: 'home' },
    ] as Project[];
    const tasks = [
      { id: 1, project_id: 1, server: 'home' },
      { id: 2, project_id: 2, server: 'home' },
      { id: 3, project_id: 2, server: 'home' },
    ] as Task[];
    const waiting = [
      { id: 10, task_id: 2, server: 'home' },
      { id: 11, task_id: 3, server: 'home' },
    ] as Session[];
    expect(waitingByWorkspace(projects, [], tasks, waiting)).toEqual({ 2: 2 });
  });

  it('ignores sessions of scratch tasks', () => {
    const projects = [{ id: 1, workspace_id: 1, server: 'home' }] as Project[];
    const tasks = [
      { id: 1, project_id: 1, server: 'home' },
      { id: 2, project_id: null, server: 'home' },
    ] as Task[];
    const waiting = [
      { id: 10, task_id: 1, server: 'home' },
      { id: 11, task_id: 2, server: 'home' },
    ] as Session[];
    expect(waitingByWorkspace(projects, [], tasks, waiting)).toEqual({ 1: 1 });
  });
});

describe('slugText', () => {
  it('mirrors the daemon slug', () => {
    expect(slugText('  My Work!! 2 ')).toBe('my-work-2');
    expect(slugText('---')).toBe('');
  });
});

describe('defaultFolders', () => {
  it('uses the parent of the default repos path and a fallback slug', () => {
    expect(defaultFolders('/home/a/repos', 'Side Gig')).toEqual({
      repos: '/home/a/side-gig/repos',
      worktrees: '/home/a/side-gig/worktrees',
    });
    expect(defaultFolders('/home/a/repos', '!').repos).toBe('/home/a/workspace/repos');
  });
});

describe('nextFreeColor', () => {
  it('picks the first unused color and cycles when all are taken', () => {
    expect(nextFreeColor([])).toBe('blue');
    expect(nextFreeColor([{ ...ws_(1, 0), color: 'blue' }, ws_(2, 1)])).toBe('green');
    const all = ['blue', 'green', 'amber', 'red', 'purple', 'pink', 'teal', 'slate'].map(
      (color, i) => ({ ...ws_(i, i), color }),
    );
    expect(nextFreeColor(all)).toBe('blue');
  });
});

describe('colorVar', () => {
  it('maps a color to its theme token and none to undefined', () => {
    expect(colorVar('teal')).toBe('var(--ws-teal)');
    expect(colorVar('')).toBeUndefined();
  });
});
