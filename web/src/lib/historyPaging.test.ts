import { describe, expect, it } from 'vitest';
import type { ChatEvent, SessionEvents } from '../types';
import { applyNewestPage, earlierCursor, eventKey, fillEventGap, prependEarlierPage, type HistoryWindow } from './blocks';

const event = (offset: number, index = 0): ChatEvent => ({
  offset, index, kind: 'assistant', text: `synthetic ${offset}:${index} 🌱`, file: '', failed: false, timestamp: '',
});
const page = (events: ChatEvent[], cursor?: number): SessionEvents => ({
  events, has_older: cursor !== undefined, next_before: cursor ?? null,
});

describe('contiguous history paging', () => {
  it('loads thousands of events without capping the open window, with simultaneous live polls', () => {
    const data = Array.from({ length: 1400 }, (_, i) => [event(i * 10), event(i * 10, 1)]).flat();
    let window: HistoryWindow = { events: [], cursor: undefined };
    window = applyNewestPage(window, page(data.slice(-400), data.at(-400)!.offset));
    const latest = event(14000);
    while (window.cursor !== undefined) {
      const before = window.cursor;
      const available = data.filter(e => e.offset < before);
      const earlier = available.slice(-400);
      // An overlapping poll may commit while the earlier request is pending.
      window = applyNewestPage(window, page([...data.slice(-398), latest], data.at(-398)!.offset));
      window = prependEarlierPage(window, before, page(earlier, available.length > earlier.length ? earlier[0].offset : undefined));
    }
    expect(window.events.map(eventKey)).toEqual([...data, latest].map(eventKey));
    expect(window.events.length).toBe(2801);
  });

  it('advances empty cursors, accepts offset zero, and preserves earlier progress across identical empty polls', () => {
    const newest = page([], 100);
    let window = applyNewestPage({ events: [] }, newest);
    window = prependEarlierPage(window, 100, page([], 50));
    expect(applyNewestPage(window, newest)).toBe(window);
    window = prependEarlierPage(window, 50, page([], 0));
    expect(window.cursor).toBe(0);
    expect(earlierCursor(page([], 0))).toBe(0);
    window = prependEarlierPage(window, 0, page([]));
    expect(window.cursor).toBeUndefined();
  });

  it('keeps rows through a hidden-record gap when a poll cursor overlaps the loaded window', async () => {
    const prior = { events: [event(20), event(35)], cursor: 20 };
    const newest = page([event(100)], 90);
    const filled = await fillEventGap(newest, 35, async before => {
      expect(before).toBe(90);
      return page([], 35);
    });
    const updated = applyNewestPage(prior, filled);
    expect(updated.events.map(eventKey)).toEqual(['20:0', '35:0', '100:0']);
    expect(updated.cursor).toBe(20);
  });

  it('preserves a newer cursor when a poll has already bridged an in-flight older page', () => {
    const prior = { events: [event(100), event(110)], cursor: 100 };
    const updated = applyNewestPage(prior, page([event(90), event(100), event(110), event(120)], 90));
    expect(updated.cursor).toBe(90);
    expect(prependEarlierPage(updated, 100, page([event(70)], 70))).toBe(updated);
    expect(() => prependEarlierPage(prior, 100, page([], 100))).toThrow();
    expect(() => prependEarlierPage(prior, 100, page([event(100)], 90))).toThrow();
    expect(() => prependEarlierPage(prior, 100, { events: [], has_older: true, next_before: null })).toThrow();
  });

  it('resets a disconnected window to a recoverable cursor, then allows the gap to be paged', () => {
    const prior = { events: [event(0), event(10)] };
    let window = applyNewestPage(prior, page([event(100)], 100));
    expect(window.cursor).toBe(100);
    window = prependEarlierPage(window, 100, page([event(0), event(10), event(50)]));
    expect(window.events.map(eventKey)).toEqual(['0:0', '10:0', '50:0', '100:0']);
    expect(window.cursor).toBeUndefined();
  });
});
