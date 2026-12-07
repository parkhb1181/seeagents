import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api, ApiError } from '../api';
import { createLiveStore, restoreDisplayedReply, startLiveFollow } from './useLive';
import { findReplyRecord } from '../components/LiveTail';
import { observeNewestPage, type LiveSnapshot } from './live';
import type { Block } from './blocks';

const partial: LiveSnapshot = { version: 1, generation: 'first', text: 'Partial answer', segment: 1, user: null, running: true, done: false };
const final = { ...partial, version: 9, text: 'Partial answer with the ending.', running: false, done: true };
let follow: ReturnType<typeof startLiveFollow> | undefined;
beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('window', new EventTarget());
});
afterEach(() => {
  follow?.stop();
  follow = undefined;
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('recovers an incomplete SSE frame from the first finite snapshot', async () => {
  const store = createLiveStore();
  const refresh = vi.fn();
  const wire = (snap: LiveSnapshot) => `id: ${snap.generation}:${snap.version}\ndata: ${JSON.stringify(snap)}\n\n`;
  const fetch = vi.fn().mockResolvedValueOnce(new Response(wire(partial) + 'id: first:8\ndata: {"text":'))
    .mockResolvedValueOnce(Response.json(final));
  vi.stubGlobal('fetch', fetch);
  follow = startLiveFollow(store, 'claude', 'fake', refresh);
  await vi.advanceTimersByTimeAsync(0);
  expect(store.connection()).toBe('receiving');
  expect(store.replies()[0].snap).toEqual(partial);
  expect(store.cursor()).toBe('first:1');
  await vi.advanceTimersByTimeAsync(1100);
  expect(fetch.mock.calls[1][0]).toContain('?snapshot=true');
  expect(store.connection()).toBe('receiving');
  expect(store.get()).toEqual(final);
  expect(refresh).toHaveBeenCalledTimes(2);
});

it('keeps a finished answer past 15 seconds, then confirms only its complete record', async () => {
  const store = createLiveStore();
  const sameStart = 'x'.repeat(160);
  const answer = sameStart + ' new and complete';
  const snapshot = { ...final, message_id: 'second', text: answer };
  store.set(snapshot);
  const short: Block = { kind: 'say', key: '12:0', text: sameStart, message_id: 'second' };
  const previous: Block = { kind: 'say', key: '11:0', text: sameStart + ' older answer', message_id: 'first' };
  await vi.advanceTimersByTimeAsync(60_000);
  const reply = store.replies()[0];
  expect(reply.snap.text).toBe(answer);
  expect(findReplyRecord(reply, [previous, short], false)).toBeUndefined();
  const record = { ...short, text: answer };
  expect(findReplyRecord(reply, [previous, record], false)).toBe(record.key);
  store.confirm(reply, record.key);
  expect(findReplyRecord(store.replies()[0], [previous, short], false)).toBeUndefined();
  store.set({ ...snapshot, text: 'Next message', segment: 2 });
  expect(store.replies().map(r => r.snap.text)).toEqual(['Next message']);
});

it('reconciles a running snapshot when the completed file record arrived first', () => {
  const store = createLiveStore('claude:record-first');
  observeNewestPage('claude:record-first', [{ offset: 40, index: 0, kind: 'assistant', text: final.text,
    failed: false, file: '', timestamp: '' }]);
  store.set(partial);
  expect(findReplyRecord(store.replies()[0], [{ kind: 'say', key: '40:0', text: final.text }], false)).toBe('40:0');
});

it('retries a 401 after a new ticket and preserves an interrupted answer across generations', async () => {
  const store = createLiveStore();
  store.set(partial, 'first:1');
  const transport = vi.spyOn(api, 'followLive').mockRejectedValueOnce(new ApiError(401, 'expired'))
    .mockImplementation(async (_p, _id, receive, signal) => {
      receive({ ...partial, generation: 'restart', version: 0, segment: 0, text: '', running: false });
      await new Promise(resolve => signal.addEventListener('abort', resolve));
    });
  const refresh = vi.fn();
  follow = startLiveFollow(store, 'claude', 'fixture', refresh);
  await vi.advanceTimersByTimeAsync(30_000);
  expect(store.connection()).toBe('auth');
  expect(transport).toHaveBeenCalledTimes(1);
  window.dispatchEvent(Object.assign(new Event('storage'), { key: 'seeagents.apiToken', newValue: 'fixture' }));
  await vi.advanceTimersByTimeAsync(0);
  expect(store.connection()).toBe('receiving');
  expect(store.replies()[0].snap).toMatchObject({ text: partial.text, running: false, end_reason: 'interrupted' });
  expect(findReplyRecord(store.replies()[0], [{ kind: 'say', key: '90:1', text: final.text }], false)).toBe('90:1');
});

it('wakes a stalled stream after sleep, and reopens immediately on foreground without disrupting a healthy loopback connection', async () => {
  const store = createLiveStore();
  const transport = vi.spyOn(api, 'followLive').mockImplementation(async (_p, _id, receive, signal) => {
    receive(partial, 'first:1');
    await new Promise(resolve => signal.addEventListener('abort', resolve));
  });
  follow = startLiveFollow(store, 'claude', 'fixture', vi.fn());
  vi.setSystemTime(Date.now() + 120_000);
  await vi.advanceTimersByTimeAsync(5000);
  expect(transport).toHaveBeenCalledTimes(2);
  window.dispatchEvent(new Event('offline'));
  expect(store.connection()).toBe('receiving');
  window.dispatchEvent(new Event('online'));
  await vi.advanceTimersByTimeAsync(0);
  expect(transport).toHaveBeenCalledTimes(2);
  follow.stop(); // hidden pane
  expect(store.get()?.text).toBe(partial.text);
  follow = startLiveFollow(store, 'claude', 'fixture', vi.fn());
  expect(transport).toHaveBeenCalledTimes(3);
  expect(transport.mock.calls.at(-1)?.[4]).toBe('first:1');
});

it('restores the visible interrupted reply when reopening a session without a running provider', async () => {
  const interrupted = { ...partial, running: false, done: true, end_reason: 'interrupted' as const };
  vi.spyOn(api, 'liveSnapshot').mockResolvedValue(interrupted);
  const store = createLiveStore('codex:fixture');
  await restoreDisplayedReply(store, 'codex', 'fixture', new AbortController().signal);
  expect(store.replies().map(r => r.snap)).toEqual([interrupted]);
  expect(store.connection()).toBe('idle');
});

it('recovers the complete answer when a stream stays open after its last text frame', async () => {
  const store = createLiveStore();
  const transport = vi.spyOn(api, 'followLive').mockImplementation(async (_p, _id, receive, signal) => {
    receive(partial, 'first:1');
    await new Promise(resolve => signal.addEventListener('abort', resolve));
  });
  const read = vi.spyOn(api, 'liveSnapshot').mockResolvedValueOnce(partial).mockResolvedValue(final);
  follow = startLiveFollow(store, 'codex', 'fixture', vi.fn());
  await vi.advanceTimersByTimeAsync(5000);
  expect(read).toHaveBeenCalledTimes(1);
  expect(transport).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(5000);
  expect(store.get()).toEqual(final);
  expect(store.cursor()).toBe('first:9');
  expect(store.replies()).toHaveLength(1);
  expect(transport).toHaveBeenCalledTimes(2);
});

it('recovers a first answer even when the stream never delivers its opening frame', async () => {
  const store = createLiveStore();
  vi.spyOn(api, 'followLive').mockImplementation(async (_p, _id, _receive, signal) => {
    await new Promise(resolve => signal.addEventListener('abort', resolve));
  });
  vi.spyOn(api, 'liveSnapshot').mockResolvedValue(final);
  follow = startLiveFollow(store, 'codex', 'fixture', vi.fn());
  await vi.advanceTimersByTimeAsync(5000);
  expect(store.get()).toEqual(final);
  expect(store.connection()).toBe('receiving');
});

it('counts keepalive bytes as activity and aborts a silent fetch', async () => {
  const send = new TextEncoder();
  let stream!: ReadableStreamDefaultController<Uint8Array>;
  vi.stubGlobal('fetch', vi.fn(async (_url, init) => new Response(new ReadableStream({
    start(c) {
      stream = c;
      init.signal.addEventListener('abort', () => c.error(new Error('closed')));
    },
  }))));
  const ctl = new AbortController();
  const outcome = api.followLive('claude', 'fixture', vi.fn(), ctl.signal).catch(e => e.message);
  await vi.advanceTimersByTimeAsync(30_000);
  stream.enqueue(send.encode(': keepalive\n\n'));
  await vi.advanceTimersByTimeAsync(30_000);
  expect(stream.desiredSize).not.toBeNull();
  await vi.advanceTimersByTimeAsync(10_001);
  expect(await outcome).toBe('closed');
});

it('keeps the phone disconnected until the reopened relay has a desktop snapshot', async () => {
  const phone = await import('./phone');
  const store = createLiveStore();
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  const ready = vi.spyOn(phone, 'phoneWatchReady').mockReturnValue(false);
  const renew = vi.spyOn(phone, 'renewPhoneWatch').mockImplementation(async () => {});
  follow = startLiveFollow(store, 'claude', 'fixture', vi.fn());
  await vi.advanceTimersByTimeAsync(0);
  window.dispatchEvent(new Event('seeagents:phone-live-lost'));
  window.dispatchEvent(new Event('seeagents:phone-live-ready'));
  await vi.advanceTimersByTimeAsync(0);
  expect(renew).toHaveBeenCalledTimes(2);
  expect(store.connection()).toBe('disconnected');
  const frame = (snap: LiveSnapshot) => new CustomEvent('seeagents:phone-live', { detail: { provider: 'claude', id: 'fixture', snap } });
  window.dispatchEvent(frame(partial));
  expect(store.get()?.text).toBe(partial.text);
  expect(store.connection()).toBe('disconnected');
  ready.mockReturnValue(true);
  window.dispatchEvent(frame(final));
  expect(store.connection()).toBe('receiving');
  expect(store.get()?.done).toBe(true);
});

it('uses the send cursor when consecutive turns have the same prompt and answer', async () => {
  const { addPending } = await import('./live');
  const key = 'claude:repeat';
  const prior = ['user', 'assistant'].map((kind, i) => ({ offset: i, index: 0, kind, text: i ? 'OK' : 'Again',
    failed: false, file: '', timestamp: '' }));
  observeNewestPage(key, prior);
  addPending([], { id: 3, key, at: 2000, state: 'sending', text: 'Again' }, []);
  const store = createLiveStore(key);
  store.set({ ...partial, text: 'OK', user: { at: 2010, text: 'Again' } });
  const old: Block[] = [{ key: '0:0', kind: 'user', text: 'Again' }, { key: '1:0', kind: 'say', text: 'OK' }];
  expect(findReplyRecord(store.replies()[0], old, false)).toBeUndefined();
  expect(findReplyRecord(store.replies()[0], [...old, { ...old[0], key: '2:0' }, { ...old[1], key: '3:0' }], false)).toBe('3:0');
});

it('confirms identical finished answers independently in successive turns', () => {
  const store = createLiveStore();
  store.set({ ...final, text: 'OK', user: { at: 100, text: 'One' } });
  store.confirm(store.replies()[0], '2:0');
  store.set({ ...final, segment: 2, text: 'OK', user: { at: 200, text: 'Two' } });
  const blocks: Block[] = [{ key: '1:0', kind: 'user', text: 'One' }, { key: '2:0', kind: 'say', text: 'OK' },
    { key: '3:0', kind: 'user', text: 'Two' }, { key: '4:0', kind: 'say', text: 'OK' }];
  expect(findReplyRecord(store.replies()[0], blocks, false)).toBe('4:0');
});

it('matches a late previous reply even after the transcript moved into the next prompt', () => {
  const key = 'antigravity:late-record';
  const events = [
    { offset: 1, kind: 'user', text: 'First prompt' },
    { offset: 2, kind: 'assistant', text: 'Earlier completed answer' },
    { offset: 3, kind: 'user', text: 'New prompt' },
    { offset: 4, kind: 'tool', text: 'read_file' },
  ].map(event => ({ ...event, index: 0, failed: false, file: '', timestamp: '' }));
  observeNewestPage(key, events);
  const store = createLiveStore(key);
  store.set({ ...partial, user: { at: 1000, text: 'First prompt' }, text: 'Earlier completed answer' });
  const blocks: Block[] = [
    { key: '1:0', kind: 'user', text: 'First prompt' },
    { key: '2:0', kind: 'say', text: 'Earlier completed answer' },
    { key: '3:0', kind: 'user', text: 'New prompt' },
  ];
  expect(findReplyRecord(store.replies()[0], blocks, false)).toBe('2:0');
});

it('drops a finished reply that never matched once a later reply is recorded', () => {
  const store = createLiveStore('claude:unmatched');
  store.set({ ...final, message_id: 'msg_a:1', text: 'Never recorded under this id' });
  store.set({ ...partial, version: 10, segment: 2, text: 'Next answer' });
  expect(store.replies().map(r => r.snap.text)).toEqual(['Never recorded under this id', 'Next answer']);
  store.confirm(store.replies()[1], '4:0');
  expect(store.replies().map(r => r.snap.text)).toEqual(['Next answer']);
});

it('retains interrupted text and ignores delayed frames from the previous server', () => {
  const store = createLiveStore();
  store.set(partial);
  const newReply = { ...final, generation: 'second', text: 'Recovered turn' };
  store.set(newReply);
  store.confirm(store.replies()[1], '4:0');
  store.set(final);
  expect(store.get()).toEqual(newReply);
  expect(store.replies()[0].snap).toMatchObject({ text: partial.text, end_reason: 'interrupted' });
});

it('does not resurrect an earlier snapshot delivered after the next turn starts', () => {
  const store = createLiveStore('antigravity:stale');
  store.set(final);
  store.confirm(store.replies()[0], '2:0');
  const next = { ...partial, version: 10, segment: 2, text: '', user: { at: 2000, text: 'Next prompt' } };
  store.set(next, 'first:10');
  store.set({ ...final, version: 8 }, 'first:8');
  expect(store.get()).toEqual(next);
  expect(store.replies()).toEqual([]);
  expect(store.cursor()).toBe('first:10');
});

it('retries a phone watch when the new session is not on the board yet', async () => {
  const phone = await import('./phone');
  vi.spyOn(phone, 'phoneMode').mockReturnValue(true);
  vi.spyOn(phone, 'phoneWatchReady').mockReturnValue(true);
  const renew = vi.spyOn(phone, 'renewPhoneWatch')
    .mockRejectedValueOnce(new phone.PhoneError(404, 'live_watch_failed'))
    .mockResolvedValue(undefined);
  follow = startLiveFollow(createLiveStore(), 'claude', 'fixture', vi.fn());
  await vi.advanceTimersByTimeAsync(0);
  expect(renew).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1100);
  expect(renew).toHaveBeenCalledTimes(2);
});

it('does not carry a confirmed ACP reply into a new prompt identity with the same segment number', () => {
  const store = createLiveStore('antigravity:rpc-turn');
  const old = { ...final, turn_id: 'acp:3:first', user: { at: 100, text: 'First prompt' } };
  store.set(old);
  store.confirm(store.replies()[0], '2:0');
  const next = { ...old, version: old.version + 1, turn_id: 'acp:4:second',
    user: { at: 200, text: 'Second prompt' }, text: '', running: true, done: false };
  store.set(next);
  expect(store.replies()).toEqual([]);
  store.set({ ...next, version: next.version + 1, text: 'New answer' });
  expect(store.replies().map(r => r.snap.text)).toEqual(['New answer']);
});

it('uses finite reads to finish a turn while the event stream remains unavailable', async () => {
  const store = createLiveStore();
  let snapshots = 0;
  vi.spyOn(api, 'followLive').mockImplementation(async (_p, _id, receive, _signal, _cursor, snapshotOnly) => {
    if (!snapshotOnly) {
      receive(partial);
      throw new TypeError('stream ended');
    }
    snapshots++;
    receive(final);
  });
  follow = startLiveFollow(store, 'codex', 'fixture', vi.fn());
  await vi.advanceTimersByTimeAsync(1500);
  expect(snapshots).toBe(1);
  expect(store.connection()).toBe('receiving');
  expect(store.get()).toEqual(final);
});

it('reports a sustained desktop outage until a successful retry', async () => {
  const store = createLiveStore();
  const transport = vi.spyOn(api, 'followLive').mockRejectedValue(new TypeError('offline'));
  follow = startLiveFollow(store, 'codex', 'fixture', vi.fn());
  await vi.advanceTimersByTimeAsync(2499);
  expect(store.connection()).toBe('connecting');
  await vi.advanceTimersByTimeAsync(1);
  expect(store.connection()).toBe('disconnected');
  transport.mockImplementation(async (_provider, _id, receive, signal) => {
    receive(partial);
    await new Promise(resolve => signal.addEventListener('abort', resolve));
  });
  window.dispatchEvent(new Event('online'));
  await vi.advanceTimersByTimeAsync(0);
  expect(store.connection()).toBe('receiving');
});

it('releases unfocused streams immediately and updates their partial and final replies', async () => {
  const store = createLiveStore();
  const signals: AbortSignal[] = [];
  const snapshots = [partial, final];
  vi.stubGlobal('fetch', vi.fn(async (_url, init) => {
    signals.push(init.signal);
    const snap = snapshots.shift();
    expect(_url).toContain('?snapshot=true');
    return Response.json(snap);
  }));
  const refresh = vi.fn();
  follow = startLiveFollow(store, 'codex', 'fixture', refresh, false);
  await vi.advanceTimersByTimeAsync(0);
  expect(store.get()).toEqual(partial);
  expect(signals[0].aborted).toBe(true);
  await vi.advanceTimersByTimeAsync(1200);
  expect(store.get()).toEqual(final);
  expect(signals[1].aborted).toBe(true);
  expect(store.connection()).toBe('receiving');
  expect(refresh).toHaveBeenCalledTimes(2);
});

it('continues a mock turn between one-shot snapshots without replaying it when a pane refocuses', async () => {
  const { mockLive, mockRequest } = await import('../mock/server');
  const { SESSIONS } = await import('../mock/fixtures');
  const { provider, id } = SESSIONS.find(s => s.session.provider === 'codex')!.session;
  const ctl = new AbortController();
  const received = vi.fn();
  const send = mockRequest('POST', '/api/sessions/send', { provider, session_id: id, prompt: 'snapshot test' });
  await vi.advanceTimersByTimeAsync(300);
  await send;
  await mockLive(provider, id, received, ctl.signal, true);
  expect(received).toHaveBeenCalledTimes(1);
  expect(received.mock.calls[0][0]).toMatchObject({ running: true, user: { text: 'snapshot test' } });
  await vi.advanceTimersByTimeAsync(60_000);
  await mockLive(provider, id, received, ctl.signal, true);
  expect(received).toHaveBeenCalledTimes(2);
  const done = received.mock.calls[1][0];
  expect(done).toMatchObject({ done: true, running: false });
  const active = mockLive(provider, id, received, ctl.signal);
  expect(received.mock.calls[2][0]).toEqual(done);
  ctl.abort();
  await active;
});

it('recovers a silent open stream when its independent progress reads also fail', async () => {
  const store = createLiveStore();
  const probes = vi.spyOn(api, 'liveSnapshot').mockRejectedValue(new TypeError('read timed out'));
  let streams = 0;
  vi.spyOn(api, 'followLive').mockImplementation(async (_p, _id, receive, signal, _cursor, snapshotOnly) => {
    if (snapshotOnly) { receive(final); return; }
    streams++;
    receive(partial);
    await new Promise(resolve => signal.addEventListener('abort', resolve, { once: true }));
  });
  follow = startLiveFollow(store, 'codex', 'quiet-socket', vi.fn());
  await vi.advanceTimersByTimeAsync(5000);
  expect(probes).toHaveBeenCalledTimes(1);
  expect(store.get()).toEqual(partial);
  await vi.advanceTimersByTimeAsync(5500);
  expect(streams).toBe(1);
  expect(store.get()).toEqual(final);
  expect(store.connection()).toBe('receiving');
});
