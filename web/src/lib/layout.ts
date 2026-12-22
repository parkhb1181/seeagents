import type { LayoutPane, LayoutState } from '../types';

export const PANES_PER_DISPLAY = 4;
export const MAX_SAVED_PANES = 16;
/** Pane widths (and heights) are integer weights; a full row (column) adds up to this. */
export const SIZE_TOTAL = 10000;
/** No pane gets narrower (or shorter) than this share. */
export const minSize = (count: number) => Math.min(1200, Math.floor(SIZE_TOTAL / (2 * count)));

export const EMPTY_LAYOUT: LayoutState = { view: 'split', panes: [], focus: 0, sidebarOpen: true };

/** Where a split puts the new pane: a new column left/right, or above/below in the same column. */
export type SplitSide = 'left' | 'right' | 'top' | 'bottom';

export type LayoutAction =
  /** Sidebar click: focus it if already open, otherwise show it in the focused pane. */
  | { type: 'open'; ref: LayoutPane; /** The focused pane holds unsent work: open beside it. */ keepFocused?: boolean; /** Keys of panes with unsent work, not to be replaced for it. */ keep?: string[] }
  /** Pane `index` shows a conversation that went on in `ref`: show that instead, once. */
  | { type: 'follow'; index: number; ref: LayoutPane }
  /** Drop on the "Open here" zone of pane `index`. */
  | { type: 'replace'; index: number; ref: LayoutPane }
  /** Drop on an edge of pane `index` (or Ctrl+\ with index = focus). Default side: right. */
  | { type: 'split'; index: number; ref: LayoutPane; side?: SplitSide }
  | { type: 'close'; index: number }
  /** The pane showing `ref`, if any, closes (its session was moved to the trash). */
  | { type: 'closeRef'; ref: LayoutPane }
  /** Tab dragged from `from` to `to`: the pane moves, the grid of slots stays. */
  | { type: 'move'; from: number; to: number }
  /** Pane `from` and pane `to` trade places (drag a pane header onto another pane, or
   *  Move left/right); the grid of slots and their sizes stay, focus follows the moved pane. */
  | { type: 'swap'; from: number; to: number }
  | { type: 'arrange'; portrait: boolean }
  | { type: 'focus'; index: number }
  | { type: 'view'; view: LayoutState['view'] }
  | { type: 'sidebar'; open?: boolean }
  /** Splitter between columns: new width weights, one per column. `null` = equal widths. */
  | { type: 'resize'; sizes: number[] | null }
  /** Splitter inside column `col`: new height weights for its panes. `null` = equal heights. */
  | { type: 'resizeRows'; col: number; sizes: number[] | null }
  | { type: 'restore'; layout: Partial<LayoutState> | null | undefined };

export const paneKey = (ref: LayoutPane) => `${ref.provider}:${ref.id}`;
const same = (a: LayoutPane, b: LayoutPane) => a.provider === b.provider && a.id === b.id;
const indexOf = (panes: LayoutPane[], ref: LayoutPane) => panes.findIndex((p) => same(p, ref));
const clamp = (n: number, max: number) =>
  Math.max(0, Math.min(Number.isFinite(n) ? Math.trunc(n) : 0, max));
const pick = (ref: LayoutPane): LayoutPane =>
  ref.provider === 'terminal' ? { provider: 'terminal', id: ref.id, cwd: ref.cwd } : { provider: ref.provider, id: ref.id };

/** Valid custom widths for `count` panes, or null (equal widths). */
export function validSizes(sizes: unknown, count: number): number[] | null {
  if (!Array.isArray(sizes) || sizes.length !== count || count < 2) return null;
  if (!sizes.every((n) => typeof n === 'number' && Number.isFinite(n) && n > 0)) return null;
  return scaleSizes(sizes as number[]);
}

