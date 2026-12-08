import type { AgentStatus, BoardSession, PaneRef, SessionMeta } from '../types';
import { projectKey, sessionKey } from './status';

export type ArchiveSession = PaneRef & { cwd?: string | null; project?: string | null; folder?: string | null; title?: string; updated_at?: string; status?: AgentStatus };

export function archiveChange(session: ArchiveSession): SessionMeta {
  return {
    archived: true,
    archiveFolder: projectKey(session.cwd ?? null, session.project || session.folder || session.provider),
    pinned: false,
    archiveUpdatedAt: session.updated_at || new Date().toISOString(),
    archiveTitle: session.title || session.id,
    archiveStatus: session.status ?? '',
    archiveRestoredAt: '',
  };
}

/** Keep an old restored session visible for the usual done-session display window. */
export function restoreArchive(): SessionMeta {
  return { archived: false, archiveRestoredAt: new Date().toISOString() };
}

export function archiveMany(sessions: ArchiveSession[]): Record<string, SessionMeta> {
  return Object.fromEntries(sessions.map(s => [sessionKey(s), archiveChange(s)]));
}

/** Do not compare with the time of the poll: only a newer transcript write is activity.
 * Old hidden sessions have no watermark; initialize it on their first observation. */
export function archiveActivity(
  sessions: ArchiveSession[], meta: Record<string, SessionMeta>,
): Record<string, SessionMeta> {
  const changes: Record<string, SessionMeta> = {};
  for (const session of sessions) {
    const key = sessionKey(session);
    const m = meta[key];
    if (!m?.archived || !session.updated_at) continue;
    const updated = Date.parse(session.updated_at);
    if (!Number.isFinite(updated)) continue;
    const previous = Date.parse(m.archiveUpdatedAt ?? '');
    if (!Number.isFinite(previous)) {
      changes[key] = { archiveUpdatedAt: session.updated_at, archiveTitle: session.title || session.id, archiveStatus: session.status ?? '' };
    } else if (
      updated > previous ||
      // The board timestamps have second precision. Also notice a new live state
      // within the same second, but never a stale/older snapshot.
      (updated === previous && m.archiveStatus && session.status !== m.archiveStatus &&
        (session.status === 'running' || session.status === 'needs'))
    ) {
      changes[key] = restoreArchive();
    }
  }
  return changes;
}

/** Pinned sessions are deliberate exceptions to the bulk cleanup. */
export function finishedToArchive(sessions: BoardSession[], meta: Record<string, SessionMeta>) {
  return sessions.filter(s => s.status === 'done' && !meta[sessionKey(s)]?.archived && !meta[sessionKey(s)]?.pinned);
}

export function selectSession(
  order: string[], selected: ReadonlySet<string>, anchor: string | null, key: string,
  shift: boolean, toggle: boolean,
): Set<string> {
  const at = order.indexOf(key);
  const from = anchor === null ? -1 : order.indexOf(anchor);
  if (shift && from >= 0 && at >= 0) {
    const range = order.slice(Math.min(from, at), Math.max(from, at) + 1);
    return new Set(toggle ? [...selected, ...range] : range);
  }
  const next = new Set(toggle ? selected : []);
  if (toggle && next.has(key)) next.delete(key);
  else next.add(key);
  return next;
}
