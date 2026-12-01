import { describe, expect, it } from 'vitest';
import { addPending, caughtUp, cutAt, PENDING_TTL_MS, reconcilePending, revealStep, sameMessage, splitStable, type Pending } from './live';

const K = 'claude:s1';
const base = { key: K, at: 1000, state: 'sent' as const };

describe('pending messages', () => {
  it('match transcript text loosely (whitespace, context in front, clipped)', () => {
    expect(sameMessage('$ ls\nout\n\nfix   the\nbug', 'fix the bug')).toBe(true);
    expect(sameMessage('something else', 'fix the bug')).toBe(false);
    expect(sameMessage('anything', '   ')).toBe(false);
    const long = 'x'.repeat(500);
    expect(sameMessage(`${'x'.repeat(200)}… [truncated]`, long)).toBe(true);
  });

  it('stay until the transcript shows one more copy than when sent', () => {
    let list: Pending[] = [];
    list = addPending(list, { ...base, id: 1, text: 'continue' }, ['continue']);
    expect(list[0].baseline).toBe(1);
    // The old "continue" is not this one.
    expect(reconcilePending(list, K, ['continue'], 2000)).toBe(list);
    expect(reconcilePending(list, K, ['continue', 'continue'], 2000)).toEqual([]);
  });

  it('count same-text messages still waiting', () => {
    let list: Pending[] = [];
    list = addPending(list, { ...base, id: 1, text: 'go' }, []);
    list = addPending(list, { ...base, id: 2, text: 'go' }, []);
    expect(list.map((p) => p.baseline)).toEqual([0, 1]);
    expect(reconcilePending(list, K, ['go'], 2000).map((p) => p.id)).toEqual([2]);
  });

  it('leave other sessions and failed sends alone, and expire stale ones', () => {
    const list: Pending[] = [
      { ...base, id: 1, text: 'a', baseline: 0 },
      { ...base, id: 2, key: 'codex:t', text: 'a', baseline: 0 },
      { ...base, id: 3, text: 'b', baseline: 0, state: 'failed' },
      { ...base, id: 4, text: 'c', baseline: 0, state: 'sending' },
    ];
    expect(reconcilePending(list, K, ['a', 'b'], 2000).map((p) => p.id)).toEqual([2, 3, 4]);
    expect(reconcilePending(list, K, [], 1000 + PENDING_TTL_MS + 1).map((p) => p.id)).toEqual([2, 3, 4]);
  });
});

describe('live reply', () => {
  const blocks = [
    { kind: 'user', text: 'hi' },
    { kind: 'say', text: 'Hello there, how can I help?' },
  ];
  it('is caught up once an assistant message after the last user message starts like it', () => {
    expect(caughtUp('Hello there', blocks, false)).toBe(true);
    expect(caughtUp('Hello there', blocks, true)).toBe(false);
    // The transcript masks paths the live text still has.
    const masked = [{ kind: 'user', text: 'q' }, { kind: 'say', text: 'Saved it in /private/tmp/⁣hidden⁣/x.txt' }];
    expect(caughtUp('Saved it in /private/tmp/claude-501/abc/x.txt', masked, false)).toBe(true);
    expect(caughtUp('Something else entirely', masked, false)).toBe(false);
    expect(caughtUp('Something new', blocks, false)).toBe(false);
    expect(caughtUp('Hello there', [...blocks, { kind: 'user', text: 'again' }], false)).toBe(false);
  });

  it('reveals bursts quickly and small deltas evenly', () => {
    expect(revealStep(0)).toBe(0);
    expect(revealStep(3)).toBe(1);
    expect(revealStep(120)).toBe(10);
    expect(revealStep(5, 1)).toBe(5);
    expect(revealStep(100, 4)).toBe(25);
    // Two frames' worth when a frame was skipped.
    expect(revealStep(120, undefined, 2)).toBe(10 + 10);
    expect(revealStep(3, undefined, 10)).toBe(3);
  });

  it('never cuts an emoji in half', () => {
    const s = 'a😀b';
    expect(cutAt(s, 2)).toBe(3);
    expect(cutAt(s, 1)).toBe(1);
    expect(cutAt(s, 99)).toBe(s.length);
  });

  it('splits finished paragraphs but not inside code fences', () => {
    expect(splitStable('one\n\ntwo\n\nthr')).toEqual({ done: ['one', 'two'], tail: 'thr' });
    expect(splitStable('one\n\n')).toEqual({ done: ['one'], tail: '' });
    expect(splitStable('a\n\n```\nx\n\ny\n```\n\nb')).toEqual({ done: ['a', '```\nx\n\ny\n```'], tail: 'b' });
    expect(splitStable('```\nx\n\ny')).toEqual({ done: [], tail: '```\nx\n\ny' });
  });
});
