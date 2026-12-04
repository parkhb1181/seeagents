import { useEffect, useRef, type MouseEvent, type KeyboardEvent, type PointerEvent } from 'react';
import { DISMISS_MENUS } from './usePopoverFocus';

export interface MenuAnchor {
  element: HTMLButtonElement;
  point?: { x: number; y: number };
}

/** Shared mouse, keyboard and touch entry points for session rows and tabs.
 * A drag/scroll cancels the hold; a completed hold consumes the following tap. */
export function useSessionContextMenu(onOpen: (key: string, anchor: MenuAnchor) => void) {
  const hold = useRef<{ timer: ReturnType<typeof setTimeout>; id: number; x: number; y: number } | null>(null);
  const consumed = useRef<{ key: string; until: number } | null>(null);
  const latest = useRef(onOpen);
  latest.current = onOpen;
  const cancel = () => {
    if (hold.current) clearTimeout(hold.current.timer);
    hold.current = null;
  };
  useEffect(() => {
    window.addEventListener('blur', cancel);
    return () => { cancel(); window.removeEventListener('blur', cancel); };
  }, []);
  const open = (key: string, anchor: MenuAnchor) => {
    window.dispatchEvent(new Event(DISMISS_MENUS));
    latest.current(key, anchor);
  };
  const bindings = (key: string) => ({
    'aria-haspopup': 'menu' as const,
    'aria-keyshortcuts': 'Shift+F10',
    onContextMenu: (e: MouseEvent<HTMLButtonElement>) => {
      e.preventDefault();
      e.stopPropagation();
      const fromTouch = hold.current !== null || (e.nativeEvent as globalThis.PointerEvent).pointerType === 'touch';
      cancel();
      if (consumed.current?.key === key && Date.now() < consumed.current.until) return;
      if (fromTouch) consumed.current = { key, until: Date.now() + 1500 };
      open(key, { element: e.currentTarget, point: e.clientX || e.clientY ? { x: e.clientX, y: e.clientY } : undefined });
    },
    onPointerDown: (e: PointerEvent<HTMLButtonElement>) => {
      cancel();
      consumed.current = null;
      if (e.pointerType !== 'touch' || !e.isPrimary || e.button !== 0) return;
      const element = e.currentTarget;
      const { clientX: x, clientY: y, pointerId: id } = e;
      hold.current = { id, x, y, timer: setTimeout(() => {
        hold.current = null;
        consumed.current = { key, until: Date.now() + 1500 };
        open(key, { element, point: { x, y } });
      }, 500) };
    },
    onPointerMove: (e: PointerEvent<HTMLButtonElement>) => {
      const p = hold.current;
      if (p && p.id === e.pointerId && Math.hypot(e.clientX - p.x, e.clientY - p.y) >= 6) cancel();
    },
    onPointerUp: (e: PointerEvent<HTMLButtonElement>) => {
      cancel();
      if (consumed.current?.key === key && e.pointerType === 'touch') consumed.current.until = Date.now() + 700;
    },
    onPointerCancel: cancel,
    onPointerLeave: cancel,
    onClickCapture: (e: MouseEvent<HTMLButtonElement>) => {
      if (consumed.current?.key === key && Date.now() < consumed.current.until) {
        e.preventDefault();
        e.stopPropagation();
        consumed.current = null;
      }
    },
  });
  const onKeyDown = (key: string, e: KeyboardEvent<HTMLButtonElement>) => {
    if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return false;
    if (e.key !== 'ContextMenu' && !(e.shiftKey && e.key === 'F10')) return false;
    e.preventDefault();
    e.stopPropagation();
    open(key, { element: e.currentTarget });
    return true;
  };
  const wasHeld = (key: string) => consumed.current?.key === key && Date.now() < consumed.current.until;
  return { bindings, onKeyDown, open, wasHeld };
}
