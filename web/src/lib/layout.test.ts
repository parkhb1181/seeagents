import { describe, expect, it } from 'vitest';
import { EMPTY_LAYOUT, MAX_PANES, layoutReducer, normalizeLayout, paneKey, type LayoutAction } from './layout';
import type { LayoutState, PaneRef } from '../types';

const ref = (id: string, provider: PaneRef['provider'] = 'claude'): PaneRef => ({ provider, id });
const ids = (s: LayoutState) => s.panes.map((p) => p.id);
const run = (state: LayoutState, ...actions: LayoutAction[]) => actions.reduce(layoutReducer, state);
const withPanes = (list: string[], focus = 0): LayoutState => ({ ...EMPTY_LAYOUT, panes: list.map((id) => ref(id)), focus });
const unique = (s: LayoutState) => new Set(s.panes.map(paneKey)).size === s.panes.length;

describe('open (sidebar click)', () => {
  it('creates the first pane', () => {
    const s = run(EMPTY_LAYOUT, { type: 'open', ref: ref('a') });
    expect(ids(s)).toEqual(['a']);
    expect(s.focus).toBe(0);
  });

  it('replaces the focused pane, leaving the others alone', () => {
    const s = run(withPanes(['a', 'b', 'c'], 1), { type: 'open', ref: ref('x') });
    expect(ids(s)).toEqual(['a', 'x', 'c']);
    expect(s.focus).toBe(1);
  });

  it('focuses a session that is already open instead of duplicating it', () => {
    const s = run(withPanes(['a', 'b', 'c'], 0), { type: 'open', ref: ref('c') });
    expect(ids(s)).toEqual(['a', 'b', 'c']);
    expect(s.focus).toBe(2);
  });

  it('returns the same state when nothing changes', () => {
    const before = withPanes(['a', 'b'], 1);
    expect(run(before, { type: 'open', ref: ref('b') })).toBe(before);
  });

  it('treats the same id from another provider as a different session', () => {
    const s = run(withPanes(['a']), { type: 'split', index: 0, ref: ref('a', 'codex') });
    expect(s.panes).toEqual([ref('a'), ref('a', 'codex')]);
  });
});

describe('replace (drop on "Open here")', () => {
  it('puts the session in the target pane and focuses it', () => {
    const s = run(withPanes(['a', 'b'], 0), { type: 'replace', index: 1, ref: ref('x') });
    expect(ids(s)).toEqual(['a', 'x']);
    expect(s.focus).toBe(1);
  });

  it('swaps when the session is open in another pane', () => {
    const s = run(withPanes(['a', 'b', 'c'], 0), { type: 'replace', index: 0, ref: ref('c') });
    expect(ids(s)).toEqual(['c', 'b', 'a']);
    expect(s.focus).toBe(0);
    expect(unique(s)).toBe(true);
  });

  it('only moves focus when dropped on its own pane', () => {
    const s = run(withPanes(['a', 'b'], 0), { type: 'replace', index: 1, ref: ref('b') });
    expect(ids(s)).toEqual(['a', 'b']);
    expect(s.focus).toBe(1);
  });

  it('opens the first pane when there are none', () => {
    expect(ids(run(EMPTY_LAYOUT, { type: 'replace', index: 0, ref: ref('a') }))).toEqual(['a']);
  });
});

describe('split (drop on "Split right" / Ctrl+\\)', () => {
  it('inserts to the right of the target pane and focuses the new pane', () => {
    const s = run(withPanes(['a', 'b'], 0), { type: 'split', index: 0, ref: ref('x') });
    expect(ids(s)).toEqual(['a', 'x', 'b']);
    expect(s.focus).toBe(1);
  });

  it('never exceeds the maximum of four panes', () => {
    const full = withPanes(['a', 'b', 'c', 'd'], 2);
    const s = run(full, { type: 'split', index: 3, ref: ref('x') });
    expect(MAX_PANES).toBe(4);
    expect(s).toBe(full);
  });

  it('moves an already open session instead of duplicating it (left to right)', () => {
    const s = run(withPanes(['a', 'b', 'c'], 0), { type: 'split', index: 2, ref: ref('a') });
    expect(ids(s)).toEqual(['b', 'c', 'a']);
    expect(s.focus).toBe(2);
    expect(unique(s)).toBe(true);
  });

  it('moves an already open session (right to left)', () => {
    const s = run(withPanes(['a', 'b', 'c'], 0), { type: 'split', index: 0, ref: ref('c') });
    expect(ids(s)).toEqual(['a', 'c', 'b']);
    expect(s.focus).toBe(1);
  });

  it('can rearrange even when all four panes are in use', () => {
    const s = run(withPanes(['a', 'b', 'c', 'd'], 0), { type: 'split', index: 3, ref: ref('a') });
    expect(ids(s)).toEqual(['b', 'c', 'd', 'a']);
    expect(s.panes).toHaveLength(4);
  });

  it('is a no-op move when split onto its own pane', () => {
    const s = run(withPanes(['a', 'b'], 0), { type: 'split', index: 1, ref: ref('b') });
    expect(ids(s)).toEqual(['a', 'b']);
    expect(s.focus).toBe(1);
  });

  it('opens the first pane when there are none', () => {
    expect(ids(run(EMPTY_LAYOUT, { type: 'split', index: 0, ref: ref('a') }))).toEqual(['a']);
  });

  it('inserts to the left when dropped on the left edge', () => {
    const s = run(withPanes(['a', 'b'], 1), { type: 'split', index: 1, ref: ref('x'), side: 'left' });
    expect(ids(s)).toEqual(['a', 'x', 'b']);
    expect(s.focus).toBe(1);
  });

  it('can put a new pane first', () => {
    const s = run(withPanes(['a', 'b'], 1), { type: 'split', index: 0, ref: ref('x'), side: 'left' });
    expect(ids(s)).toEqual(['x', 'a', 'b']);
    expect(s.focus).toBe(0);
  });

  it('moves an open session to the left of another', () => {
    const s = run(withPanes(['a', 'b', 'c'], 0), { type: 'split', index: 0, ref: ref('c'), side: 'left' });
    expect(ids(s)).toEqual(['c', 'a', 'b']);
    expect(s.focus).toBe(0);
    expect(unique(s)).toBe(true);
  });
});

