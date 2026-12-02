import { useEffect, useRef, type KeyboardEvent, type PointerEvent } from 'react';
import { MIN_SIZE, SIZE_TOTAL, equalSizes, scaleSizes } from '../lib/layout';

/** One keyboard step: 2% of the row. */
const STEP = SIZE_TOTAL / 50;

/**
 * Draggable border between pane `index` and `index + 1`.
 * While dragging it only calls `onLive` (no settings write); the final widths go to `onCommit`.
 */
export function Splitter({
  index,
  sizes,
  label,
  onLive,
  onCommit,
  axis = 'x',
}: {
  /** `x`: between columns (drag left/right). `y`: between stacked panes (drag up/down). */
  axis?: 'x' | 'y';
  index: number;
  /** Current width weights of every pane. */
  sizes: number[];
  label: string;
  onLive: (sizes: number[] | null) => void;
  onCommit: (sizes: number[] | null) => void;
}) {
  const frame = useRef(0);
  useEffect(() => () => cancelAnimationFrame(frame.current), []);
  const drag = useRef<{ x: number; width: number; start: number[]; last: number[] } | null>(null);

  /** Move the border by `delta` weight units, keeping both neighbours above the minimum. */
  const moved = (start: number[], delta: number) => {
    const pair = start[index] + start[index + 1];
    const min = Math.min(MIN_SIZE, pair / 2);
    const left = Math.max(min, Math.min(pair - min, start[index] + delta));
    const next = start.slice();
    next[index] = left;
    next[index + 1] = pair - left;
    return scaleSizes(next);
  };

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const row = e.currentTarget.parentElement;
    if (!row) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    const box = row.getBoundingClientRect();
    drag.current = {
      x: axis === 'x' ? e.clientX : e.clientY,
      width: (axis === 'x' ? box.width : box.height) || 1,
      start: sizes,
      last: sizes,
    };
  };

  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    const at = axis === 'x' ? e.clientX : e.clientY;
    const next = moved(d.start, ((at - d.x) / d.width) * SIZE_TOTAL);
    d.last = next;
    if (!frame.current) frame.current = requestAnimationFrame(() => {
      frame.current = 0;
      if (drag.current) onLive(drag.current.last);
    });
  };

  const finish = (e: PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    drag.current = null;
    cancelAnimationFrame(frame.current);
    frame.current = 0;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    onLive(null);
    if (e.type === 'pointerup') onCommit(d.last);
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    let next: number[] | null | undefined;
    const back = axis === 'x' ? 'ArrowLeft' : 'ArrowUp';
    const fwd = axis === 'x' ? 'ArrowRight' : 'ArrowDown';
    if (e.key === back) next = moved(sizes, -STEP);
    else if (e.key === fwd) next = moved(sizes, STEP);
    else if (e.key === 'Enter' || e.key === 'Home') next = null;
    if (next === undefined) return;
    e.preventDefault();
    onCommit(next);
  };

  const share = Math.round((sizes[index] / SIZE_TOTAL) * 100);
  return (
    <div
      className={`splitter splitter-${axis}`}
      role="separator"
      aria-orientation={axis === 'x' ? 'vertical' : 'horizontal'}
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={share}
      tabIndex={0}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={finish}
      onPointerCancel={finish}
      onDoubleClick={() => onCommit(null)}
      onKeyDown={onKeyDown}
    />
  );
}

/** Width weights to draw with: custom ones, or equal shares. */
export function drawnSizes(sizes: number[] | undefined, count: number): number[] {
  return sizes && sizes.length === count ? sizes : equalSizes(count);
}
