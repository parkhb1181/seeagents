import type { SplitSide } from './layout';

/** Where a dragged session (or pane) lands: over a whole pane, or as a new pane beside it. */
export type DropZone = 'replace' | SplitSide;

/** A pane on screen, by its flat layout index. */
export interface DropRect {
  index: number;
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface DropTarget {
  index: number;
  zone: DropZone;
}

/** Share of a pane's width, on each side, that splits into a new column (Claude-desktop style). */
export const SIDE_EDGE = 1 / 3;
/** Share of a pane's height, at the top and bottom, that stacks a new pane in the column. */
export const STACK_EDGE = 0.2;
/** Gap between the pane and the drawn preview. */
const INSET = 8;

/**
 * Zone at a point inside one pane, as fractions of its width (`fx`) and height (`fy`).
 * The outer third on either side splits left/right; a thinner band at the top and
 * bottom stacks; only the middle replaces.
 */
export function zoneAt(fx: number, fy: number, canSplit: boolean, canReplace: boolean): DropZone | null {
  if (canSplit) {
    if (fx < SIDE_EDGE) return 'left';
    if (fx > 1 - SIDE_EDGE) return 'right';
    if (fy < STACK_EDGE) return 'top';
    if (fy > 1 - STACK_EDGE) return 'bottom';
  }
  if (canReplace) return 'replace';
  if (!canSplit) return null;
  // The middle of a pane that cannot be replaced: the nearest edge.
  const edges: [DropZone, number][] = [['left', fx], ['right', 1 - fx], ['top', fy], ['bottom', 1 - fy]];
  return edges.reduce((a, b) => (b[1] < a[1] ? b : a))[0];
}

export interface DropRules {
  canSplit: boolean;
  canReplace: (index: number) => boolean;
  /** Index of the pane already showing the dragged item: dropping on it changes nothing. */
  self: number;
}

/** The pane under (x, y) and the zone in it, or null (outside, hidden, or the dragged pane itself). */
export function dropTargetAt(rects: DropRect[], x: number, y: number, rules: DropRules): DropTarget | null {
  for (const r of rects) {
    if (r.width <= 0 || r.height <= 0) continue;
    if (x < r.left || x >= r.left + r.width || y < r.top || y >= r.top + r.height) continue;
    if (r.index === rules.self) return null;
    const zone = zoneAt((x - r.left) / r.width, (y - r.top) / r.height, rules.canSplit, rules.canReplace(r.index));
    return zone ? { index: r.index, zone } : null;
  }
  return null;
}

/** The box a drop preview covers: the area the dropped item would take in the pane. */
export function previewBox(r: DropRect, zone: DropZone): { left: number; top: number; width: number; height: number } {
  const halfW = r.width / 2;
  const halfH = r.height / 2;
  const box = {
    replace: { left: r.left, top: r.top, width: r.width, height: r.height },
    left: { left: r.left, top: r.top, width: halfW, height: r.height },
    right: { left: r.left + halfW, top: r.top, width: halfW, height: r.height },
    top: { left: r.left, top: r.top, width: r.width, height: halfH },
    bottom: { left: r.left, top: r.top + halfH, width: r.width, height: halfH },
  }[zone];
  return {
    left: box.left + INSET,
    top: box.top + INSET,
    width: Math.max(0, box.width - INSET * 2),
    height: Math.max(0, box.height - INSET * 2),
  };
}
