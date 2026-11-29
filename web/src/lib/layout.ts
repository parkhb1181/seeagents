import type { LayoutState, PaneRef } from '../types';

export const MAX_PANES = 4;

export const EMPTY_LAYOUT: LayoutState = { view: 'split', panes: [], focus: 0, sidebarOpen: true };

export type LayoutAction =
  /** Sidebar click: focus it if already open, otherwise show it in the focused pane. */
  | { type: 'open'; ref: PaneRef }
  /** Drop on the "Open here" zone of pane `index`. */
  | { type: 'replace'; index: number; ref: PaneRef }
  /** Drop on the left/right edge of pane `index` (or Ctrl+\ with index = focus). Default side: right. */
  | { type: 'split'; index: number; ref: PaneRef; side?: 'left' | 'right' }
  | { type: 'close'; index: number }
  | { type: 'focus'; index: number }
  | { type: 'view'; view: LayoutState['view'] }
  | { type: 'sidebar'; open?: boolean }
  | { type: 'restore'; layout: Partial<LayoutState> | null | undefined };

export const paneKey = (ref: PaneRef) => `${ref.provider}:${ref.id}`;
const same = (a: PaneRef, b: PaneRef) => a.provider === b.provider && a.id === b.id;
const indexOf = (panes: PaneRef[], ref: PaneRef) => panes.findIndex((p) => same(p, ref));
const clamp = (n: number, max: number) =>
  Math.max(0, Math.min(Number.isFinite(n) ? Math.trunc(n) : 0, max));
const pick = (ref: PaneRef): PaneRef => ({ provider: ref.provider, id: ref.id });

/** Drop malformed entries and duplicates, cap at MAX_PANES, clamp focus. */
export function normalizeLayout(input: Partial<LayoutState> | null | undefined): LayoutState {
  const panes: PaneRef[] = [];
  const raw = Array.isArray(input?.panes) ? input.panes : [];
  for (const p of raw) {
    if (!p || typeof p.id !== 'string' || !p.id) continue;
    if (p.provider !== 'claude' && p.provider !== 'codex') continue;
    if (indexOf(panes, p) >= 0) continue;
    if (panes.length >= MAX_PANES) break;
    panes.push(pick(p));
  }
  return {
    view: input?.view === 'single' ? 'single' : 'split',
    panes,
    focus: clamp(input?.focus ?? 0, Math.max(0, panes.length - 1)),
    sidebarOpen: input?.sidebarOpen !== false,
  };
}

export function layoutReducer(state: LayoutState, action: LayoutAction): LayoutState {
  const last = Math.max(0, state.panes.length - 1);
  switch (action.type) {
    case 'open': {
      const at = indexOf(state.panes, action.ref);
      if (at >= 0) return at === state.focus ? state : { ...state, focus: at };
      if (state.panes.length === 0) return { ...state, panes: [pick(action.ref)], focus: 0 };
      const focus = clamp(state.focus, last);
      const panes = state.panes.slice();
      panes[focus] = pick(action.ref);
      return { ...state, panes, focus };
    }
    case 'replace': {
      if (state.panes.length === 0) return { ...state, panes: [pick(action.ref)], focus: 0 };
      const i = clamp(action.index, last);
      const j = indexOf(state.panes, action.ref);
      if (j === i) return state.focus === i ? state : { ...state, focus: i };
      const panes = state.panes.slice();
      // Already open elsewhere: swap, so no session is ever shown twice.
      if (j >= 0) panes[j] = panes[i];
      panes[i] = pick(action.ref);
      return { ...state, panes, focus: i };
    }
    case 'split': {
      if (state.panes.length === 0) return { ...state, panes: [pick(action.ref)], focus: 0 };
      const i = clamp(action.index, last);
      const target = state.panes[i];
      // Dropped on its own edge: nothing moves.
      if (same(target, action.ref)) return state.focus === i ? state : { ...state, focus: i };
      const panes = state.panes.slice();
      const j = indexOf(panes, action.ref);
      if (j >= 0) {
        // Moving an open pane: take it out first, it does not count against the limit.
        panes.splice(j, 1);
      } else if (panes.length >= MAX_PANES) {
        return state;
      }
      const t = indexOf(panes, target);
      const at = action.side === 'left' ? t : t + 1;
      panes.splice(at, 0, pick(action.ref));
      return { ...state, panes, focus: at };
    }
    case 'close': {
      if (action.index < 0 || action.index >= state.panes.length) return state;
      const panes = state.panes.filter((_, i) => i !== action.index);
      let focus = state.focus;
      if (action.index < focus) focus -= 1;
      return { ...state, panes, focus: clamp(focus, Math.max(0, panes.length - 1)) };
    }
    case 'focus': {
      if (action.index < 0 || action.index >= state.panes.length || action.index === state.focus) {
        return state;
      }
      return { ...state, focus: action.index };
    }
    case 'view':
      return state.view === action.view ? state : { ...state, view: action.view };
    case 'sidebar': {
      const open = action.open ?? !state.sidebarOpen;
      return open === state.sidebarOpen ? state : { ...state, sidebarOpen: open };
    }
    case 'restore':
      return normalizeLayout(action.layout);
  }
}
