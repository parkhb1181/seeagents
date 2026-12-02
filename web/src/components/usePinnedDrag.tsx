import { useCallback, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react';
import { sessionKey } from '../lib/status';
import type { BoardSession, SessionMeta } from '../types';

export function usePinnedDrag(
  pinned: BoardSession[],
  meta: Record<string, SessionMeta>,
  update: (key: string, change: SessionMeta) => void,
) {
  const pinnedRef = useRef(pinned);
  pinnedRef.current = pinned;
  const metaRef = useRef(meta);
  metaRef.current = meta;
  const press = useRef<{ key: string; x: number; y: number } | null>(null);
  const dragKeyRef = useRef<string | null>(null);
  const [dragKey, setDragKey] = useState<string | null>(null);
  const [drop, setDrop] = useState<{ kind: 'pin'; before: string | null } | { kind: 'unpin' } | null>(null);
  const dropRef = useRef(drop);
  dropRef.current = drop;
  useEffect(() => {
    const targetAt = (x: number, y: number) => {
      const el = document.elementFromPoint(x, y);
      const before = el?.closest<HTMLElement>('[data-drop-before]');
      if (before) return { kind: 'pin' as const, before: before.dataset.dropBefore ?? null };
      const zone = el?.closest<HTMLElement>('[data-drop]');
      if (zone?.dataset.drop === 'pin') return { kind: 'pin' as const, before: null };
      if (zone?.dataset.drop === 'unpin') return { kind: 'unpin' as const };
      return null;
    };
    const onMove = (e: MouseEvent) => {
      const p = press.current;
      if (!p) return;
      if (!dragKeyRef.current) {
        if (Math.hypot(e.clientX - p.x, e.clientY - p.y) <= 5) return;
        dragKeyRef.current = p.key;
        setDragKey(p.key);
      }
      const target = targetAt(e.clientX, e.clientY);
      const isPinned = Boolean(metaRef.current[p.key]?.pinned);
      // Dropping an unpinned row on the list it is already in does nothing.
      setDrop(target?.kind === 'unpin' && !isPinned ? null : target);
    };
    const onUp = () => {
      const key = dragKeyRef.current;
      const target = dropRef.current;
      press.current = null;
      dragKeyRef.current = null;
      setDragKey(null);
      setDrop(null);
      if (!key || !target) return;
      if (target.kind === 'unpin') {
        update(key, { pinned: false });
        return;
      }
      if (target.before === key) return;
      const order = pinnedRef.current.map(sessionKey).filter((k) => k !== key);
      const at = target.before ? order.indexOf(target.before) : -1;
      order.splice(at < 0 ? order.length : at, 0, key);
      order.forEach((k, i) => update(k, k === key ? { pinned: true, archived: false, pinOrder: i } : { pinOrder: i }));
    };
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
    return () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
    };
  }, [update]);
  const start = useCallback((session: BoardSession, e: ReactMouseEvent) => {
    if (e.button === 0) press.current = { key: sessionKey(session), x: e.clientX, y: e.clientY };
  }, []);
  return { dragKey, drop, start };
}
