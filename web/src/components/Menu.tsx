import { useEffect, useRef, type ReactNode } from 'react';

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
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  const itemsRef = useRef(items);
  itemsRef.current = items;

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    const buttons = () => Array.from(ref.current?.querySelectorAll<HTMLButtonElement>('button:not([disabled])') ?? []);
    const start = buttons();
    (start.find((b) => b.getAttribute('aria-current') === 'true') ?? start[0])?.focus();
    const onDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) closeRef.current();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        closeRef.current();
        previous?.focus?.();
        return;
      }
      if (e.key === 'Tab') {
        closeRef.current();
        return;
      }
      if (!e.metaKey && !e.ctrlKey && !e.altKey && e.key.length <= 2) {
        const hit = itemsRef.current.find((i) => !i.disabled && i.shortcut?.toLowerCase() === e.key.toLowerCase());
        if (hit) {
          e.preventDefault();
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
    document.addEventListener('mousedown', onDown, true);
    document.addEventListener('keydown', onKey, true);
    return () => {
      document.removeEventListener('mousedown', onDown, true);
      document.removeEventListener('keydown', onKey, true);
    };
  }, []);

  return (
    <div ref={ref} role="menu" aria-label={label} className={`menu menu-${align}${up ? ' menu-up' : ''}`}>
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
            onClose();
            item.onSelect();
          }}
        >
          {item.label}
        </button>,
      ])}
    </div>
  );
}
