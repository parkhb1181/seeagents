import { sessionKey } from './status';
import type { BoardSession, SessionMeta, Settings } from '../types';

export function groupPins(pinned: BoardSession[], meta: Record<string, SessionMeta>, groups: Settings['pinGroups']) {
  const namedGroups = Object.entries(groups ?? {}).flatMap(([id, group]) => group ? [{ id, ...group }] : [])
    .sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
  const byPinGroup = new Map<string, BoardSession[]>();
  const siblings = new Map<string, BoardSession[]>();
  for (const session of pinned) {
    const key = sessionKey(session);
    const assigned = meta[key]?.pinGroup;
    const id = assigned && groups?.[assigned] ? assigned : '';
    const rows = byPinGroup.get(id) ?? [];
    rows.push(session);
    byPinGroup.set(id, rows);
    siblings.set(key, rows);
  }
  return { namedGroups, byPinGroup, siblings };
}
