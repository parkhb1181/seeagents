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

  it('replaces a stale phone cache on the first verified page, then preserves prepended history', () => {
    const cached = { events: [event(10), event(20), event(30)], cursor: 10 };
    const verified = page([event(20), event(30), event(40)], 20);
    const first = applyNewestPage(cached, verified, true);
    expect(first.events.map(eventKey)).toEqual(['20:0', '30:0', '40:0']);
    expect(first.cursor).toBe(20);
    const earlier = prependEarlierPage(first, 20, page([event(10)], 10));
    const next = applyNewestPage(earlier, page([event(30), event(40), event(50)], 30));
    expect(next.events.map(eventKey)).toEqual(['10:0', '20:0', '30:0', '40:0', '50:0']);
    expect(next.cursor).toBe(10);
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

it('does not duplicate agy user steps when rewritten JSONL offsets move inside an overlapping page', () => {
  const u = (offset: number, step_index: number) => ({ ...event(offset), kind: 'user', text: 'go', step_index });
  const answer = (offset: number, step_index: number) => ({ ...event(offset), step_index });
  const prior = { events: [u(100, 10), answer(200, 11)], cursor: 100 };
  const newest = page([u(120, 10), answer(230, 11), u(270, 12)], 120);
  const updated = applyNewestPage(prior, newest);
  // Two genuinely distinct sends, not three (one step had a new file offset).
  expect(updated.events.filter(e => e.kind === 'user').map(e => e.step_index)).toEqual([10, 12]);
  expect(updated.events.map(eventKey)).toEqual(['120:0', '230:0', '270:0']);
  expect(updated.cursor).toBe(120);
});

it('rejects older pages from a moved agy byte cursor and keeps the newest page during gap filling', async () => {
  const current = { ...event(100), kind: 'user', text: 'go', step_index: 10 };
  const stale = { ...current, offset: 80 };
  const newest = page([current], 100);
  const prior = { events: [current], cursor: 100 };
  expect(() => prependEarlierPage(prior, 100, page([stale], 80))).toThrow();
  const filled = await fillEventGap(newest, 20, async () => page([stale], 80));
  expect(filled).toBe(newest);
});

it('drops a cached phone chat when the first verified page is empty but has older history', () => {
  const cached: HistoryWindow = { events: [event(10)], cursor: undefined };
  expect(applyNewestPage(cached, page([], 900), true)).toEqual({ events: [], cursor: 900 });
  expect(applyNewestPage(cached, page([], 900))).toBe(cached);
});