/** Scale weights to add up to SIZE_TOTAL, leaving every pane room to resize. */
export function scaleSizes(sizes: number[]): number[] {
  const count = sizes.length;
  if (count === 0) return [];
  const sum = sizes.reduce((a, b) => a + Math.max(0, b), 0) || count;
  let out = sizes.map((n) => (Math.max(0, n) / sum) * SIZE_TOTAL);
  const floor = minSize(count);
  // Raise narrow panes to the floor, taking the space from the wide ones.
  for (let pass = 0; pass < count; pass++) {
    const low = out.filter((n) => n < floor).length;
    if (low === 0) break;
    const need = out.reduce((a, n) => a + (n < floor ? floor - n : 0), 0);
    const spare = out.reduce((a, n) => a + (n > floor ? n - floor : 0), 0);
    out = out.map((n) => (n < floor ? floor : n - (spare > 0 ? ((n - floor) / spare) * need : 0)));
  }
  const ints = out.map((n) => Math.round(n));
  ints[ints.length - 1] += SIZE_TOTAL - ints.reduce((a, b) => a + b, 0);
  return ints;
}

export const equalSizes = (count: number) => Array.from({ length: count }, () => SIZE_TOTAL / count);

/** A column of panes stacked top to bottom. */
export interface Column {
  panes: LayoutPane[];
  /** Flat indexes of its panes in `state.panes`. */
  start: number;
  /** Height weights (custom), or null for equal heights. */
  heights: number[] | null;
}

/** Pane count of each column: `rows` when valid, else one pane per column. */
function rowsOf(state: Pick<LayoutState, 'panes' | 'rows'>): number[] {
  const rows = state.rows;
  if (
    Array.isArray(rows) &&
    rows.length > 0 &&
    rows.every((n) => Number.isInteger(n) && n > 0) &&
    rows.reduce((a, b) => a + b, 0) === state.panes.length
  ) {
    return rows.slice();
  }
  return state.panes.map(() => 1);
}

/** The layout as columns, each with its panes and heights. */
export function columnsOf(state: Pick<LayoutState, 'panes' | 'rows' | 'heights'>): Column[] {
  const rows = rowsOf(state);
  const heights = Array.isArray(state.heights) && state.heights.length === state.panes.length ? state.heights : null;
  const out: Column[] = [];
  let start = 0;
  for (const n of rows) {
    const h = heights ? validSizes(heights.slice(start, start + n), n) : null;
    out.push({ panes: state.panes.slice(start, start + n), start, heights: h });
    start += n;
  }
  return out;
}

/** Column and row of flat pane index `i`. */
export function cellOf(state: Pick<LayoutState, 'panes' | 'rows'>, i: number): { col: number; row: number } {
  const rows = rowsOf(state);
  let start = 0;
  for (let col = 0; col < rows.length; col++) {
    if (i < start + rows[col]) return { col, row: i - start };
    start += rows[col];
  }
  return { col: Math.max(0, rows.length - 1), row: 0 };
}

/**
 * The pane beside pane `i` in the next column (`dir` 1) or the previous one (-1), on the
 * same row or the last row there; -1 when there is no such column.
 */
export function besideIndex(state: Pick<LayoutState, 'panes' | 'rows'>, i: number, dir: -1 | 1): number {
  if (i < 0 || i >= state.panes.length) return -1;
  const columns = columnsOf(state);
  const { col, row } = cellOf(state, i);
  const next = columns[col + dir];
  if (!next) return -1;
  return next.start + Math.min(row, next.panes.length - 1);
}

interface Grid {
  cols: { panes: LayoutPane[]; heights: number[] | null }[];
  widths: number[] | null;
}

function toGrid(state: LayoutState): Grid {
  const cols = columnsOf(state).map((c) => ({ panes: c.panes.slice(), heights: c.heights ? c.heights.slice() : null }));
  return { cols, widths: validSizes(state.sizes, cols.length) };
}

