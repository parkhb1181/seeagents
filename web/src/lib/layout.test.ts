import { describe, expect, it } from 'vitest';
import { EMPTY_LAYOUT, besideIndex, columnsOf, MAX_SAVED_PANES, PANES_PER_DISPLAY, reduceLayout, scaleSizes, normalizeLayout, paneKey, phoneLayout, startsWithoutLayout, type LayoutAction } from './layout';
import type { LayoutState, PaneRef } from '../types';

const layoutReducer = reduceLayout.bind(null, PANES_PER_DISPLAY);
const ref = (id: string, provider: PaneRef['provider'] = 'claude'): PaneRef => ({ provider, id });
const ids = (s: LayoutState) => s.panes.map((p) => p.id);
const run = (state: LayoutState, ...actions: LayoutAction[]) => actions.reduce(layoutReducer, state);
const withPanes = (list: string[], focus = 0): LayoutState => ({ ...EMPTY_LAYOUT, panes: list.map((id) => ref(id)), focus });
const unique = (s: LayoutState) => new Set(s.panes.map(paneKey)).size === s.panes.length;

describe('arrange panes evenly', () => {
  it.each([false, true])('preserves all panes and focus for every supported count (portrait=%s)', portrait => {
    for (let n = 2; n <= MAX_SAVED_PANES; n++) {
      const old = withPanes(Array.from({ length: n }, (_, i) => String(i)), n - 1);
      const action = { type: 'arrange', portrait } as const;
      const next = run({ ...old, view: 'single', sizes: [2000, 8000], heights: [3000, 7000] }, action);
      const rows = columnsOf(next).map(c => c.panes.length);
      expect(Math.max(...rows) - Math.min(...rows)).toBeLessThanOrEqual(1);
      expect(next.panes).toBe(old.panes);
      expect(next.focus).toBe(n - 1);
      expect(next.view).toBe('split');
      expect(next.sizes).toBeUndefined();
      expect(next.heights).toBeUndefined();
      expect(run(next, action)).toBe(next);
      if (n === 4) expect(rows).toEqual([2, 2]);
      if (n === 6) expect(rows).toEqual(portrait ? [3, 3] : [2, 2, 2]);
    }
  });
});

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

  it('honors a four-pane limit when requested by the caller', () => {
    const full = withPanes(['a', 'b', 'c', 'd'], 2);
    const s = run(full, { type: 'split', index: 3, ref: ref('x') });
    expect(PANES_PER_DISPLAY).toBe(4);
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

  it('closes the pane of a trashed session and leaves the rest alone', () => {
    const s = run(withPanes(['a', 'b', 'c'], 2), { type: 'closeRef', ref: ref('b') });
    expect(ids(s)).toEqual(['a', 'c']);
    expect(s.focus).toBe(1);
    const before = withPanes(['a', 'b']);
    expect(run(before, { type: 'closeRef', ref: ref('b', 'codex') })).toBe(before);
    expect(run(before, { type: 'closeRef', ref: ref('z') })).toBe(before);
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

  it('restores a saved layout, dropping duplicates and junk', () => {
    const saved = {
      view: 'single',
      focus: 9,
      sidebarOpen: false,
      panes: [ref('a'), ref('a'), { provider: 'nope', id: 'z' }, { provider: 'codex', id: '' }, null, ref('b'), ref('c'), ref('d'), ref('e')],
    } as unknown as LayoutState;
    const s = run(EMPTY_LAYOUT, { type: 'restore', layout: saved });
    expect(ids(s)).toEqual(['a', 'b', 'c', 'd', 'e']);
    expect(s.focus).toBe(4);
    expect(s.view).toBe('single');
    expect(s.sidebarOpen).toBe(false);
  });

  it('preserves larger layouts on unplug and restores room to split on reconnect', () => {
    const source = withPanes(Array.from({ length: 8 }, (_, i) => String(i)), 7);
    const restored = run(EMPTY_LAYOUT, { type: 'restore', layout: source });
    const add: LayoutAction = { type: 'split', index: 7, ref: ref('new') };
    expect(restored).toEqual(source);
    expect(reduceLayout(4, restored, add)).toBe(restored);
    expect(reduceLayout(8, restored, add)).toBe(restored);
    const moved = reduceLayout(4, restored, { type: 'split', index: 7, ref: ref('0') });
    expect(moved.panes).toHaveLength(8);
    expect(ids(moved).at(-1)).toBe('0');
    expect(reduceLayout(12, moved, add).panes).toHaveLength(9);
  });

  it('caps saved layouts at sixteen and allows resizing a full row', () => {
    const source = withPanes(Array.from({ length: 17 }, (_, i) => String(i)), 16);
    const restored = normalizeLayout(source);
    expect(restored.panes).toHaveLength(MAX_SAVED_PANES);
    expect(restored.focus).toBe(15);
    const sizes = scaleSizes([900, 350, ...Array(14).fill(625)]);
    expect(sizes[0]).toBeGreaterThan(sizes[1]);
    expect(sizes.reduce((a, b) => a + b)).toBe(10000);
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
      expect(s.panes.length).toBeLessThanOrEqual(PANES_PER_DISPLAY);
      expect(unique(s)).toBe(true);
      expect(s.focus).toBeGreaterThanOrEqual(0);
      expect(s.focus).toBeLessThanOrEqual(Math.max(0, s.panes.length - 1));
    }
  });
});

describe('pane widths', () => {
  const sized = (list: string[], sizes: number[], focus = 0): LayoutState => ({ ...withPanes(list, focus), sizes });

  it('stores custom widths and drops them again when they are equal', () => {
    const s = run(withPanes(['a', 'b']), { type: 'resize', sizes: [7000, 3000] });
    expect(s.sizes).toEqual([7000, 3000]);
    const back = run(s, { type: 'resize', sizes: [5000, 5000] });
    expect(back.sizes).toBeUndefined();
    expect(run(s, { type: 'resize', sizes: null }).sizes).toBeUndefined();
  });

  it('keeps every pane above the minimum width', () => {
    const s = run(withPanes(['a', 'b']), { type: 'resize', sizes: [9900, 100] });
    expect(s.sizes![1]).toBeGreaterThanOrEqual(1200);
    expect(s.sizes!.reduce((x, y) => x + y, 0)).toBe(10000);
  });

  it('ignores widths that do not match the pane count', () => {
    const before = withPanes(['a', 'b', 'c']);
    expect(run(before, { type: 'resize', sizes: [5000, 5000] })).toBe(before);
  });

  it('a split takes half of the pane it was dropped on', () => {
    const s = run(sized(['a', 'b'], [7000, 3000]), { type: 'split', index: 0, ref: ref('x') });
    expect(ids(s)).toEqual(['a', 'x', 'b']);
    expect(s.sizes).toEqual([3500, 3500, 3000]);
  });

  it('closing a pane gives its width to the neighbour', () => {
    const s = run(sized(['a', 'b', 'c'], [5000, 3000, 2000]), { type: 'close', index: 1 });
    expect(ids(s)).toEqual(['a', 'c']);
    expect(s.sizes).toEqual([8000, 2000]);
    const first = run(sized(['a', 'b', 'c'], [5000, 3000, 2000]), { type: 'close', index: 0 });
    expect(first.sizes).toEqual([8000, 2000]);
  });

  it('closing down to one pane forgets the widths', () => {
    expect(run(sized(['a', 'b'], [7000, 3000]), { type: 'close', index: 0 }).sizes).toBeUndefined();
  });

  it('replacing a session keeps the slot width', () => {
    const s = run(sized(['a', 'b'], [7000, 3000]), { type: 'replace', index: 1, ref: ref('x') });
    expect(s.sizes).toEqual([7000, 3000]);
  });

  it('restores saved widths only when every pane survived', () => {
    expect(normalizeLayout({ panes: [ref('a'), ref('b')], sizes: [6000, 4000] }).sizes).toEqual([6000, 4000]);
    const dropped = normalizeLayout({ panes: [ref('a'), { provider: 'gpt' as never, id: 'z' }], sizes: [6000, 4000] });
    expect(dropped.sizes).toBeUndefined();
  });
});

describe('stacking panes (top/bottom)', () => {
  it('puts a pane below another in the same column', () => {
    const s = run(withPanes(['a', 'b']), { type: 'split', index: 0, ref: ref('x'), side: 'bottom' });
    expect(ids(s)).toEqual(['a', 'x', 'b']);
    expect(s.rows).toEqual([2, 1]);
    expect(columnsOf(s).map((c) => c.panes.map((p) => p.id))).toEqual([['a', 'x'], ['b']]);
    expect(s.focus).toBe(1);
  });

  it('puts a pane above, and a left/right split adds a column next to the whole column', () => {
    let s = run(withPanes(['a']), { type: 'split', index: 0, ref: ref('x'), side: 'top' });
    expect(ids(s)).toEqual(['x', 'a']);
    s = run(s, { type: 'split', index: 1, ref: ref('y'), side: 'right' });
    expect(columnsOf(s).map((c) => c.panes.map((p) => p.id))).toEqual([['x', 'a'], ['y']]);
  });

  it('closing the last pane of a stack drops the stack back to columns', () => {
    const stacked = run(withPanes(['a', 'b']), { type: 'split', index: 0, ref: ref('x'), side: 'bottom' });
    const s = run(stacked, { type: 'close', index: 1 });
    expect(ids(s)).toEqual(['a', 'b']);
    expect(s.rows).toBeUndefined();
  });

  it('moving an open pane into another column', () => {
    const s = run(withPanes(['a', 'b', 'c']), { type: 'split', index: 0, ref: ref('c'), side: 'bottom' });
    expect(columnsOf(s).map((c) => c.panes.map((p) => p.id))).toEqual([['a', 'c'], ['b']]);
    expect(unique(s)).toBe(true);
  });

  it('keeps custom heights inside a column', () => {
    const stacked = run(withPanes(['a']), { type: 'split', index: 0, ref: ref('x'), side: 'bottom' });
    const s = run(stacked, { type: 'resizeRows', col: 0, sizes: [7000, 3000] });
    expect(s.heights).toEqual([7000, 3000]);
    expect(run(s, { type: 'resizeRows', col: 0, sizes: null }).heights).toBeUndefined();
  });

  it('restores columns only when they match the panes', () => {
    const ok = normalizeLayout({ panes: [ref('a'), ref('b'), ref('c')], rows: [2, 1], sizes: [6000, 4000] });
    expect(ok.rows).toEqual([2, 1]);
    expect(ok.sizes).toEqual([6000, 4000]);
    const bad = normalizeLayout({ panes: [ref('a'), ref('b')], rows: [3] });
    expect(bad.rows).toBeUndefined();
  });
});

describe('terminal tabs', () => {
  const term = { provider: 'terminal' as const, id: 'term-abc', cwd: '/project' };
  it('keeps a terminal folder and identity when restoring, focusing, moving and closing', () => {
    const saved = normalizeLayout({ ...EMPTY_LAYOUT, panes: [ref('a'), term, ref('b')], focus: 1, rows: [2, 1], sizes: [6000, 4000] });
    expect(saved.panes[1]).toEqual(term);
    const moved = run(saved, { type: 'move', from: 1, to: 2 });
    expect(moved.panes).toEqual([ref('a'), ref('b'), term]);
    expect(moved.focus).toBe(2);
    expect(moved.rows).toEqual(saved.rows);
    expect(moved.sizes).toEqual(saved.sizes);
    expect(run(moved, { type: 'focus', index: 0 }).panes).toEqual(moved.panes);
    expect(run(moved, { type: 'close', index: 2 }).panes).toEqual([ref('a'), ref('b')]);
  });
  it('does not silently close a terminal when opening a conversation', () => {
    const before = normalizeLayout({ panes: [term], focus: 0 });
    expect(run(before, { type: 'open', ref: ref('new') }).panes).toEqual([term, ref('new')]);
    expect(run(before, { type: 'replace', index: 0, ref: ref('new') })).toBe(before);
  });
  it('rejects a terminal without a folder and deduplicates restored tabs', () => {
    const bad = { ...term, cwd: '' };
    expect(normalizeLayout({ panes: [bad, term, term] }).panes).toEqual([term]);
  });
});


describe('phone layout restoration', () => {
  const term = (id: string) => ({ provider: 'terminal' as const, id, cwd: '/demo' });
  it('discards an all-terminal desktop layout, allowing a session to open', () => {
    const layout = phoneLayout({ ...EMPTY_LAYOUT, panes: ['a', 'b', 'c', 'd'].map(term), focus: 3 });
    expect(layout.panes).toEqual([]);
    expect(run(layout, { type: 'open', ref: ref('session') }).panes).toEqual([ref('session')]);
  });
  it('preserves focused sessions and flattens incompatible rows', () => {
    const layout = phoneLayout({ ...EMPTY_LAYOUT, panes: [term('a'), ref('b'), ref('c'), ref('d')], focus: 2, rows: [4] });
    expect(layout.panes).toEqual([ref('b'), ref('c'), ref('d')]);
    expect(layout.focus).toBe(1);
    expect(columnsOf(layout).every(c => c.panes.length <= 2)).toBe(true);
  });
});

describe('startsWithoutLayout', () => {
  it('empties only the first workspace of the app run, not one mounted again after Settings', () => {
    expect(startsWithoutLayout(false)).toBe(true);
    expect(startsWithoutLayout(false)).toBe(false);
    expect(startsWithoutLayout(true)).toBe(false);
  });
});

describe('swap (drag a pane onto another, Move left/right)', () => {
  it('trades two panes, keeps the widths in their slots and focuses the moved pane', () => {
    const start: LayoutState = { ...withPanes(['a', 'b', 'c'], 0), sizes: [5000, 2500, 2500] };
    const s = run(start, { type: 'swap', from: 0, to: 2 });
    expect(ids(s)).toEqual(['c', 'b', 'a']);
    expect(s.sizes).toEqual([5000, 2500, 2500]);
    expect(s.focus).toBe(2);
  });

  it('keeps stacked columns as they are', () => {
    const start: LayoutState = { ...withPanes(['a', 'b', 'c']), rows: [2, 1] };
    const s = run(start, { type: 'swap', from: 2, to: 0 });
    expect(ids(s)).toEqual(['c', 'b', 'a']);
    expect(s.rows).toEqual([2, 1]);
    expect(unique(s)).toBe(true);
  });

  it('ignores a swap with itself or out of range', () => {
    const start = withPanes(['a', 'b']);
    expect(run(start, { type: 'swap', from: 1, to: 1 })).toBe(start);
    expect(run(start, { type: 'swap', from: 0, to: 5 })).toBe(start);
    expect(run(start, { type: 'swap', from: -1, to: 0 })).toBe(start);
  });
});

describe('besideIndex', () => {
  it('finds the neighbouring column, on the same row when it has one', () => {
    const flat = withPanes(['a', 'b', 'c']);
    expect(besideIndex(flat, 0, 1)).toBe(1);
    expect(besideIndex(flat, 2, -1)).toBe(1);
    expect(besideIndex(flat, 0, -1)).toBe(-1);
    expect(besideIndex(flat, 2, 1)).toBe(-1);
    // Columns [a, b] and [c]: b (row 1) goes to c, c goes back to a (row 0).
    const stacked: LayoutState = { ...withPanes(['a', 'b', 'c']), rows: [2, 1] };
    expect(besideIndex(stacked, 1, 1)).toBe(2);
    expect(besideIndex(stacked, 2, -1)).toBe(0);
    expect(besideIndex(stacked, 9, 1)).toBe(-1);
  });
});

describe('unsent work and handed-off conversations', () => {
  it('opens a session beside a new-session tab with unsent text instead of replacing it', () => {
    const s = run(withPanes(['a', 'draft:1'], 1), { type: 'open', ref: ref('x'), keepFocused: true });
    expect(ids(s).sort()).toEqual(['a', 'draft:1', 'x']);
    expect(s.panes[s.focus].id).toBe('x');
  });

  it('at the pane limit replaces another pane, and never the one being written in', () => {
    const full = withPanes(['draft:1', ...Array.from({ length: PANES_PER_DISPLAY - 1 }, (_, i) => 's' + i)]);
    const s = run(full, { type: 'open', ref: ref('x'), keepFocused: true });
    expect(s.panes).toHaveLength(PANES_PER_DISPLAY);
    expect(ids(s)).toContain('draft:1');
    expect(ids(s)).toContain('x');
    const alone = withPanes(['draft:1']);
    expect(reduceLayout(1, alone, { type: 'open', ref: ref('x'), keepFocused: true })).toBe(alone);
  });

  it('at the pane limit leaves the other tabs with unsent text alone too', () => {
    const full = withPanes(['draft:1', 'draft:2', 'a']);
    const keep = ['draft:1', 'draft:2'].map(id => paneKey(ref(id)));
    const s = reduceLayout(3, full, { type: 'open', ref: ref('x'), keepFocused: true, keep });
    expect(ids(s)).toEqual(['draft:1', 'draft:2', 'x']);
  });

  it('follows a handoff once when both sessions are open, instead of swapping them forever', () => {
    const s = run(withPanes(['old', 'new', 'c'], 0), { type: 'follow', index: 0, ref: ref('new') });
    expect(ids(s)).toEqual(['new', 'c']);
    expect(s.panes[s.focus].id).toBe('new');
    // Another pane in front keeps the focus.
    const other = run(withPanes(['old', 'new', 'c'], 2), { type: 'follow', index: 0, ref: ref('new') });
    expect(other.panes[other.focus].id).toBe('c');
    expect(ids(run(withPanes(['old', 'c']), { type: 'follow', index: 0, ref: ref('new') }))).toEqual(['new', 'c']);
  });
});

it('has no place for a session when every tab is a terminal or holds unsent work', () => {
  const state = { ...EMPTY_LAYOUT, panes: [{ provider: 'terminal', id: 't' }, { provider: 'claude', id: 'draft' }], focus: 1 } as Parameters<typeof reduceLayout>[1];
  const ref = { provider: 'codex', id: 'x' } as const;
  // The same state tells the workspace to open a window instead.
  expect(reduceLayout(2, state, { type: 'open', ref, keepFocused: true, keep: ['claude:draft'] })).toBe(state);
  expect(reduceLayout(2, state, { type: 'open', ref })).not.toBe(state);
});
