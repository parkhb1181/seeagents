import { describe, expect, it } from 'vitest';
import { addPending, observeNewestPage, caughtUp, cutAt, PENDING_TTL_MS, reconcilePending, revealStep, sameMessage, sinceIndex, splitStable, extendStable, sseFrames, type Pending } from './live';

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

  it('match the masked transcript copy of a message holding a secret', () => {
    const typed = 'use api_key=sk-live-1234567890abcdef for the deploy';
    expect(sameMessage('use api_key=[REDACTED] for the deploy', typed)).toBe(true);
    // Shell output in front, a secret at the very end, a clipped copy, image paths after.
    expect(sameMessage('$ env\nok\n\nuse api_key=[REDACTED] for the deploy', typed)).toBe(true);
    expect(sameMessage('token: [REDACTED]', 'token: abc123')).toBe(true);
    expect(sameMessage('use api_key=[REDACTED] for th\n…', typed)).toBe(true);
    expect(sameMessage('token: [REDACTED] now\n\n[Image: /tmp/a.png]', 'token: abc123 now')).toBe(true);
    // Different text around the masked spot is another message.
    expect(sameMessage('use api_key=[REDACTED] for the review', typed)).toBe(false);
    expect(sameMessage('token: [REDACTED]', 'password: hunter2')).toBe(false);
    expect(sameMessage('[REDACTED] hi', 'hello')).toBe(false);
    // A shared last character or word is not enough: a masked spot is not prose.
    expect(sameMessage('use api_key=[REDACTED]. Please deploy', 'Fix the tests.')).toBe(false);
    expect(sameMessage('call [REDACTED] today', 'finish this today')).toBe(false);
    expect(sameMessage('[REDACTED]', 'fix the tests')).toBe(false);
    expect(sameMessage('note [REDACTED] then more text', 'note abc then')).toBe(false);
    // Masked spots in shell output before the message, a quoted value with spaces,
    // a secret right before an attachment note.
    expect(sameMessage('$ env\nTOKEN=[REDACTED] ok\n\nuse api_key=[REDACTED] for the deploy', typed)).toBe(true);
    expect(sameMessage('password: [REDACTED] please', 'password: "two words" please')).toBe(true);
    expect(sameMessage('token: [REDACTED]\n\n[Image: /tmp/a.png]', 'token: abc123')).toBe(true);
  });

  const event = (offset: number, text: string, index = 0) =>
    ({ kind: 'user', offset, index, text, file: '', failed: false, timestamp: '' });

  it('ignores prepended copies and acknowledges one send per new event', () => {
    observeNewestPage(K, [event(10, 'go')]);
    let list = addPending([], { ...base, id: 1, text: 'go' }, ['go']);
    list = addPending(list, { ...base, id: 2, text: 'go' }, ['go']);
    expect(reconcilePending(list, K, ['go', 'go'], 2000)).toBe(list);
    observeNewestPage(K, [event(10, 'go'), event(10, 'go', 1)]);
    list = reconcilePending(list, K, ['go', 'go', 'go'], 2000);
    expect(list.map(p => p.id)).toEqual([2]);
    expect(reconcilePending(list, K, [], 2000)).toBe(list);
    observeNewestPage(K, [event(11, 'go')]);
    expect(reconcilePending(list, K, [], 2000)).toEqual([]);
  });

  it('leave other sessions and failed sends alone, and expire stale ones', () => {
    observeNewestPage(K, [event(2, 'a'), event(3, 'b'), event(4, 'c')]);
    const list: Pending[] = [
      { ...base, id: 1, text: 'a', cursor: { offset: 1, index: 0 } },
      { ...base, id: 2, key: 'codex:t', text: 'a', cursor: { offset: 1, index: 0 } },
      { ...base, id: 3, text: 'b', cursor: { offset: 1, index: 0 }, state: 'failed' },
      { ...base, id: 4, text: 'c', cursor: { offset: 1, index: 0 }, state: 'sending' },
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

  it('does not take an earlier reply of the turn for one that starts with a path', () => {
    // First reply already in the transcript; the second one begins with a path.
    const turn = [
      { kind: 'user', key: 'u', text: 'q' },
      { kind: 'say', key: 's1', text: 'Let me look at the code first.' },
      { kind: 'commands', key: 'c1' },
    ];
    const since = sinceIndex(turn, 'c1');
    expect(since).toBe(3);
    expect(caughtUp('See /src/main.rs for the fix', turn, false, { since })).toBe(false);
    expect(caughtUp('I/O is the cause', turn, false, { since })).toBe(false);
    // Once its own (masked) message lands after that point, it is caught up.
    const later = [...turn, { kind: 'say', key: 's2', text: 'See ⁣masked⁣ for the fix' }];
    expect(caughtUp('See /src/main.rs for the fix', later, false, { since })).toBe(true);
    // An unknown start still requires the body to match.
    expect(caughtUp('See /src/main.rs for the fix', turn, false)).toBe(false);
    // Nothing before it yet can be it.
    expect(caughtUp('See /src/x', turn, false, { since: Number.POSITIVE_INFINITY })).toBe(false);
  });

  it('skips the previous reply when it is written to the transcript late', () => {
    const turn = [
      { kind: 'user', key: 'u', text: 'q' },
      { kind: 'say', key: 's1', text: 'Let me look at the code first.' },
    ];
    // The second reply began when the transcript still ended at the prompt.
    const since = sinceIndex(turn, 'u');
    expect(caughtUp('See /src/main.rs', turn, false, { since })).toBe(false);
    expect(caughtUp('See /src/main.rs', turn, false, { since, previous: 'Let me look at the code first.' })).toBe(false);
  });

  it('finds where a reply began by block key', () => {
    const blocks = [{ key: 'a' }, { key: 'b' }];
    expect(sinceIndex(blocks, 'b')).toBe(2);
    expect(sinceIndex(blocks, 'a')).toBe(1);
    expect(sinceIndex(blocks, null)).toBe(0);
    expect(sinceIndex(blocks, undefined)).toBe(-1);
    // Older pages loaded in front keep the same place.
    expect(sinceIndex([{ key: 'old' }, ...blocks], 'b')).toBe(3);
    expect(sinceIndex(blocks, 'gone')).toBe(-1);
  });

  it('keeps streaming consecutive replies which share a long prefix before a path', () => {
    const previous = '수정할 파일은 /alpha';
    const current = '수정할 파일은 /beta';
    const turn = [{ kind: 'user', text: 'q' }, { kind: 'say', text: previous }];
    expect(caughtUp(current, turn, false, { since: 2, previous })).toBe(false);
    expect(caughtUp(current, turn, false, { since: 1, previous })).toBe(false);
    expect(caughtUp(current, [...turn, { kind: 'say', text: current }], false, { since: 1, previous })).toBe(true);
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

it('parses incremental Markdown identically to a fresh parse, including fences and rewrites', () => {
  const text = 'one\n\n\n```js\nx\n\n```\n\nthree\n\nfour';
  let state = { text: '', done: [] as string[], tail: '' };
  for (let i = 1; i <= text.length; i++) {
    state = extendStable(state, text.slice(0, i));
    expect({ done: state.done, tail: state.tail }).toEqual(splitStable(state.text));
  }
  expect(extendStable(state, 'rewrite')).toEqual({ text: 'rewrite', ...splitStable('rewrite') });
});

it('does not consume a late previous segment with an older similar prefix', () => {
  const blocks = [{ kind: 'user', text: 'q' }, { kind: 'say', text: 'See path /alpha' }, { kind: 'say', text: 'See path /beta' }];
  expect(caughtUp('See path /gamma', blocks, false, { since: 2, previous: 'See path /beta' })).toBe(false);
});

it('accepts LF and CRLF SSE frames split across chunks', () => {
  const a = sseFrames(': keepalive\r\n\r\ndata: {"text":"x"}\r\n\r');
  expect(a.data).toEqual([]);
  const b = sseFrames(a.rest + '\ndata: {"text":"y"}\n\n');
  expect(b.data).toEqual(['{"text":"x"}', '{"text":"y"}']);
  expect(b.rest).toBe('');
});

it('compares all visible text and rejects a shorter, truncated, or unrelated record', () => {
  const shared = 'same prefix '.repeat(16);
  const reply = shared + 'last paragraph';
  const say = (text: string) => ({ kind: 'say', text });
  expect(caughtUp(reply, [say(shared)], false)).toBe(false);
  expect(caughtUp(reply, [say(shared + 'other paragraph')], false)).toBe(false);
  expect(caughtUp(reply, [{ ...say(reply + '…'), truncated: true }], false)).toBe(false);
  expect(caughtUp(reply, [say(shared), say(reply)], false)).toBe(true);
  expect(caughtUp('OK', [say('different')], false)).toBe(false);
  expect(caughtUp('See /project/file then run tests', [say('See ⁣masked⁣')], false)).toBe(false);
});

it('uses body evidence when an ACP message and a transcript step have different ID schemes', () => {
  const blocks = [{ kind: 'say', text: 'Full answer on disk', step_index: 14 }];
  expect(caughtUp('Full answer', blocks, false, { message_id: 'provider-message' })).toBe(true);
  expect(caughtUp('Full answer', blocks, false, { message_id: 'step:13' })).toBe(false);
});
