import { describe, expect, it } from 'vitest';
import { followsScroll, nearBottom, scrollLayoutChanged, scrollToEnd } from './transcriptScroll';

describe('transcript auto-follow', () => {
  const bottom = { scrollTop: 600, scrollHeight: 1000, clientHeight: 400, clientWidth: 800 };

  it('keeps following when typing dots or streamed text extend the content', () => {
    expect(followsScroll({ ...bottom, scrollHeight: 1100 }, bottom, true)).toBe(true);
  });

  it('keeps following when the composer or phone keyboard shrinks the viewport', () => {
    expect(followsScroll({ ...bottom, clientHeight: 250 }, bottom, true)).toBe(true);
  });

  it('keeps following when a narrow viewport resize resets the scroll position', () => {
    expect(followsScroll({ ...bottom, clientWidth: 390, scrollHeight: 1600, scrollTop: 0 }, bottom, true)).toBe(true);
  });

  it('stops following an actual upward scroll away from the bottom', () => {
    expect(followsScroll({ ...bottom, scrollTop: 450 }, bottom, true)).toBe(false);
    expect(followsScroll({ ...bottom, scrollTop: 450, scrollHeight: 1100 }, bottom, true)).toBe(false);
  });

  it('respects a reader in history during subsequent growth', () => {
    const reading = { ...bottom, scrollTop: 450 };
    expect(followsScroll({ ...reading, scrollHeight: 1200 }, reading, false)).toBe(false);
    expect(followsScroll({ ...reading, scrollTop: 500 }, reading, false)).toBe(false);
    expect(followsScroll({ ...reading, clientWidth: 390, scrollHeight: 1600 }, reading, false)).toBe(false);
  });

  it('resumes following when the reader returns near the bottom', () => {
    expect(followsScroll({ ...bottom, scrollTop: 580 }, { ...bottom, scrollTop: 450 }, false)).toBe(true);
  });

  it('keeps following when a larger viewport clamps scrollTop to the new bottom', () => {
    expect(followsScroll({ ...bottom, scrollTop: 400, clientHeight: 600 }, bottom, true)).toBe(true);
  });

  it.each([500, 600, 768, 900])('pins to the actual scroll end after a reply is recorded at %ipx window height', height => {
    const actionHeight = 26;
    const endPadding = actionHeight + 16;
    const view = {
      clientHeight: height - 160, clientWidth: 800, scrollHeight: 1800 + endPadding,
      get scrollTop() { return top; },
      set scrollTop(n: number) { top = Math.max(0, Math.min(n, this.scrollHeight - this.clientHeight)); },
    };
    let top = 0;
    let previous = scrollToEnd(view);
    // A streamed reply is replaced by its recorded action row; the difference
    // is smaller than the near-bottom tolerance but still needs a new pin.
    view.scrollHeight += actionHeight;
    expect(nearBottom(view)).toBe(true);
    expect(scrollLayoutChanged(view, previous)).toBe(true);
    expect(followsScroll(view, previous, true)).toBe(true);
    previous = scrollToEnd(view);
    expect(previous.scrollTop + previous.clientHeight).toBe(previous.scrollHeight);
    // An attachment/approval row reduces the available transcript space.
    view.clientHeight -= 100;
    expect(followsScroll(view, previous, true)).toBe(true);
    previous = scrollToEnd(view);
    const actionBottom = view.scrollHeight - endPadding;
    expect(previous.scrollTop + previous.clientHeight - actionBottom).toBeGreaterThanOrEqual(16);
    expect(actionBottom - actionHeight).toBeGreaterThanOrEqual(previous.scrollTop);
    // Reading history remains independent of composer layout changes.
    view.scrollTop -= 140;
    expect(followsScroll(view, previous, true)).toBe(false);
  });
});
