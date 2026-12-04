import { describe, expect, it } from 'vitest';
import { followsScroll } from './transcriptScroll';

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
});
