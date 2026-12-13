import { afterEach, expect, it, vi } from 'vitest';
import { canJoinRunningTurn, changeQueued, dispatchHead, sendQueuedNow, enqueue, queueEntries, queuedMessageMode, queueWait } from './sessionQueue';
import type { QueueEntry } from './sessionQueue';
import type { QueuedWork } from './sessionQueue';

const message = (text: string): QueuedWork => ({ kind: 'message', text, payload: { provider: 'codex', session_id: 'session', prompt: text, cwd: '/tmp' } });
const command: QueuedWork = { kind: 'command', text: '/compact', args: '', command: { name: 'compact', kind: 'app', scope: 'app', insert: '', description: '' } };
afterEach(() => vi.unstubAllGlobals());

it('waits for idle and dispatches interleaved messages and commands once in FIFO order', async () => {
  vi.stubGlobal('navigator', {});
  const key = 'fifo';
  for (const item of [message('one'), command, message('two')]) expect(enqueue(key, item, true)).toBe(true);
  const rows = queueEntries(key);
  const run = vi.fn(async () => {});
  await dispatchHead(key, rows[0].id, async () => false, run);
  await dispatchHead(key, rows[1].id, async () => true, run);
  expect(run).not.toHaveBeenCalled();
  for (const row of rows) await Promise.all([1, 2].map(() => dispatchHead(key, row.id, async () => true, run)));
  expect(run.mock.calls).toHaveLength(3);
  expect(queueEntries(key)).toEqual([]);
});

it('retains an interrupted command for explicit retry and allows cancellation of later messages', async () => {
  vi.stubGlobal('navigator', {});
  const key = 'interrupted';
  enqueue(key, command, true);
  enqueue(key, message('later'), true);
  const [first, second] = queueEntries(key);
  await expect(dispatchHead(key, first.id, async () => true, async () => {
    await changeQueued(key, first.id, true);
    expect(queueEntries(key)[0].phase).toBe('claimed');
    await changeQueued(key, second.id);
    throw Error('disconnected');
  })).rejects.toThrow('disconnected');
  const run = vi.fn(async () => {});
  await dispatchHead(key, first.id, async () => true, run);
  expect(run).not.toHaveBeenCalled();
  await changeQueued(key, first.id, true);
  await dispatchHead(key, first.id, async () => true, run);
  expect(run).toHaveBeenCalledOnce();
  expect(queueEntries(key)).toEqual([]);
});

it('reports a storage failure before the composer clears the draft', () => {
  expect(enqueue('no-device-key', message('keep me'))).toBe(false);
});


it('sends only the selected message and keeps commands and other messages in place', async () => {
  vi.stubGlobal('navigator', {});
  const key = 'send-now';
  for (const item of [message('one'), command, message('two'), message('three')]) enqueue(key, item, true);
  const [, slash, selected] = queueEntries(key);
  const run = vi.fn(async (_entry: QueuedWork) => {});
  await sendQueuedNow(key, slash.id, () => true, run);
  await sendQueuedNow(key, selected.id, () => false, run);
  expect(run).not.toHaveBeenCalled();
  await Promise.all([1, 2].map(() => sendQueuedNow(key, selected.id, () => true, run)));
  expect(run).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({id: selected.id, ...message('two')}));
  expect(queueEntries(key).map(entry => entry.text)).toEqual(['one', '/compact', 'three']);
});

it('claims a message once when manual and automatic sends race', async () => {
  vi.stubGlobal('navigator', {});
  const key = 'send-race';
  enqueue(key, message('one'), true);
  const [first] = queueEntries(key);
  const run = vi.fn(async () => {});
  await Promise.all([
    dispatchHead(key, first.id, async () => true, run),
    sendQueuedNow(key, first.id, () => true, run),
  ]);
  expect(run).toHaveBeenCalledOnce();
  expect(queueEntries(key)).toEqual([]);
});

it('only joins active Codex and Claude turns for ordinary opted-in messages', () => {
  const base = message('follow up') as Extract<QueuedWork, { kind: 'message' }>;
  const follow = { ...base, joinTurn: true };
  expect(canJoinRunningTurn(follow)).toBe(true);
  expect(canJoinRunningTurn({ ...follow, payload: { ...base.payload, provider: 'claude' } })).toBe(true);
  for (const other of [base, command, { ...follow, joinTurn: false }, { ...follow, text: '/compact' },
    { ...follow, payload: { ...base.payload, provider: 'antigravity' as const } },
    { ...follow, payload: { ...base.payload, route: 'live' as const } },
    { ...follow, payload: { ...base.payload, fork: true } }]) {
    expect(canJoinRunningTurn(other)).toBe(false);
  }
});

it('sends a queued message to its own session unless a queued /fork or /new came first', () => {
  // Regression: a branch / new-session mode switched on for the draft took over the
  // message queued earlier, which then went to another session (and used up the mode).
  expect(queuedMessageMode({ fork: true, fresh: false, fromQueue: false })).toBeNull();
  expect(queuedMessageMode({ fork: false, fresh: true, fromQueue: false })).toBeNull();
  expect(queuedMessageMode({ fork: true, fresh: false, fromQueue: true })).toBe('fork');
  expect(queuedMessageMode({ fork: false, fresh: true, fromQueue: true })).toBe('new');
  expect(queuedMessageMode({ fork: false, fresh: false, fromQueue: true })).toBeNull();
});

it('names what the first queued item is waiting for', () => {
  const head = { ...message('one'), id: 'a', at: 1, phase: 'waiting' } as QueueEntry;
  const idle = { head, executing: false, joinNow: false, ready: true, locked: false, running: false, pendingMessages: false, childRunning: false, waitingForTurn: false };
  expect(queueWait(idle)).toBe('next');
  expect(queueWait({ ...idle, running: true, waitingForTurn: true })).toBe('turn');
  expect(queueWait({ ...idle, running: true, waitingForTurn: true, joinNow: true })).toBe('join');
  // A failed or unconfirmed message in the transcript holds the queue: say so.
  expect(queueWait({ ...idle, pendingMessages: true, waitingForTurn: true })).toBe('pending');
  expect(queueWait({ ...idle, running: true, pendingMessages: true, waitingForTurn: true })).toBe('turn');
  expect(queueWait({ ...idle, childRunning: true, waitingForTurn: true })).toBe('child');
  expect(queueWait({ ...idle, locked: true, running: true })).toBe('locked');
  expect(queueWait({ ...idle, ready: false })).toBe('offline');
  expect(queueWait({ ...idle, head: { ...head, phase: 'claimed' } })).toBe('check');
  expect(queueWait({ ...idle, head: { ...head, phase: 'claimed' }, executing: true })).toBe('sending');
});
