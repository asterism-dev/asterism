import { ask } from '@tauri-apps/plugin-dialog';
import { apiFor, errorMessage } from './api';
import { placeNext, type Placement } from './dock/main';
import { homeServer, parseKey, withServer, keyOf } from './serverKey';
import { leaveSettings } from './settingsGuard';
import {
  addSession,
  addTask,
  agentsOf,
  sessionLabel,
  showMenu,
  state,
  toast,
  type MenuItem,
} from './store';
import type { Session, SessionKind } from './types';

const report = (e: unknown) => toast(errorMessage(e));
// Sessions being closed (by entityKey); a second click during the confirm or the daemon's grace period is ignored.
const closing = new Set<string>();

export function startSession(taskKey: string, kind: SessionKind, placement?: Placement) {
  const { server, id } = parseKey(taskKey);
  apiFor(server)
    .startSession(id, kind)
    .then((s) => {
      if (placement) placeNext(s.id, placement);
      addSession(state, withServer(server, s));
    })
    .catch(report);
}

/** Creates a scratch area on the selected task's server and opens it. */
export function newTerminal() {
  const server = state.selectedTask === null ? homeServer() : parseKey(state.selectedTask).server;
  leaveSettings()
    .then(async (left) => {
      if (!left) return;
      const created = await apiFor(server).createScratch();
      const task = withServer(server, created.task);
      addTask(state, task);
      state.projectPage = null;
      state.selectedTask = keyOf(task);
      if (created.session) addSession(state, withServer(server, created.session));
      if (created.warning) toast(created.warning);
    })
    .catch(report);
}

export function newSessionMenu(
  e: MouseEvent,
  taskKey: string,
  groupId?: string,
  extra: MenuItem[] = [],
  floating = false,
) {
  const agents = agentsOf(state, parseKey(taskKey).server).filter((a) => a.available);
  const shell: SessionKind = { type: 'shell' };
  const here: Placement | undefined = groupId
    ? { referenceGroup: groupId, direction: 'within' }
    : undefined;
  showMenu(e, [
    ...agents.map((a) => ({
      label: a.display_name || a.name,
      action: () => startSession(taskKey, { type: 'agent', name: a.name }, here),
    })),
    { label: 'Terminal', action: () => startSession(taskKey, shell, here) },
    // A floating window holds a single group, so there is no below/right inside it.
    ...(groupId && !floating
      ? [
          {
            label: 'Terminal below',
            action: () =>
              startSession(taskKey, shell, { referenceGroup: groupId, direction: 'below' }),
          },
          {
            label: 'Terminal right',
            action: () =>
              startSession(taskKey, shell, { referenceGroup: groupId, direction: 'right' }),
          },
        ]
      : []),
    ...extra,
  ]);
}

export async function closeSession(s: Session) {
  const key = keyOf(s);
  if (closing.has(key)) return;
  closing.add(key);
  try {
    if (s.kind.type === 'agent' && s.status !== 'exited') {
      const stop = await ask(`Stop the running ${sessionLabel(s)} session and close it?`, {
        title: 'Close session',
        kind: 'warning',
      });
      if (!stop) return;
    }
    await apiFor(s.server).removeSession(s.id);
  } catch (e) {
    report(e);
  } finally {
    closing.delete(key);
  }
}
