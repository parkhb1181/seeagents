import { describe, expect, it } from 'vitest';
import type { Block } from '../lib/blocks';
import { captureEarlierAnchor, newlyGrouped, restoreEarlierAnchor, shouldLoadEarlier, EARLIER_THRESHOLD } from './transcriptScroll';

describe('automatic earlier history', () => {
  const idle = { hasOlder: true, synced: true, loading: false, older: 'idle' };
  it('loads near the top on desktop or a touch-sized viewport, including empty/short pages', () => {
    for (const clientHeight of [320, 820]) {
      expect(shouldLoadEarlier({ scrollTop: EARLIER_THRESHOLD, clientHeight }, idle, false)).toBe(true);
      expect(shouldLoadEarlier({ scrollTop: 0, clientHeight }, idle, false)).toBe(true);
      expect(shouldLoadEarlier({ scrollTop: EARLIER_THRESHOLD + 1, clientHeight }, idle, false)).toBe(false);
    }
  });

  it('does not load automatically when hidden, in flight, failed, unsynced, finished, or jumping', () => {
    const top = { scrollTop: 0, clientHeight: 400 };
    for (const state of [
      { ...idle, older: 'loading' }, { ...idle, older: 'error' },
      { ...idle, loading: true }, { ...idle, synced: false }, { ...idle, hasOlder: false },
    ]) expect(shouldLoadEarlier(top, state, false)).toBe(false);
    expect(shouldLoadEarlier({ ...top, clientHeight: 0 }, idle, false)).toBe(false);
    expect(shouldLoadEarlier(top, idle, true)).toBe(false);
  });
});

describe('earlier page viewport anchor', () => {
  const fakeDom = () => {
    const box = { clientHeight: 300, scrollHeight: 1000, scrollTop: 100, getBoundingClientRect: () => ({ top: 20 }) };
    let blocks = [{ key: '100:0', offset: 85, height: 100 }, { key: '200:0', offset: 185, height: 100 }];
    const inner = { querySelectorAll: () => blocks.map(b => ({
      dataset: { blockKey: b.key },
      getBoundingClientRect: () => ({ top: 20 + b.offset - box.scrollTop, bottom: 20 + b.offset - box.scrollTop + b.height }),
    })) };
    return {
      box: box as unknown as HTMLElement,
      inner: inner as unknown as HTMLElement,
      prepend(height: number, tailGrowth: number) {
        blocks = blocks.map(b => ({ ...b, offset: b.offset + height }));
        box.scrollHeight += height + tailGrowth;
      },
    };
  };
  it('keeps the visible content, not request-time scroll position or concurrent tail growth', () => {
    const { box, inner, prepend } = fakeDom();
    // While the request ran, the user scrolled 30px.
    box.scrollTop = 130;
    const snapshot = captureEarlierAnchor(box, inner)!;
    prepend(800, 500);
    restoreEarlierAnchor(box, inner, snapshot);
    expect(box.scrollTop).toBe(930);
  });
  it('does not double compensate native scroll anchoring', () => {
    const { box, inner, prepend } = fakeDom();
    const snapshot = captureEarlierAnchor(box, inner)!;
    prepend(800, 500);
    box.scrollTop += 800;
    restoreEarlierAnchor(box, inner, snapshot);
    expect(box.scrollTop).toBe(900);
  });
  it('keeps an open command still when a group heading appears above it', () => {
    const box = { clientHeight: 300, scrollHeight: 1000, scrollTop: 100, getBoundingClientRect: () => ({ top: 20 }) };
    let heading = 0;
    const element = (dataset: object, offset: () => number, height: number, items: object[] = []) => ({
      dataset, querySelectorAll: () => items,
      getBoundingClientRect: () => ({ top: 20 + offset() - box.scrollTop, bottom: 20 + offset() - box.scrollTop + height }),
    });
    const items = [0, 1].map(i => element({ recapItem: `${i}:0` }, () => 60 + i * 100 + heading, 100));
    const row = element({ blockKey: '0:0' }, () => 30, 230, items);
    const inner = { querySelectorAll: () => [row] } as unknown as HTMLElement;
    const view = box as unknown as HTMLElement;
    const command = { kind: 'commands', key: '0:0', items: [] } as Block;
    const file = { kind: 'files', key: '9:0', items: [] } as Block;
    const grouped = newlyGrouped([[command]], [[command, file]]);
    expect(grouped).toBe('0:0');
    expect(newlyGrouped([[command, file]], [[command, file, file]])).toBeUndefined();
    const snapshot = captureEarlierAnchor(view, inner, grouped)!;
    heading = 34;
    restoreEarlierAnchor(view, inner, snapshot);
    expect(box.scrollTop).toBe(134);
  });
});
