import { describe, expect, it, vi } from 'vitest';
import { inFlightMessages } from './pane';
import { addPending, observeNewestPage, caughtUp, cutAt, REPLY_CORRELATION_MS, reconcilePending, revealStep, sameMessage, sinceIndex, splitStable, extendStable, sseFrames, type Pending, offeredText } from './live';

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
    const old = [event(10, 'go')];
    observeNewestPage(K, old);
    let list = addPending([], { ...base, id: 1, text: 'go' }, old);
    list = addPending(list, { ...base, id: 2, text: 'go' }, old);
    expect(reconcilePending(list, K, [event(5, 'go'), ...old])).toBe(list);
    const first = [...old, event(10, 'go', 1)];
    observeNewestPage(K, first);
    list = reconcilePending(list, K, first);
    expect(list.map(p => p.id)).toEqual([2]);
    expect(reconcilePending(list, K, first)).toBe(list);
    expect(reconcilePending(list, K, [...first, event(11, 'go')])).toEqual([]);
  });

  it('acknowledges a send whose control characters the server stripped from the record', () => {
    // A paste can carry an ETX or an ANSI colour; the transcript record drops both
    // (src/board/redact.rs `plain_with`), so the typed copy must too.
    const key = 'codex:control-chars';
    const old = [event(10, 'old')];
    observeNewestPage(key, old);
    const list = addPending([], { ...base, key, id: 1, text: 'first part.\u0003 \u001b[31mred\u001b[0m\rend' }, old);
    expect(reconcilePending(list, key, [...old, event(20, 'first part. redend')])).toEqual([]);
  });

  it('does not acknowledge a fetched page before the pane actually displays it', () => {
    const key = 'antigravity:fetch-before-commit';
    const previous = [event(10, 'old')];
    observeNewestPage(key, previous);
    const list = addPending([], { ...base, key, id: 1, text: '전부 맞음 승인' }, previous);
    const recorded = [...previous, event(11, '전부 맞음 승인')];
    // getSessionEvents updates its observation before fillEventGap and React commit.
    observeNewestPage(key, recorded);
    expect(reconcilePending(list, key, previous)).toBe(list);
    expect(reconcilePending(list, key, recorded)).toEqual([]);
  });

  it('keeps a confirmed delivery indefinitely when the provider is late, even across more turns', () => {
    const key = 'antigravity:late-input';
    const previous = [event(10, 'old')];
    observeNewestPage(key, previous);
    const list = addPending([], { ...base, key, id: 1, text: '전부 맞음 승인' }, previous);
    const now = vi.spyOn(Date, 'now').mockReturnValue(base.at + REPLY_CORRELATION_MS + 1);
    try {
      expect(reconcilePending(list, key, previous)).toBe(list);
      const tool = { ...event(11, 'tool result'), kind: 'tool' };
      now.mockReturnValue(base.at + 2 * REPLY_CORRELATION_MS);
      expect(reconcilePending(list, key, [...previous, tool])).toBe(list);
      expect(reconcilePending(list, key, [...previous, tool, event(12, '전부 맞음 승인')])).toEqual([]);
    } finally { now.mockRestore(); }
  });

  it('does not confuse a different prompt containing the same short text or sharing a long prefix', () => {
    const key = 'antigravity:similar-input';
    const previous = [event(10, 'old')];
    observeNewestPage(key, previous);
    const long = 'common prefix '.repeat(20);
    const list = [
      ...addPending([], { ...base, key, id: 1, text: '승인' }, previous),
      ...addPending([], { ...base, key, id: 2, text: long + 'first' }, previous),
    ];
    const other = [...previous, event(11, '승인하지 마세요'), event(12, long + 'second')];
    observeNewestPage(key, other);
    expect(reconcilePending(list, key, other)).toBe(list);
    expect(reconcilePending(list, key, [...other, event(13, '승인'), event(14, long + 'first')])).toEqual([]);
  });

  it('does not confuse a prior agy step whose byte offset moved with a new prompt', () => {
    const key = 'antigravity:step-index';
    const previous = [{ ...event(10, 'go'), step_index: 5 }];
    observeNewestPage(key, previous);
    const list = addPending([], { ...base, key, id: 1, text: 'go' }, previous);
    const rewritten = [{ ...event(20, 'go'), step_index: 5 }];
    observeNewestPage(key, rewritten);
    expect(reconcilePending(list, key, rewritten)).toBe(list);
    expect(reconcilePending(list, key, [...rewritten, { ...event(21, 'go'), step_index: 6 }])).toEqual([]);
  });

  it('does not acknowledge an old repeated prompt after a newest scan contains only hidden records', () => {
    const key = 'antigravity:empty-newest';
    const displayed = [event(10, 'go')];
    observeNewestPage(key, displayed);
    // applyNewestPage deliberately retains the current window for an empty scan.
    observeNewestPage(key, [], true);
    const list = addPending([], { ...base, key, id: 1, text: 'go' }, displayed);
    expect(reconcilePending(list, key, displayed)).toBe(list);
    expect(reconcilePending(list, key, [...displayed, event(11, 'go')])).toEqual([]);
  });

  it('does not move the send cursor backwards on a stale newest observation', () => {
    const key = 'antigravity:stale-page';
    const displayed = [event(10, 'go'), event(20, 'go')];
    // A cached/304 response can be behind an already loaded window.
    observeNewestPage(key, displayed.slice(0, 1));
    const list = addPending([], { ...base, key, id: 1, text: 'go' }, displayed);
    expect(reconcilePending(list, key, displayed)).toBe(list);
    expect(reconcilePending(list, key, [...displayed, event(21, 'go')])).toEqual([]);
  });

  it.each(['claude', 'codex', 'antigravity'])('matches the exact attachment left after shell runs are taken out for %s', provider => {
    const key = `${provider}:shell-images`;
    const text = 'Compare this';
    const body = text + '\n\n[Attached image: /tmp/a.png]';
    const shell = '<bash-input>pwd</bash-input>\n<bash-stdout>/tmp</bash-stdout>';
    const list = addPending([], { ...base, key, id: 1, text, recordText: shell + '\n\n' + body }, [event(1, 'old')]);
    for (const other of [body.replace('a.png', 'b.png'), 'Please ' + body, body + ' again']) {
      expect(reconcilePending(list, key, [event(2, other)])).toBe(list);
    }
    const remaining = reconcilePending(list, key, [event(2, body)]);
    expect(remaining).toEqual([]);
    expect(inFlightMessages(remaining)).toBe(0);
  });

  it('acknowledges the submitted context, a redacted body and a truly clipped body', () => {
    const key = 'codex:context-input';
    const previous = [event(1, 'old')];
    observeNewestPage(key, previous);
    const context = '<bash-stdout>test result</bash-stdout>\n\nfix it';
    const secret = 'use token: abc123 now';
    const long = 'long body '.repeat(100);
    const list = [
      ...addPending([], { ...base, key, id: 1, text: 'fix it', recordText: context }, previous),
      ...addPending([], { ...base, key, id: 2, text: secret }, previous),
      ...addPending([], { ...base, key, id: 3, text: long }, previous),
    ];
    const partial = [...previous, event(2, context), event(3, 'use token: [REDACTED] now'), event(4, long.slice(0, 190) + '…')];
    const unconfirmed = reconcilePending(list, key, partial);
    expect(unconfirmed.map(p => p.id)).toEqual([3]);
    expect(reconcilePending(unconfirmed, key, [...partial.slice(0, -1), { ...partial.at(-1)!, truncated: true }])).toEqual([]);
  });

  it('leaves other sessions, failed and still-sending messages alone, without expiring sent ones', () => {
    const events = [event(2, 'a'), event(3, 'b'), event(4, 'c')];
    observeNewestPage(K, events);
    const list: Pending[] = [
      { ...base, id: 1, text: 'a', cursor: { offset: 1, index: 0 } },
      { ...base, id: 2, key: 'codex:t', text: 'a', cursor: { offset: 1, index: 0 } },
      { ...base, id: 3, text: 'b', cursor: { offset: 1, index: 0 }, state: 'failed' },
      { ...base, id: 4, text: 'c', cursor: { offset: 1, index: 0 }, state: 'sending' },
    ];
    expect(reconcilePending(list, K, events).map((p) => p.id)).toEqual([2, 3, 4]);
    expect(reconcilePending(list, K, [])).toBe(list);
  });

  it('without a cursor, tolerates a phone clock ahead of the PC that wrote the record', () => {
    const at = Date.parse('2026-12-05T10:00:30Z');
    const list: Pending[] = [{ ...base, key: 'claude:new', id: 1, text: 'hello', at }];
    const record = { ...event(1, 'hello'), timestamp: '2026-12-05T10:00:00Z' };
    expect(reconcilePending(list, 'claude:new', [record])).toEqual([]);
    const old = { ...record, timestamp: '2026-12-05T09:50:00Z' };
    expect(reconcilePending(list, 'claude:new', [old])).toBe(list);
  });

  it('acknowledges an accepted slash command once anything newer is shown (its record is hidden)', () => {
    const previous = [event(10, 'old')];
    const list: Pending[] = [
      { ...base, id: 1, text: '/review src', cursor: { offset: 10, index: 0 } },
      { ...base, id: 2, text: '/review', cursor: { offset: 10, index: 0 }, state: 'sending' },
      { ...base, id: 3, text: '/usr/bin/ls', cursor: { offset: 10, index: 0 } },
    ];
    expect(reconcilePending(list, K, previous)).toBe(list);
    const reply = { ...event(12, 'Reviewing…'), kind: 'assistant' };
    expect(reconcilePending(list, K, [...previous, reply]).map(p => p.id)).toEqual([2, 3]);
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

it('on the phone, takes a cut record of a long reply as its record', () => {
  const reply = 'long answer '.repeat(20) + 'and its ending';
  const cut = { kind: 'say', text: 'long answer '.repeat(10) + '\n…', truncated: true, message_id: 'm:0' };
  expect(caughtUp(reply, [cut], false, { clipped: true })).toBe(true);
  expect(caughtUp(reply, [cut], false, { clipped: true, message_id: 'm:0' })).toBe(true);
  expect(caughtUp(reply, [cut], false, { clipped: true, message_id: 'other:0' })).toBe(false);
  expect(caughtUp('another answer entirely', [cut], false, { clipped: true })).toBe(false);
  expect(caughtUp(reply, [cut], false)).toBe(false);
});

it('uses body evidence when an ACP message and a transcript step have different ID schemes', () => {
  const blocks = [{ kind: 'say', text: 'Full answer on disk', step_index: 14 }];
  expect(caughtUp('Full answer', blocks, false, { message_id: 'provider-message' })).toBe(true);
  expect(caughtUp('Full answer', blocks, false, { message_id: 'step:13' })).toBe(false);
});

it('keeps the session outbox across pane unsubscription, board disappearance and a delivery to a new branch', async () => {
  const { createPendingOutbox } = await import('./live');
  const outbox = createPendingOutbox();
  const source = 'antigravity:source';
  const target = 'antigravity:branch';
  const previous = [{ kind: 'user', offset: 200, index: 0, text: 'old', file: '', failed: false, timestamp: '' }];
  observeNewestPage(source, previous);
  const unsubscribe = outbox.subscribe(() => {});
  const id = outbox.add(source, 'new prompt', 'new prompt', previous);
  unsubscribe();
  outbox.sent(id, target);
  const reopened = outbox.get().filter(p => p.key === target);
  expect(reopened).toHaveLength(1);
  expect(reopened[0]).toMatchObject({ id, key: target, text: 'new prompt', state: 'sent' });
  expect(reopened[0].cursor).toBeUndefined(); // Source file offsets cannot acknowledge a branch.
  outbox.reconcile(target, []);
  expect(outbox.get()).toEqual(reopened);
  outbox.reconcile(target, [{ ...previous[0], offset: 1, text: 'new prompt', timestamp: new Date(reopened[0].at + 1).toISOString() }]);
  expect(outbox.get()).toEqual([]);
});

it('retains the record key for the send-scroll target when the file is ahead of the first render', async () => {
  const { projectPending } = await import('./live');
  const key = 'antigravity:fast-record';
  const previous = [{ kind: 'user', offset: 10, index: 0, text: 'old', file: '', failed: false, timestamp: '' }];
  observeNewestPage(key, previous);
  const pending = addPending([], { ...base, key, id: 12, text: 'new', state: 'sending' }, previous);
  const projection = projectPending(pending, [...previous, { ...previous[0], offset: 20, text: 'new' }]);
  expect(projection.visible).toEqual([]);
  expect(projection.records.get(12)).toBe('20:0');
});

it('gives the one record to the send the server accepted, not to an unconfirmed copy before it', () => {
  const list: Pending[] = [
    { ...base, id: 1, text: 'same words', state: 'unconfirmed' },
    { ...base, id: 2, text: 'same words', at: 2000 },
  ];
  const record = { offset: 5, index: 0, kind: 'user' as const, text: 'same words', file: '', failed: false, timestamp: new Date(2500).toISOString() };
  const left = reconcilePending(list, K, [record]);
  expect(left.map(p => [p.id, p.state])).toEqual([[1, 'unconfirmed']]);
  // The same record must not settle the unconfirmed one at the next poll either.
  expect(reconcilePending(left, K, [record]).map(p => p.id)).toEqual([1]);
});

it('never offers a suggestion the composer would run as a command', () => {
  expect(offeredText(' Run the tests ')).toBe('Run the tests');
  for (const text of [undefined, '', '  ', '!pwd', ' !rm x', '/clear', '\n/new']) expect(offeredText(text)).toBeUndefined();
});
