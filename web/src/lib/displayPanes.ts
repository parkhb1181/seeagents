import { useSyncExternalStore } from 'react';
import { MAX_SAVED_PANES, PANES_PER_DISPLAY } from './layout';

interface WorkspaceScreen {
  width?: number;
  isExtended?: boolean;
}

/** Browser screen widths are CSS pixels, including on Retina/HiDPI displays. */
export function paneLimitForDisplays(nativeCount: number | undefined, screen: WorkspaceScreen | undefined): number {
  const count = nativeCount && Number.isInteger(nativeCount) && nativeCount > 0
    ? nativeCount : screen?.isExtended ? 2 : 1;
  return Math.min(MAX_SAVED_PANES, (count + 1) * PANES_PER_DISPLAY);
}

function readLimit() {
  const count = (window as Window & { __seeagentsDisplayCount?: number }).__seeagentsDisplayCount;
  return paneLimitForDisplays(count, window.screen);
}

function subscribe(notify: () => void) {
  const screen = window.screen as Screen & Partial<EventTarget>;
  window.addEventListener('seeagents-displays', notify);
  window.addEventListener('resize', notify);
  window.addEventListener('focus', notify);
  screen?.addEventListener?.('change', notify);
  return () => {
    window.removeEventListener('seeagents-displays', notify);
    window.removeEventListener('resize', notify);
    window.removeEventListener('focus', notify);
    screen?.removeEventListener?.('change', notify);
  };
}

export function usePaneLimit(phone: boolean): number {
  const limit = useSyncExternalStore(subscribe, readLimit, () => paneLimitForDisplays(1, undefined));
  return phone ? PANES_PER_DISPLAY : limit;
}
