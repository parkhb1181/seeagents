import { useEffect, useLayoutEffect, useRef, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { popoverPosition } from '../lib/popover';

export const DISMISS_MENUS = 'seeagents:dismiss-menus';

export interface MenuItem {
  key: string;
  label: ReactNode;
  onSelect: () => void;
  disabled?: boolean;
  current?: boolean;
  /** Draw a divider above this item. */
  separator?: boolean;
  /** Optional heading before the first item in a section. */
  heading?: string;
  /** Destructive action: shown in the failure colour. */
  danger?: boolean;
  /** One key that picks this item while the menu is open (e.g. "P"). */
  shortcut?: string;
}

/** Small popover menu anchored to its (position: relative) parent. Arrow keys move, Esc/outside click close. */
export function Menu({
  label,
  items,
  onClose,
  align = 'left',
  up = false,
}: {
  label: string;
  items: MenuItem[];
  onClose: () => void;
  align?: 'left' | 'right';
  /** Open above the anchor (composer controls near the bottom). */
  up?: boolean;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const marker = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const menu = ref.current;
    const parent = marker.current?.parentElement;
    if (!menu || !parent) return;
    const anchor = parent.querySelector<HTMLElement>('button[aria-expanded="true"]') ?? parent;
    let frame = 0;
    const place = () => {
      const rect = anchor.getBoundingClientRect();
      const size = { width: menu.offsetWidth, height: menu.scrollHeight + 2 };
      const position = popoverPosition(rect, size, { width: window.innerWidth, height: window.innerHeight }, align, up);
      Object.assign(menu.style, { left: position.left + 'px', top: position.top + 'px', maxHeight: Math.min(380, position.maxHeight) + 'px', visibility: 'visible' });
      // Above placement must use the actual capped height, not the full scroll height.
      if (position.top < rect.top) menu.style.top = Math.max(8, rect.top - 4 - menu.offsetHeight) + 'px';
    };
    const schedule = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(place); };
    place();
    const resize = new ResizeObserver(schedule);
    resize.observe(anchor);
    resize.observe(menu);
    window.addEventListener('resize', schedule);
    window.addEventListener('scroll', schedule, true);
    return () => {
      cancelAnimationFrame(frame);
      resize.disconnect();
      window.removeEventListener('resize', schedule);
      window.removeEventListener('scroll', schedule, true);
    };
  }, [align, up, items.length]);
  const opener = useRef<HTMLElement | null>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  const itemsRef = useRef(items);
  itemsRef.current = items;

  useEffect(() => {
    const parent = marker.current?.parentElement;
    if (!opener.current) {
      opener.current = parent?.contains(document.activeElement) ? document.activeElement as HTMLElement
        : parent?.querySelector<HTMLElement>('button[aria-expanded="true"]') ?? null;
    }
    const buttons = () => Array.from(ref.current?.querySelectorAll<HTMLButtonElement>('button:not([disabled])') ?? []);
    const start = buttons();
    (start.find((b) => b.getAttribute('aria-current') === 'true') ?? start[0])?.focus({ preventScroll: true });
    const onDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) closeRef.current();
    };
    const onKey = (e: KeyboardEvent) => {
      if (!ref.current?.contains(e.target as Node) || e.isComposing) return;
      if (e.key === 'Escape') {
        e.stopPropagation();
        closeRef.current();
        opener.current?.focus({ preventScroll: true });
        return;
      }
      if (e.key === 'Tab') {
        opener.current?.focus({ preventScroll: true });
        closeRef.current();
        return;
      }
      if (!e.metaKey && !e.ctrlKey && !e.altKey && e.key.length <= 2) {
        const hit = itemsRef.current.find((i) => !i.disabled && i.shortcut?.toLowerCase() === e.key.toLowerCase());
        if (hit) {
          e.preventDefault();
          opener.current?.focus({ preventScroll: true });
          closeRef.current();
          hit.onSelect();
          return;
        }
      }
      const list = buttons();
      const at = list.indexOf(document.activeElement as HTMLButtonElement);
      let next = -1;
      if (e.key === 'ArrowDown') next = (at + 1) % list.length;
      else if (e.key === 'ArrowUp') next = (at - 1 + list.length) % list.length;
      else if (e.key === 'Home') next = 0;
      else if (e.key === 'End') next = list.length - 1;
      if (next >= 0) {
        e.preventDefault();
        list[next]?.focus();
      }
    };
    const dismiss = () => closeRef.current();
    window.addEventListener(DISMISS_MENUS, dismiss);
    document.addEventListener('mousedown', onDown, true);
    document.addEventListener('keydown', onKey, true);
    return () => {
      window.removeEventListener(DISMISS_MENUS, dismiss);
      document.removeEventListener('mousedown', onDown, true);
      document.removeEventListener('keydown', onKey, true);
    };
  }, []);

  const menu = (
    <div ref={ref} role="menu" aria-label={label} className="menu menu-floating">
      {items.map((item) => [
        item.separator ? <hr key={`${item.key}-sep`} className="menu-sep" aria-hidden="true" /> : null,
        item.heading ? <div key={`${item.key}-heading`} className="menu-heading">{item.heading}</div> : null,
        <button
          key={item.key}
          type="button"
          role="menuitem"
          className={item.danger ? 'menu-danger' : undefined}
          disabled={item.disabled}
          aria-current={item.current ? 'true' : undefined}
          onClick={() => {
            opener.current?.focus({ preventScroll: true });
            onClose();
            item.onSelect();
          }}
        >
          {item.label}
        </button>,
      ])}
    </div>
  );
  if (typeof document === 'undefined') return menu;
  return <><span ref={marker} hidden />{createPortal(menu, document.body)}</>;
}
