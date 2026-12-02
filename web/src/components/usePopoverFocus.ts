import { useLayoutEffect, useRef, type RefObject } from 'react';

/** The trigger and its non-modal dialog share a wrapper and a natural Tab order. */
export function usePopoverFocus(wrapper: RefObject<HTMLDivElement | null>, open: boolean, onClose: () => void) {
  const close = useRef(onClose);
  close.current = onClose;
  useLayoutEffect(() => {
    const node = wrapper.current;
    if (!open || !node) return;
    const trigger = node.querySelector<HTMLButtonElement>('[aria-haspopup="dialog"]');
    node.querySelector<HTMLElement>('[role="dialog"]')?.focus({ preventScroll: true });
    const outside = (e: Event) => {
      if (!node.contains(e.target as Node)) close.current();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.isComposing) return;
      e.preventDefault();
      e.stopPropagation();
      trigger?.focus({ preventScroll: true });
      close.current();
    };
    node.addEventListener('keydown', onKey);
    document.addEventListener('pointerdown', outside);
    document.addEventListener('focusin', outside);
    return () => {
      node.removeEventListener('keydown', onKey);
      document.removeEventListener('pointerdown', outside);
      document.removeEventListener('focusin', outside);
    };
  }, [wrapper, open]);
}