/** Back to flat state; custom sizes are only kept while they differ from equal shares. */
function fromGrid(state: LayoutState, grid: Grid, focusRef: LayoutPane | null): LayoutState {
  const cols = grid.cols.filter((c) => c.panes.length > 0);
  const panes = cols.flatMap((c) => c.panes);
  const rows = cols.map((c) => c.panes.length);
  const { sizes: _s, rows: _r, heights: _h, ...rest } = state; // eslint-disable-line @typescript-eslint/no-unused-vars
  const out: LayoutState = { ...rest, panes };
  if (rows.some((n) => n > 1)) out.rows = rows;
  const widths = grid.widths && grid.widths.length === cols.length ? validSizes(grid.widths, cols.length) : null;
  if (widths && !isEqual(widths)) out.sizes = widths;
  const heights = cols.flatMap((c) => {
    const h = c.heights && c.heights.length === c.panes.length ? validSizes(c.heights, c.panes.length) : null;
    return h && !isEqual(h) ? h : equalSizes(c.panes.length).map(Math.round);
  });
  const anyCustom = cols.some((c) => {
    const h = c.heights && c.heights.length === c.panes.length ? validSizes(c.heights, c.panes.length) : null;
    return h !== null && !isEqual(h);
  });
  if (anyCustom) out.heights = heights;
  const at = focusRef ? indexOf(panes, focusRef) : -1;
  out.focus = at >= 0 ? at : clamp(state.focus, Math.max(0, panes.length - 1));
  return out;
}

const isEqual = (sizes: number[]) => sizes.every((n) => Math.abs(n - SIZE_TOTAL / sizes.length) <= 1);

/** Take a pane out of the grid; its column's neighbour (or the neighbour column) gets the space. */
function removeFromGrid(grid: Grid, ref: LayoutPane): void {
  for (let c = 0; c < grid.cols.length; c++) {
    const col = grid.cols[c];
    const r = indexOf(col.panes, ref);
    if (r < 0) continue;
    col.panes.splice(r, 1);
    if (col.heights) {
      const [freed] = col.heights.splice(r, 1);
      if (col.heights.length > 0) col.heights[Math.max(0, r - 1)] += freed;
      if (col.heights.length < 2) col.heights = null;
    }
    if (col.panes.length === 0) {
      grid.cols.splice(c, 1);
      if (grid.widths) {
        const [freed] = grid.widths.splice(c, 1);
        if (grid.widths.length > 0) grid.widths[Math.max(0, c - 1)] += freed;
      }
    }
    return;
  }
}

function findInGrid(grid: Grid, ref: LayoutPane): { col: number; row: number } | null {
  for (let c = 0; c < grid.cols.length; c++) {
    const r = indexOf(grid.cols[c].panes, ref);
    if (r >= 0) return { col: c, row: r };
  }
  return null;
}

/** Drop malformed entries and duplicates, cap at the storage limit regardless of connected displays, clamp focus. */
export function normalizeLayout(input: Partial<LayoutState> | null | undefined): LayoutState {
  const panes: LayoutPane[] = [];
  const raw = Array.isArray(input?.panes) ? input.panes : [];
  for (const p of raw) {
    if (!p || typeof p.id !== 'string' || !p.id) continue;
    if (p.provider === 'terminal') {
      if (typeof (p as { cwd?: unknown }).cwd !== 'string' || !(p as { cwd: string }).cwd) continue;
    } else if (p.provider !== 'claude' && p.provider !== 'codex' && p.provider !== 'antigravity') continue;
    if (indexOf(panes, p) >= 0) continue;
    if (panes.length >= MAX_SAVED_PANES) break;
    panes.push(pick(p));
  }
  const base: LayoutState = {
    view: input?.view === 'single' ? 'single' : 'split',
    panes,
    focus: clamp(input?.focus ?? 0, Math.max(0, panes.length - 1)),
    sidebarOpen: input?.sidebarOpen !== false,
  };
  // Columns and sizes only survive when every saved pane survived, so they still line up.
  if (raw.length !== panes.length) return base;
  const rows = rowsOf({ panes, rows: input?.rows });
  if (rows.some((n) => n > 1)) base.rows = rows;
  const widths = validSizes(input?.sizes, rows.length);
  if (widths && !isEqual(widths)) base.sizes = widths;
  if (Array.isArray(input?.heights) && input.heights.length === panes.length && base.rows) {
    const grid = toGrid({ ...base, heights: input.heights });
    return fromGrid(base, { ...grid, widths: base.sizes ?? null }, null);
  }
  return base;
}

