// Which split columns the desktop shows when the window is too narrow for all of them.
// Columns that do not fit are hidden (still listed in the tab strip and kept mounted)
// instead of scrolling the split sideways, and the focused column is always among them.

/** Narrowest useful conversation column (matches the CSS `min-width` of `.pane-col`). */
export const MIN_COLUMN_WIDTH = 280;

/** Width of a splitter: 1px, or a finger's width on a touch screen (same query as a11y.css). */
export function splitterWidth(): number {
  return typeof window !== 'undefined' && window.matchMedia?.('(hover: none), (any-pointer: coarse)').matches ? 44 : 1;
}

/** How many columns fit side by side, with a splitter between each pair. */
export function columnsThatFit(width: number, min = MIN_COLUMN_WIDTH, gap = 1): number {
  if (!(width > 0)) return Infinity;
  return Math.max(1, Math.floor((width + gap) / (min + gap)));
}

/**
 * The shown run of columns `[start, end)`: all of them when they fit, else `fit` columns
 * that include the focused one, moving as little as possible from the previous start.
 */
export function visibleColumns(total: number, fit: number, focusCol: number, prevStart = 0): { start: number; end: number } {
  if (total <= fit) return { start: 0, end: total };
  const focus = Math.min(Math.max(0, focusCol), total - 1);
  let start = Math.min(Math.max(0, prevStart), total - fit);
  if (focus < start) start = focus;
  else if (focus >= start + fit) start = focus - fit + 1;
  return { start, end: start + fit };
}
