import { useCallback, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react';
import { groupByProject, sessionKey } from '../lib/status';
import type { BoardSession, SessionMeta } from '../types';

export function usePinnedDrag(
  pinned: BoardSession[],
  sessions: BoardSession[],
  meta: Record<string, SessionMeta>,
  update: (key: string, change: SessionMeta) => void,
) {
  const pinnedRef = useRef(pinned);
  pinnedRef.current = pinned;
  const rowData = useRef({ sessions, meta });
  rowData.current = { sessions, meta };
  const placePin = useCallback((key: string, before: string | null, group: string) => {
    if (key === before) return;
    // Include pins outside the current sidebar search when assigning positions.
    const { sessions, meta } = rowData.current;
    const all = groupByProject(sessions, meta).groups.find(group => group.key === 'pinned');
    const order = (all?.sessions ?? []).map(sessionKey).filter(k => k !== key);
    const at = before ? order.indexOf(before) : -1;
    order.splice(at < 0 ? order.length : at, 0, key);
    order.forEach((k, i) => {
      if (k === key) update(k, { pinned: true, archived: false, pinGroup: group, pinOrder: i });
      else if (meta[k]?.pinOrder !== i) update(k, { pinOrder: i });
    });
  }, [update]);
  const movePin = useCallback((key: string, step: -1 | 1) => {
    const group = rowData.current.meta[key]?.pinGroup || '';
    const visible = pinnedRef.current.map(sessionKey).filter(k => (rowData.current.meta[k]?.pinGroup || '') === group);
    const at = visible.indexOf(key);
    if (at >= 0 && visible[at + step]) placePin(key, visible[at + (step < 0 ? -1 : 2)] ?? null, group);
  }, [placePin]);
  const press = useRef<{ key: string; x: number; y: number } | null>(null);
  const dragKeyRef = useRef<string | null>(null);
  const [dragKey, setDragKey] = useState<string | null>(null);
  const [drop, setDrop] = useState<{ kind: 'pin'; before: string | null; group: string } | { kind: 'unpin' } | null>(null);
  const dropRef = useRef(drop);
  dropRef.current = drop;
  useEffect(() => {
    const targetAt = (x: number, y: number) => {
      const el = document.elementFromPoint(x, y);
      const group = el?.closest<HTMLElement>('[data-pin-group]')?.dataset.pinGroup || '';
      const before = el?.closest<HTMLElement>('[data-drop-before]');
      if (before) return { kind: 'pin' as const, group, before: before.dataset.dropBefore ?? null };
      const zone = el?.closest<HTMLElement>('[data-drop]');
      if (zone?.dataset.drop === 'pin') return { kind: 'pin' as const, group, before: null };
      if (zone?.dataset.drop === 'unpin') return { kind: 'unpin' as const };
      return null;
    };
    const end = () => {
      press.current = null;
      dragKeyRef.current = null;
      setDragKey(null);
      setDrop(null);
    };
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') end(); };
    const onMove = (e: MouseEvent) => {
      const p = press.current;
      if (!p) return;
      // The button was released where this window could not see it.
      if (!(e.buttons & 1)) { end(); return; }
      if (!dragKeyRef.current) {
        if (Math.hypot(e.clientX - p.x, e.clientY - p.y) <= 5) return;
        dragKeyRef.current = p.key;
        setDragKey(p.key);
      }
      const target = targetAt(e.clientX, e.clientY);
      const isPinned = Boolean(rowData.current.meta[p.key]?.pinned);
      // Dropping an unpinned row on the list it is already in does nothing.
      setDrop(target?.kind === 'unpin' && !isPinned ? null : target);
    };
    const onUp = () => {
      const key = dragKeyRef.current;
      const target = dropRef.current;
      end();
      if (!key || !target) return;
      if (target.kind === 'unpin') {
        update(key, { pinned: false, pinGroup: '' });
        return;
      }
      placePin(key, target.before, target.group);
    };
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('blur', end);
    return () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('blur', end);
    };
  }, [placePin, update]);
  const start = useCallback((session: BoardSession, e: ReactMouseEvent) => {
    if (e.button === 0) press.current = { key: sessionKey(session), x: e.clientX, y: e.clientY };
  }, []);
  return { dragKey, drop, start, movePin };
}