/** Remote layouts cannot attach to desktop terminals. Keep the focused session
 * when possible and flatten grids that exceed the phone's two-row limit. */
export function phoneLayout(input: LayoutState): LayoutState {
  const layout = normalizeLayout(input);
  const panes = layout.panes.filter(p => p.provider !== 'terminal');
  if (panes.length === layout.panes.length && columnsOf(layout).every(c => c.panes.length <= 2)) return layout;
  const active = layout.panes[layout.focus];
  const focus = active ? panes.findIndex(p => paneKey(p) === paneKey(active)) : -1;
  return { view: layout.view, panes, focus: Math.max(0, focus), sidebarOpen: layout.sidebarOpen };
}

let startupDone = false;

/** Whether this workspace mount should start empty: only the first one after the app
 * opens, when layouts are not restored. Coming back from Settings or Accounts mounts
 * the workspace again; that must keep the panes (and their terminal shells). */
export function startsWithoutLayout(restoreLayout: boolean): boolean {
  const first = !startupDone;
  startupDone = true;
  return first && !restoreLayout;
}

export function reduceLayout(paneLimit: number, state: LayoutState, action: LayoutAction): LayoutState {
  const last = Math.max(0, state.panes.length - 1);
  switch (action.type) {
    case 'open': {
      const at = indexOf(state.panes, action.ref);
      if (at >= 0) return at === state.focus ? state : { ...state, focus: at };
      if (state.panes.length === 0) return { ...state, panes: [pick(action.ref)], focus: 0 };
      let focus = clamp(state.focus, last);
      // A sidebar click is not an explicit terminal close. Keep terminal tabs
      // alive when opening a conversation from the list.
      if (state.panes[focus].provider === 'terminal' || action.keepFocused) {
        if (state.panes.length < paneLimit) return reduceLayout(paneLimit, state, { type: 'split', index: focus, ref: action.ref });
        const kept = focus;
        focus = state.panes.findIndex((p, i) => p.provider !== 'terminal' && i !== kept && !action.keep?.includes(paneKey(p)));
        if (focus < 0) return state;
      }
      const panes = state.panes.slice();
      panes[focus] = pick(action.ref);
      return { ...state, panes, focus };
    }
    case 'follow': {
      const old = state.panes[action.index];
      if (!old || same(old, action.ref)) return state;
      // `replace` would swap two open panes, and the older one would be followed again forever.
      if (indexOf(state.panes, action.ref) < 0) return reduceLayout(paneLimit, state, { type: 'replace', index: action.index, ref: action.ref });
      const closed = reduceLayout(paneLimit, state, { type: 'close', index: action.index });
      return action.index === state.focus ? { ...closed, focus: indexOf(closed.panes, action.ref) } : closed;
    }
    case 'replace': {
      if (state.panes.length === 0) return { ...state, panes: [pick(action.ref)], focus: 0 };
      const i = clamp(action.index, last);
      const j = indexOf(state.panes, action.ref);
      if (j === i) return state.focus === i ? state : { ...state, focus: i };
      if (j < 0 && state.panes[i].provider === 'terminal') return state;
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
      const moving = indexOf(state.panes, action.ref) >= 0;
      // Moving an open pane does not count against the limit.
      if (!moving && state.panes.length >= paneLimit) return state;
      const grid = toGrid(state);
      if (moving) removeFromGrid(grid, action.ref);
      const cell = findInGrid(grid, target);
      if (!cell) return state;
      const ref = pick(action.ref);
      const side = action.side ?? 'right';
      if (side === 'left' || side === 'right') {
        // A new column next to the target's column; it takes half of that column's width.
        const at = side === 'left' ? cell.col : cell.col + 1;
        grid.cols.splice(at, 0, { panes: [ref], heights: null });
        if (grid.widths) {
          const half = grid.widths[cell.col] / 2;
          grid.widths[cell.col] = half;
          grid.widths.splice(at, 0, half);
        }
      } else {
        // Above or below the target in its column; it takes half of the target's height.
        const col = grid.cols[cell.col];
        const at = side === 'top' ? cell.row : cell.row + 1;
        col.panes.splice(at, 0, ref);
        if (col.heights) {
          const half = col.heights[cell.row] / 2;
          col.heights[cell.row] = half;
          col.heights.splice(at, 0, half);
        }
      }
      return fromGrid(state, grid, ref);
    }
    case 'close': {
      if (action.index < 0 || action.index >= state.panes.length) return state;
      const grid = toGrid(state);
      const closing = state.panes[action.index];
      removeFromGrid(grid, closing);
      let focus = state.focus;
      if (action.index < focus) focus -= 1;
      const next = fromGrid(state, grid, null);
      return { ...next, focus: clamp(focus, Math.max(0, next.panes.length - 1)) };
    }
    case 'closeRef': {
      const index = indexOf(state.panes, action.ref);
      return index < 0 ? state : reduceLayout(paneLimit, state, { type: 'close', index });
    }
    case 'move': {
      const n = state.panes.length;
      const from = action.from;
      if (from < 0 || from >= n) return state;
      const to = clamp(action.to, n - 1);
      if (from === to) return state;
      const panes = state.panes.slice();
      const [moved] = panes.splice(from, 1);
      panes.splice(to, 0, moved);
      const focusRef = state.panes[state.focus] ?? null;
      const focus = focusRef ? indexOf(panes, focusRef) : 0;
      return { ...state, panes, focus: Math.max(0, focus) };
    }
    case 'swap': {
      const n = state.panes.length;
      const { from, to } = action;
      if (from < 0 || from >= n || to < 0 || to >= n || from === to) return state;
      const panes = state.panes.slice();
      [panes[from], panes[to]] = [panes[to], panes[from]];
      return { ...state, panes, focus: to };
    }
    case 'focus': {
      if (action.index < 0 || action.index >= state.panes.length || action.index === state.focus) {
        return state;
      }
      return { ...state, focus: action.index };
    }
    case 'arrange': {
      const count = state.panes.length;
      if (count < 2) return state;
      const longSide = Math.ceil(Math.sqrt(count));
      const columns = action.portrait ? Math.ceil(count / longSide) : longSide;
      const rows = Array.from({ length: columns }, (_, i) =>
        Math.floor(count / columns) + Number(i < count % columns));
      if (state.view === 'split' && !state.sizes && !state.heights &&
          rows.every((n, i) => n === (state.rows?.[i] ?? 1))) return state;
      const { sizes: _sizes, heights: _heights, rows: _rows, ...rest } = state;
      return rows.some(n => n > 1) ? { ...rest, view: 'split', rows } : { ...rest, view: 'split' };
    }
    case 'view':
      return state.view === action.view ? state : { ...state, view: action.view };
    case 'sidebar': {
      const open = action.open ?? !state.sidebarOpen;
      return open === state.sidebarOpen ? state : { ...state, sidebarOpen: open };
    }
    case 'resize': {
      const count = rowsOf(state).length;
      if (action.sizes === null) {
        if (!state.sizes) return state;
        const { sizes: _s, ...rest } = state; // eslint-disable-line @typescript-eslint/no-unused-vars
        return rest;
      }
      const sizes = validSizes(action.sizes, count);
      if (!sizes) return state;
      if (isEqual(sizes)) {
        if (!state.sizes) return state;
        const { sizes: _s, ...rest } = state; // eslint-disable-line @typescript-eslint/no-unused-vars
        return rest;
      }
      if (state.sizes && state.sizes.every((n, i) => n === sizes[i])) return state;
      return { ...state, sizes };
    }
    case 'resizeRows': {
      const grid = toGrid(state);
      const col = grid.cols[action.col];
      if (!col) return state;
      col.heights = action.sizes ? validSizes(action.sizes, col.panes.length) : null;
      const focusRef = state.panes[state.focus] ?? null;
      const next = fromGrid(state, grid, focusRef);
      return JSON.stringify(next) === JSON.stringify(state) ? state : next;
    }
    case 'restore':
      return normalizeLayout(action.layout);
  }
}
