import { afterEach, expect, it, vi } from 'vitest';
import type { SlashCommand } from '../types';
import * as storage from './recoveryStorage';
import { canJoinRunningTurn, changeQueued, dispatchHead, handedOff, moveQueued, sendQueuedNow, enqueue, queueEntries, queuedMessageMode, queueWait } from './sessionQueue';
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
  const behindTasks = { ...idle, head: { ...message('one'), id: 'a', at: 1, phase: 'waiting', tasks: true } as QueueEntry };
  expect(queueWait(behindTasks)).toBe('tasks');
  expect(queueWait({ ...behindTasks, running: true })).toBe('turn');
  expect(handedOff(behindTasks.head, { provider: 'codex', id: 'b' })).not.toHaveProperty('tasks');
  expect(queueWait({ ...idle, locked: true, running: true })).toBe('locked');
  expect(queueWait({ ...idle, ready: false })).toBe('offline');
  expect(queueWait({ ...idle, head: { ...head, phase: 'claimed' } })).toBe('check');
  expect(queueWait({ ...idle, head: { ...head, phase: 'claimed' }, executing: true })).toBe('sending');
});

it('moves what was queued behind a handoff to the new session, in order, for the new agent', async () => {
  // Regression: a follow-up typed after `/handoff codex` stayed in the hidden Claude
  // session's queue and was never sent.
  vi.stubGlobal('navigator', {});
  const from = 'claude:old', to = 'codex:new';
  const handoff: QueuedWork = { kind: 'command', text: '/handoff codex', args: 'codex', command: { name: 'handoff', kind: 'app', scope: 'app', insert: '', description: '' } };
  const chosen = (text: string): QueuedWork => ({ kind: 'message', text, joinTurn: true,
    payload: { provider: 'claude', session_id: 'old', cwd: '/repo', prompt: text, model: 'opus', effort: 'high', fast: 'on', fork: true } });
  enqueue(to, message('already there'), true);
  for (const item of [handoff, chosen('테스트까지 실행해줘'), command, chosen('then commit')]) enqueue(from, item, true);
  const [head] = queueEntries(from);
  const retarget = (work: QueuedWork) => handedOff(work, { provider: 'codex', id: 'new' }, '/repo');
  await dispatchHead(from, head.id, async () => true, async () => {
    expect(await moveQueued(from, to, retarget)).toBe(3);
  });
  expect(queueEntries(from)).toEqual([]);
  const moved = queueEntries(to);
  expect(moved.map(entry => entry.text)).toEqual(['already there', '테스트까지 실행해줘', '/compact', 'then commit']);
  expect(moved.every(entry => entry.phase === 'waiting')).toBe(true);
  expect(moved[1]).toMatchObject({ kind: 'message', joinTurn: true });
  expect(moved[1].kind === 'message' && moved[1].payload).toEqual({ provider: 'codex', session_id: 'new', cwd: '/repo', prompt: '테스트까지 실행해줘' });
  // Each moved item is sent once, from its new queue.
  const run = vi.fn(async () => {});
  for (const row of moved) await Promise.all([1, 2].map(() => dispatchHead(to, row.id, async () => true, run)));
  expect(run).toHaveBeenCalledTimes(4);
  expect(queueEntries(to)).toEqual([]);
});

it('leaves an item being sent in the old queue when handing off, and takes along one awaiting a check', async () => {
  vi.stubGlobal('navigator', {});
  const from = 'claude:busy', to = 'codex:busy';
  for (const item of [message('claimed'), message('sending'), message('waiting')]) enqueue(from, item, true);
  const [claimed, sending] = queueEntries(from);
  await expect(dispatchHead(from, claimed.id, async () => true, async () => { throw Error('lost'); })).rejects.toThrow('lost');
  await sendQueuedNow(from, sending.id, () => true, async () => {
    await moveQueued(from, to, work => handedOff(work, { provider: 'codex', id: 'busy' }));
  });
  expect(queueEntries(from)).toHaveLength(0);
  expect(queueEntries(to).map(entry => [entry.text, entry.phase])).toEqual([['claimed', 'claimed'], ['waiting', 'waiting']]);
});

it('keeps the queue in place when nothing is moved (a failed handoff)', () => {
  vi.stubGlobal('navigator', {});
  enqueue('claude:failed', message('stay'), true);
  expect(queueEntries('claude:failed').map(entry => entry.text)).toEqual(['stay']);
  expect(queueEntries('codex:failed')).toEqual([]);
  expect(handedOff(command, { provider: 'codex', id: 'x' })).toBe(command);
});

