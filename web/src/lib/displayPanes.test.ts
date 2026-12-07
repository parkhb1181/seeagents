import { describe, expect, it } from 'vitest';
import { paneLimitForDisplays } from './displayPanes';

describe('display-aware pane limits', () => {
  it('allows eight panes on one display and four more per additional display', () => {
    expect([1, 2, 3, 4, 5].map(n => paneLimitForDisplays(n, { width: 1440, isExtended: true })))
      .toEqual([8, 12, 16, 16, 16]);
  });

  it('uses a wide single screen and privacy-preserving browser signals', () => {
    expect(paneLimitForDisplays(1, { width: 2559 })).toBe(8);
    expect(paneLimitForDisplays(1, { width: 2560 })).toBe(8);
    expect(paneLimitForDisplays(undefined, { isExtended: true })).toBe(12);
    expect(paneLimitForDisplays(undefined, undefined)).toBe(8);
    expect(paneLimitForDisplays(0, { width: 1024 })).toBe(8);
  });
});
