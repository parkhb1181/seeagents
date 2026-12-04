import { describe, expect, it } from 'vitest';
import { autosizeStep } from './autosize';
import { eventsInterval, nextDelay } from './poll';
import { Lru, shallowEqualProps, shareBoard, shareSnapshot, structuralShare } from './share';

describe('structural sharing', () => {
  it('keeps unchanged parts and returns the old value when nothing changed', () => {
    const a = { x: { y: 1 }, list: [{ id: 1 }, { id: 2 }] };
    const same = { x: { y: 1 }, list: [{ id: 1 }, { id: 2 }] };
    expect(structuralShare(a, same)).toBe(a);
    const b = { x: { y: 1 }, list: [{ id: 1 }, { id: 3 }] };
    const out = structuralShare(a, b);
    expect(out).not.toBe(a);
    expect(out).toEqual(b);
    expect(out.x).toBe(a.x);
    expect(out.list[0]).toBe(a.list[0]);
    expect(out.list[1]).toEqual({ id: 3 });
  });

  it('notices added and removed keys and longer or shorter arrays', () => {
    const a: Record<string, unknown> = { k: 1 };
    expect(structuralShare(a, { k: 1, extra: undefined })).not.toBe(a);
    expect(structuralShare({ k: 1, gone: 2 } as Record<string, unknown>, { k: 1 })).toEqual({ k: 1 });
    const arr = [1, 2];
    expect(structuralShare(arr, [1, 2, 3])).toEqual([1, 2, 3]);
    expect(structuralShare(arr, [1])).toEqual([1]);
  });

  it('ignores a snapshot timestamp alone', () => {
    const s = { generated_at: 'a', groups: { running: [{ id: 's1', elapsed: 1 }] } };
    expect(shareSnapshot(s, { generated_at: 'b', groups: { running: [{ id: 's1', elapsed: 1 }] } }, ['generated_at'])).toBe(s);
    const next = shareSnapshot(s, { generated_at: 'b', groups: { running: [{ id: 's1', elapsed: 2 }] } }, ['generated_at']);
    expect(next).not.toBe(s);
    expect(next.generated_at).toBe('b');
    expect(shareSnapshot(undefined, s)).toBe(s);
  });

  it('compares props shallowly, styles one level deep', () => {
    const f = () => {};
    expect(shallowEqualProps({ a: 1, f, style: { flex: '1 1 0' } }, { a: 1, f, style: { flex: '1 1 0' } }, ['style'])).toBe(true);
    expect(shallowEqualProps({ a: 1, style: { flex: '1 1 0' } }, { a: 1, style: { flex: '2 1 0' } }, ['style'])).toBe(false);
    expect(shallowEqualProps({ a: 1, style: { flex: '1' } }, { a: 1, style: { flex: '1' } })).toBe(false);
    expect(shallowEqualProps({ a: 1 }, { a: 1, b: 2 })).toBe(false);
  });
});

describe('lru', () => {
  it('drops the least recently used entry', () => {
    const lru = new Lru<string, number>(2);
    lru.set('a', 1);
    lru.set('b', 2);
    expect(lru.get('a')).toBe(1);
    lru.set('c', 3);
    expect(lru.has('b')).toBe(false);
    expect(lru.get('a')).toBe(1);
    expect(lru.get('c')).toBe(3);
    expect(lru.size).toBe(2);
  });
});

describe('polling', () => {
  it('reads events rarely for idle panes and keeps a slow heartbeat when hidden', () => {
    expect(eventsInterval(true, false, false)).toBe(1000);
    expect(eventsInterval(false, true, false)).toBe(1500);
    expect(eventsInterval(false, false, false)).toBe(10_000);
    expect(eventsInterval(true, true, true)).toBe(6000);
    expect(eventsInterval(true, false, true)).toBe(20_000);
    const ctx = { hidden: true, offline: false, fails: 0 };
    expect(nextDelay(1000, ctx)).toBe(10_000);
    expect(nextDelay(1000, { ...ctx, hiddenFloor: 60_000 })).toBe(60_000);
    expect(nextDelay(1000, { ...ctx, hidden: false, hiddenFloor: 60_000 })).toBe(1000);
  });
});

describe('composer autosize', () => {
  it('measures fully only when lines change or text is cleared or cut', () => {
    let st = { lines: 1, len: 0 };
    const step = (text: string) => {
      const r = autosizeStep(st, text);
      st = { lines: r.lines, len: r.len };
      return r.action;
    };
    expect(step('h')).toBe('grow');
    expect(step('hello')).toBe('grow');
    expect(step('hell')).toBe('none');
    expect(step('hell\nx')).toBe('full');
    expect(step('hell\nxy')).toBe('grow');
    expect(step('hell')).toBe('full');
    expect(step('x'.repeat(40))).toBe('grow');
    expect(step('x'.repeat(10))).toBe('full');
    expect(step('')).toBe('full');
  });
});

it('retains all 500 unchanged rows on an age-only board poll, even across reordering', () => {
  const rows = Array.from({ length: 500 }, (_, i) => ({ id: String(i), provider: 'claude', age_seconds: 1, elapsed_seconds: 42, started_at: null, status: 'done' }));
  const board = { generated_at: 'a', groups: { done: rows, stopped: [], needs: [], running: [], failed: [] } } as unknown as import('../types').BoardSnapshot;
  const next = { ...board, generated_at: 'b', groups: { ...board.groups, done: board.groups.done.map(s => ({ ...s, age_seconds: 2 })) } };
  expect(shareBoard(board, next)).toBe(board);
  next.groups.done.reverse();
  const reordered = shareBoard(board, next);
  expect(reordered.groups.done[0]).toBe(board.groups.done[499]);
  expect(reordered.groups.done.filter((s, i) => s === board.groups.done[499-i])).toHaveLength(500);
});

it('leaves a running pane stable when only its displayed elapsed time changes', () => {
  const row = { id: 'run', provider: 'codex', status: 'running', started_at: '2026-01-01T12:00:00Z', elapsed_seconds: 50, age_seconds: 5 };
  const board = { generated_at: 'a', groups: { done: [], stopped: [], needs: [], running: [row], failed: [] } } as unknown as import('../types').BoardSnapshot;
  const next = { ...board, generated_at: 'b', groups: { ...board.groups, running: [{ ...board.groups.running[0], elapsed_seconds: 51, age_seconds: 6 }] } };
  expect(shareBoard(board, next)).toBe(board);
  const realChange = { ...next, groups: { ...next.groups, running: [{ ...next.groups.running[0], doing: 'new activity' }] } };
  expect(shareBoard(board, realChange).groups.running[0].doing).toBe('new activity');
});

it('publishes strict activity changes even while the board remains in its running grace period', () => {
  const row = { id: 'run', provider: 'codex', status: 'running', actively_running: true, subagents: [] };
  const board = { generated_at: 'a', groups: { done: [], stopped: [], needs: [], running: [row], failed: [] } } as unknown as import('../types').BoardSnapshot;
  const next = { ...board, generated_at: 'b', groups: { ...board.groups, running: [{ ...board.groups.running[0], actively_running: false }] } };
  const shared = shareBoard(board, next);
  expect(shared).not.toBe(board);
  expect(shared.groups.running[0].actively_running).toBe(false);
});
