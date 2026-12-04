import { describe, expect, it } from 'vitest';
import { popoverPosition } from './popover';
describe('popover placement', () => {
  const viewport = { width: 375, height: 800 };
  it('clamps a wide menu at the right edge', () => {
    const p = popoverPosition({ left: 340, right: 370, top: 100, bottom: 130 }, { width: 420, height: 200 }, viewport, 'left', false);
    expect(p.left).toBe(8);
    expect(p.width).toBe(359);
  });
  it('flips below when an upward menu has no space', () => {
    const p = popoverPosition({ left: 30, right: 60, top: 40, bottom: 70 }, { width: 220, height: 200 }, viewport, 'left', true);
    expect(p.top).toBe(74);
    expect(p.maxHeight).toBe(718);
  });
  it('flips and constrains the height by available space', () => {
    const p = popoverPosition({ left: 300, right: 334, top: 660, bottom: 694 }, { width: 220, height: 700 }, viewport, 'right', false);
    expect(p.top).toBe(8);
    expect(p.maxHeight).toBe(648);
    expect(p.left).toBe(114);
  });
  it('keeps a pointer-anchored context menu inside a small phone viewport', () => {
    const viewport = { width: 320, height: 400 };
    const p = popoverPosition({ left: 318, right: 318, top: 398, bottom: 398 }, { width: 360, height: 500 }, viewport, 'left', false);
    expect(p.left).toBeGreaterThanOrEqual(8);
    expect(p.left + p.width).toBeLessThanOrEqual(viewport.width - 8);
    expect(p.top).toBeGreaterThanOrEqual(8);
    expect(p.top + p.maxHeight).toBeLessThanOrEqual(viewport.height - 8);
  });
});
