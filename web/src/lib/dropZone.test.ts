import { describe, expect, it } from 'vitest';
import { dropTargetAt, previewBox, zoneAt, type DropRect } from './dropZone';

const rules = { canSplit: true, canReplace: () => true, self: -1 };
// Three panes side by side, 300 px wide, 600 px tall.
const rects: DropRect[] = [0, 1, 2].map((index) => ({ index, left: index * 300, top: 0, width: 300, height: 600 }));

describe('zoneAt', () => {
  it('splits on the outer third of either side and replaces only in the middle', () => {
    expect(zoneAt(0.3, 0.5, true, true)).toBe('left');
    expect(zoneAt(0.7, 0.5, true, true)).toBe('right');
    expect(zoneAt(0.5, 0.5, true, true)).toBe('replace');
    expect(zoneAt(0.5, 0.1, true, true)).toBe('top');
    expect(zoneAt(0.5, 0.9, true, true)).toBe('bottom');
    // A corner prefers the side split.
    expect(zoneAt(0.1, 0.05, true, true)).toBe('left');
  });

  it('replaces everywhere when no split fits, and splits to the nearest edge when it cannot replace', () => {
    expect(zoneAt(0.05, 0.5, false, true)).toBe('replace');
    expect(zoneAt(0.45, 0.25, true, false)).toBe('top');
    expect(zoneAt(0.5, 0.5, false, false)).toBeNull();
  });
});

describe('dropTargetAt', () => {
  it('finds the pane and zone under the pointer', () => {
    expect(dropTargetAt(rects, 450, 300, rules)).toEqual({ index: 1, zone: 'replace' });
    expect(dropTargetAt(rects, 880, 300, rules)).toEqual({ index: 2, zone: 'right' });
    expect(dropTargetAt(rects, 320, 300, rules)).toEqual({ index: 1, zone: 'left' });
    expect(dropTargetAt(rects, 950, 300, rules)).toBeNull();
  });

  it('ignores the dragged pane itself and hidden panes', () => {
    expect(dropTargetAt(rects, 450, 300, { ...rules, self: 1 })).toBeNull();
    const hidden = [{ index: 0, left: 0, top: 0, width: 0, height: 0 }, rects[1]];
    expect(dropTargetAt(hidden, 0, 0, rules)).toBeNull();
  });

  it('asks per pane whether it can be replaced', () => {
    const noTerminal = { ...rules, canSplit: false, canReplace: (i: number) => i !== 0 };
    expect(dropTargetAt(rects, 150, 300, noTerminal)).toBeNull();
    expect(dropTargetAt(rects, 450, 300, noTerminal)).toEqual({ index: 1, zone: 'replace' });
  });
});

describe('previewBox', () => {
  it('covers the half the new pane would take, inset from the pane edges', () => {
    const r = rects[1];
    expect(previewBox(r, 'right')).toEqual({ left: 458, top: 8, width: 134, height: 584 });
    expect(previewBox(r, 'left')).toEqual({ left: 308, top: 8, width: 134, height: 584 });
    expect(previewBox(r, 'bottom')).toEqual({ left: 308, top: 308, width: 284, height: 284 });
    expect(previewBox(r, 'replace')).toEqual({ left: 308, top: 8, width: 284, height: 584 });
  });
});