describe('close and focus', () => {
  it('keeps focus on the same session when a pane to its left closes', () => {
    const s = run(withPanes(['a', 'b', 'c'], 2), { type: 'close', index: 0 });
    expect(ids(s)).toEqual(['b', 'c']);
    expect(s.focus).toBe(1);
  });

  it('moves focus to the neighbour when the focused last pane closes', () => {
    const s = run(withPanes(['a', 'b', 'c'], 2), { type: 'close', index: 2 });
    expect(ids(s)).toEqual(['a', 'b']);
    expect(s.focus).toBe(1);
  });

  it('can close the last remaining pane', () => {
    const s = run(withPanes(['a']), { type: 'close', index: 0 });
    expect(s.panes).toEqual([]);
    expect(s.focus).toBe(0);
  });

  it('ignores out-of-range indexes', () => {
    const before = withPanes(['a', 'b']);
    expect(run(before, { type: 'close', index: 5 })).toBe(before);
    expect(run(before, { type: 'focus', index: 9 })).toBe(before);
    expect(run(before, { type: 'focus', index: -1 })).toBe(before);
    expect(run(before, { type: 'focus', index: 1 }).focus).toBe(1);
  });
});

describe('view, sidebar and restore', () => {
  it('switches view and toggles the sidebar without touching panes', () => {
    const s = run(withPanes(['a', 'b'], 1), { type: 'view', view: 'single' }, { type: 'sidebar' });
    expect(s.view).toBe('single');
    expect(s.sidebarOpen).toBe(false);
    expect(ids(s)).toEqual(['a', 'b']);
    expect(run(s, { type: 'sidebar', open: true }).sidebarOpen).toBe(true);
  });

  it('restores a saved layout, dropping duplicates, junk and overflow', () => {
    const saved = {
      view: 'single',
      focus: 9,
      sidebarOpen: false,
      panes: [ref('a'), ref('a'), { provider: 'nope', id: 'z' }, { provider: 'codex', id: '' }, null, ref('b'), ref('c'), ref('d'), ref('e')],
    } as unknown as LayoutState;
    const s = run(EMPTY_LAYOUT, { type: 'restore', layout: saved });
    expect(ids(s)).toEqual(['a', 'b', 'c', 'd']);
    expect(s.focus).toBe(3);
    expect(s.view).toBe('single');
    expect(s.sidebarOpen).toBe(false);
  });

  it('falls back to an empty split layout for missing input', () => {
    expect(normalizeLayout(undefined)).toEqual(EMPTY_LAYOUT);
    expect(normalizeLayout(null)).toEqual(EMPTY_LAYOUT);
    expect(normalizeLayout({ panes: 'x' } as unknown as LayoutState)).toEqual(EMPTY_LAYOUT);
  });
});

describe('invariants', () => {
  it('holds under a long mixed sequence of actions', () => {
    const pool = ['a', 'b', 'c', 'd', 'e', 'f'];
    let s = EMPTY_LAYOUT;
    let seed = 7;
    const next = (n: number) => {
      seed = (seed * 1103515245 + 12345) % 2147483648;
      return seed % n;
    };
    for (let i = 0; i < 2000; i += 1) {
      const r = ref(pool[next(pool.length)], next(2) ? 'claude' : 'codex');
      const index = next(5);
      const actions: LayoutAction[] = [
        { type: 'open', ref: r },
        { type: 'replace', index, ref: r },
        { type: 'split', index, ref: r },
        { type: 'close', index },
        { type: 'focus', index },
      ];
      s = layoutReducer(s, actions[next(actions.length)]);
      expect(s.panes.length).toBeLessThanOrEqual(MAX_PANES);
      expect(unique(s)).toBe(true);
      expect(s.focus).toBeGreaterThanOrEqual(0);
      expect(s.focus).toBeLessThanOrEqual(Math.max(0, s.panes.length - 1));
    }
  });
});
