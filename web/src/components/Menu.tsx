import { usePopoverFocus } from './usePopoverFocus';
import { useLayoutEffect, useRef, type KeyboardEvent, type ButtonHTMLAttributes, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import type { MenuAnchor } from './useSessionContextMenu';
import { popoverPosition } from '../lib/popover';

export { DISMISS_MENUS } from './usePopoverFocus';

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

export function MenuItemButton(props: ButtonHTMLAttributes<HTMLButtonElement>) {
  return <button type="button" {...props} />;
}

/** Move between actions while preserving native editing keys in popup text fields. */
export function navigateMenu(event: KeyboardEvent<HTMLDivElement>) {
  if (event.defaultPrevented || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
      event.ctrlKey || event.altKey || event.metaKey || !(event.target instanceof HTMLButtonElement)) return;
  const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('button:not(:disabled)'));
  const at = buttons.indexOf(event.target);
  let next: number;
  switch (event.key) {
    case 'ArrowDown': next = (at + 1) % buttons.length; break;
    case 'ArrowUp': next = (at - 1 + buttons.length) % buttons.length; break;
    case 'Home': next = 0; break;
    case 'End': next = buttons.length - 1; break;
    default: return;
  }
  event.preventDefault();
  buttons[next]?.focus();
}

/** Small popover menu anchored to its (position: relative) parent. Arrow keys move, Esc/outside click close. */
export function Menu({
  label,
  items,
  onClose,
  align = 'left',
  up = false,
  anchor: explicitAnchor,
}: {
  label: string;
  items: MenuItem[];
  onClose: () => void;
  align?: 'left' | 'right';
  /** Open above the anchor (composer controls near the bottom). */
  up?: boolean;
  /** A context menu may be opened at a pointer coordinate or directly on a row. */
  anchor?: MenuAnchor;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const marker = useRef<HTMLSpanElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    const menu = ref.current;
    const parent = marker.current?.parentElement;
    if (!menu || !parent) return;
    trigger.current = explicitAnchor?.element ?? parent.querySelector<HTMLButtonElement>('button[aria-haspopup="menu"][aria-expanded="true"]');
    const anchor = trigger.current ?? parent;
    let frame = 0;
    const place = () => {
      const bounds = anchor.getBoundingClientRect();
      const point = explicitAnchor?.point;
      const rect = point
        ? { left: point.x, right: point.x, top: point.y, bottom: point.y }
        : bounds;
      const size = { width: menu.offsetWidth, height: menu.scrollHeight + 2 };
      const position = popoverPosition(rect, size, { width: window.innerWidth, height: window.innerHeight }, align, up);
      Object.assign(menu.style, { left: position.left + 'px', top: position.top + 'px', maxHeight: Math.min(380, position.maxHeight) + 'px', visibility: 'visible' });
      // Above placement must use the actual capped height, not the full scroll height.
      if (position.top < rect.top) {
        menu.style.top = Math.max(8, Math.min(window.innerHeight - 8 - menu.offsetHeight, rect.top - 4 - menu.offsetHeight)) + 'px';
      }
    };
    const schedule = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(place); };
    place();
    const resize = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(schedule);
    resize?.observe(anchor);
    resize?.observe(menu);
    window.addEventListener('resize', schedule);
    window.addEventListener('scroll', schedule, true);
    return () => {
      cancelAnimationFrame(frame);
      resize?.disconnect();
      window.removeEventListener('resize', schedule);
      window.removeEventListener('scroll', schedule, true);
    };
  }, [align, up, items.length, explicitAnchor]);
  useLayoutEffect(() => {
    const parent = marker.current?.parentElement;
    const active = document.activeElement;
    if (!opener.current) {
      opener.current = explicitAnchor?.element ?? (active instanceof HTMLButtonElement && parent?.contains(active) ? active : trigger.current);
    }
    const current = ref.current?.querySelector<HTMLButtonElement>('button[aria-current="true"]:not(:disabled)');
    (current ?? ref.current?.querySelector<HTMLButtonElement>('button:not(:disabled)') ?? ref.current)?.focus({ preventScroll: true });
  }, []);

  const returnFocus = () => opener.current?.focus({ preventScroll: true });
  usePopoverFocus(ref, true, onClose, { trigger, returnFocus });
  const select = (item: MenuItem) => {
    returnFocus();
    onClose();
    item.onSelect();
  };
  const onKey = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === 'Tab') {
      returnFocus();
      onClose();
    } else if (!event.metaKey && !event.ctrlKey && !event.altKey && event.key.length === 1) {
      const hit = items.find(item => !item.disabled && item.shortcut?.toLowerCase() === event.key.toLowerCase());
      if (hit) {
        event.preventDefault();
        select(hit);
      }
    } else {
      navigateMenu(event);
    }
  };

  const menu = (
    <div ref={ref} role="menu" tabIndex={-1} aria-label={label} className="menu menu-floating" onKeyDown={onKey}>
      {items.map((item) => [
        item.separator ? <hr key={`${item.key}-sep`} className="menu-sep" aria-hidden="true" /> : null,
        item.heading ? <div key={`${item.key}-heading`} className="menu-heading">{item.heading}</div> : null,
        <MenuItemButton
          role="menuitem"
          key={item.key}
          className={item.danger ? 'menu-danger' : undefined}
          disabled={item.disabled}
          aria-current={item.current ? 'true' : undefined}
          onClick={() => select(item)}
        >
          {item.shortcut ? (
            <><span className="menu-text">{item.label}</span><kbd>{item.shortcut.toUpperCase()}</kbd></>
          ) : item.label}
        </MenuItemButton>,
      ])}
    </div>
  );
  if (typeof document === 'undefined') return menu;
  return <><span ref={marker} hidden />{createPortal(menu, document.body)}</>;
}
