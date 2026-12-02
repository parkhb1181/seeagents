import { useLayoutEffect, useRef, type RefObject } from 'react';

export const DISMISS_MENUS = 'seeagents:dismiss-menus';

type MenuFocus = {
  trigger?: RefObject<HTMLButtonElement | null>;
  returnFocus?: () => void;
};

/** Inline cards contain their trigger. A portaled menu supplies its trigger explicitly. */
export function usePopoverFocus(
  ref: RefObject<HTMLDivElement | null>, open: boolean, onClose: () => void, menu?: MenuFocus,
) {
  const latest = useRef({ onClose, menu });
  latest.current = { onClose, menu };
  const isMenu = menu !== undefined;
  useLayoutEffect(() => {
    const node = ref.current;
    if (!open || !node) return;
    const inlineTrigger = node.querySelector<HTMLButtonElement>('[aria-haspopup="dialog"]');
    if (!isMenu) node.querySelector<HTMLElement>('[role="dialog"]')?.focus({ preventScroll: true });
    const outside = (event: Event) => {
      const target = event.target as Node;
      if (!node.contains(target) && !latest.current.menu?.trigger?.current?.contains(target)) {
        latest.current.onClose();
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.isComposing || event.keyCode === 229) return;
      event.preventDefault();
      event.stopPropagation();
      const { onClose, menu } = latest.current;
      if (menu?.returnFocus) menu.returnFocus();
      else (menu?.trigger?.current ?? inlineTrigger)?.focus({ preventScroll: true });
      onClose();
    };
    const dismiss = () => latest.current.onClose();
    if (isMenu) window.addEventListener(DISMISS_MENUS, dismiss);
    node.addEventListener('keydown', onKey);
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('focusin', outside, true);
    return () => {
      if (isMenu) window.removeEventListener(DISMISS_MENUS, dismiss);
      node.removeEventListener('keydown', onKey);
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('focusin', outside, true);
    };
  }, [ref, open, isMenu]);
}