it('remembers a queued /new or /fork for the messages behind it after a restart', async () => {
  const { savedQueueMode, saveQueueMode } = await import('./sessionQueue');
  const kept = new Map<string, unknown>();
  const read = vi.spyOn(storage, 'savedValue').mockImplementation(<T,>(name: string) => kept.get(name) as T | undefined);
  const write = vi.spyOn(storage, 'saveValue').mockImplementation((name, value) => { if (value === undefined) kept.delete(name); else kept.set(name, value); });
  try {
    saveQueueMode('claude:a', 'new');
    expect(savedQueueMode('claude:a')).toBe('new');
    expect(savedQueueMode('claude:b')).toBeNull();
    saveQueueMode('claude:a', null);
    expect(savedQueueMode('claude:a')).toBeNull();
    kept.set('queue-mode:claude:a', { odd: true });
    expect(savedQueueMode('claude:a')).toBeNull();
  } finally { read.mockRestore(); write.mockRestore(); }
});

it('stops moving at the first message it cannot move, so the order is kept', async () => {
  vi.stubGlobal('navigator', { locks: { request: async (name: string, _o: unknown, run: (lock: unknown) => unknown) => run(name.includes(blocked) ? null : {}) } });
  const from = 'order-from';
  for (const text of ['one', 'two', 'three']) enqueue(from, message(text), true);
  const blocked = queueEntries(from)[1].id;
  expect(await moveQueued(from, 'order-to', work => work)).toBe(1);
  expect(queueEntries('order-to').map(e => e.text)).toEqual(['one']);
  expect(queueEntries(from).map(e => e.text)).toEqual(['two', 'three']);
});

it('finishes a move the app was closed in the middle of, without a second copy', async () => {
  vi.stubGlobal('navigator', {});
  const [from, to] = ['cut-from', 'cut-to'];
  for (const text of ['one', 'two']) enqueue(from, message(text), true);
  const [first] = queueEntries(from);
  // Written to the new queue, not yet taken out of the old one.
  enqueue(to, message('one'), true, { id: first.id, at: first.at });
  await moveQueued(from, to, work => work);
  expect(queueEntries(from)).toEqual([]);
  expect(queueEntries(to).map(e => e.text)).toEqual(['one', 'two']);
  expect(queueEntries(to)[0].id).toBe(first.id);
});

it('keeps the order when a message moves only after a newer one was queued there', async () => {
  vi.stubGlobal('navigator', {});
  enqueue('late-from', message('A'), true);
  await new Promise(done => setTimeout(done, 5));
  enqueue('late-to', message('B'), true);
  await moveQueued('late-from', 'late-to', work => work);
  expect(queueEntries('late-to').map(e => e.text)).toEqual(['A', 'B']);
});

it('marks a queued command the new agent does not have', () => {
  const command = (name: string, kind: 'app' | 'native') => ({ kind: 'command' as const, text: '/' + name, args: '',
    command: { name, kind, scope: 'app', description: '', insert: '' } as SlashCommand });
  const foreign = (name: string, kind: 'app' | 'native', provider: 'claude' | 'codex' | 'antigravity') =>
    'foreign' in handedOff(command(name, kind), { provider, id: 'x' });
  expect(foreign('goal', 'app', 'claude')).toBe(true);
  expect(foreign('goal', 'app', 'codex')).toBe(false);
  expect(foreign('clear', 'native', 'codex')).toBe(true);
  expect(foreign('compact', 'app', 'antigravity')).toBe(true);
  expect(foreign('rename', 'app', 'claude')).toBe(false);
  const there = handedOff(command('goal', 'app'), { provider: 'claude', id: 'x' });
  expect('foreign' in handedOff(there, { provider: 'codex', id: 'y' })).toBe(false);
});

it('never runs a second handoff in the session the first one led to', () => {
  const second: QueuedWork = { kind: 'command', text: '/handoff claude', args: 'claude', command: { name: 'handoff', kind: 'app', scope: 'app', insert: '', description: '' } };
  const moved = handedOff(second, { provider: 'codex', id: 'new' });
  expect(moved).toMatchObject({ foreign: true });
  expect(handedOff(moved, { provider: 'claude', id: 'back' })).toMatchObject({ foreign: true });
});
