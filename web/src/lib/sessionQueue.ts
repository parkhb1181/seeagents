import type { api } from '../api';
import type { SlashCommand } from '../types';
import { isUnsaved, newReceiptId, onRecoveryKey, readRecoveryRows, recoveryRowPrefix, savedValue, savedValueKey, saveValue, writeRecoveryRow } from './recoveryStorage';

export type QueuedWork =
  /** `unasked` (of either kind): written for another agent, and not among what a handoff
   * to this one was confirmed with. `tasks`: sending it would end the session's background
   * tasks, so it waits for them. */
  | { kind: 'message'; text: string; joinTurn?: boolean; payload: Parameters<typeof api.sendPrompt>[0]; unasked?: true; tasks?: true }
  /** `foreign`: queued for another agent, which this one cannot run (see `handedOff`).
   * `agreed`: a `/handoff` the user confirmed; one of an earlier version was never asked about. */
  | { kind: 'command'; text: string; command: SlashCommand; args: string; foreign?: true; agreed?: true; unasked?: true };
/** Only the managed Codex and Claude transports accept input during a turn.
 * Existing persisted queue entries and explicit "add to queue" keep waiting. */
export function canJoinRunningTurn(work: QueuedWork): boolean {
  return work.kind === 'message' && work.joinTurn === true
    && (work.payload.provider === 'codex' || work.payload.provider === 'claude')
    && !work.payload.route && !work.payload.fork && !work.text.trimStart().startsWith('/');
}

/**
 * Whether a queued message is sent as a branch or a new session (the composer's
 * "next message" mode) or as queued. Only a `/fork` or `/new` that itself waited in
 * the queue applies to the messages behind it; a mode switched on for the draft
 * must not take over a message that was queued earlier for this session.
 */
export function queuedMessageMode(next: { fork: boolean; fresh: boolean; fromQueue: boolean }): 'new' | 'fork' | null {
  if (!next.fromQueue) return null;
  return next.fresh ? 'new' : next.fork ? 'fork' : null;
}

/**
 * The mode a queued `/new` or `/fork` left for the messages behind it. The command itself
 * is gone from the queue by then, so it is stored: reopening the session must not send
 * those messages to the old conversation.
 */
export function savedQueueMode(key: string): 'new' | 'fork' | null {
  const mode = savedValue<unknown>('queue-mode:' + key);
  return mode === 'new' || mode === 'fork' ? mode : null;
}

export function saveQueueMode(key: string, mode: 'new' | 'fork' | null) {
  saveValue('queue-mode:' + key, mode ?? undefined);
}

/** The mode that applies to the queue now. Another window may have run the `/new` or `/fork`,
 * or used it up, so what is stored counts, not what this window last knew (`own`), unless
 * this one could not store it. */
export function sharedQueueMode(key: string, own: 'new' | 'fork' | null): 'new' | 'fork' | null {
  const name = 'queue-mode:' + key;
  return isUnsaved(name) || !savedValueKey(name) ? own : savedQueueMode(key);
}

/** `/new` or `/fork` picked for the draft itself: without it, sending the draft after a
 * restart would go into the session it was meant to leave. */
export function savedDraftMode(key: string): 'new' | 'fork' | null {
  const mode = savedValue<unknown>('draft-mode:' + key);
  return mode === 'new' || mode === 'fork' ? mode : null;
}

export function saveDraftMode(key: string, mode: 'new' | 'fork' | null) {
  saveValue('draft-mode:' + key, mode ?? undefined);
}

/** What the first queued item is waiting for, in the order the composer checks it. */
export type QueueWait = 'sending' | 'check' | 'join' | 'locked' | 'offline' | 'pending' | 'child' | 'turn' | 'tasks' | 'next';

export function queueWait(state: {
  head: QueueEntry; executing: boolean; joinNow: boolean; ready: boolean; locked: boolean;
  running: boolean; pendingMessages: boolean; childRunning: boolean; waitingForTurn: boolean;
}): QueueWait {
  if (state.executing) return 'sending';
  if (state.head.phase === 'claimed') return 'check';
  if (!state.ready) return 'offline';
  if (state.locked) return 'locked';
  if (state.joinNow) return 'join';
  if (state.running) return 'turn';
  // A message still on its way holds the queue (failed or unconfirmed ones do not: see inFlightMessages).
  if (state.pendingMessages) return 'pending';
  if (state.childRunning) return 'child';
  if (state.waitingForTurn) return 'turn';
  return waitsForTasks(state.head) ? 'tasks' : 'next';
}

export type QueueEntry = QueuedWork & { id: string; at: number; phase: 'waiting' | 'claimed' };

export const waitsForTasks = (entry?: QueuedWork): boolean => entry?.kind === 'message' && entry.tasks === true;

const listeners = new Map<string, Set<() => void>>();
const active = new Set<string>();
// Demo mode has no authenticated desktop recovery key.
const demo = new Map<string, Map<string, QueueEntry>>();

export function queueEntries(key: string): QueueEntry[] {
  const rows = demo.get(key);
  const entries = rows ? [...rows.values()] : readRecoveryRows<QueueEntry>('queue:' + key)
    .map(entry => entry.kind === 'message' ? { ...entry, text: entry.text ?? entry.payload.prompt } : entry);
  return entries.sort((a, b) => a.at - b.at || a.id.localeCompare(b.id));
}

export function watchQueue(key: string, refresh: () => void) {
  const set = listeners.get(key) ?? new Set();
  set.add(refresh);
  listeners.set(key, set);
  let prefix = recoveryRowPrefix('queue:' + key);
  const changed = (e: StorageEvent) => {
    prefix ??= recoveryRowPrefix('queue:' + key);
    if (!e.key || (prefix && e.key.startsWith(prefix))) refresh();
  };
  window.addEventListener('storage', changed);
  const stopWaiting = onRecoveryKey(refresh);
  return () => {
    stopWaiting();
    set.delete(refresh);
    if (!set.size) listeners.delete(key);
    window.removeEventListener('storage', changed);
  };
}

function store(key: string, id: string, entry?: QueueEntry) {
  const rows = demo.get(key);
  if (rows) {
    if (entry) rows.set(id, entry);
    else rows.delete(id);
  } else {
    const slot = 'queue:' + key;
    const stored = entry?.kind === 'message' && entry.text === entry.payload.prompt ? { ...entry, text: undefined } : entry;
    if (!writeRecoveryRow(slot, id, stored)) return false;
  }
  for (const refresh of listeners.get(key) ?? []) refresh();
  return true;
}

export function enqueue(key: string, work: QueuedWork, demoMode = false, moved?: Partial<Pick<QueueEntry, 'id' | 'at' | 'phase'>>) {
  if (demoMode && !demo.has(key)) demo.set(key, new Map());
  const id = moved?.id ?? newReceiptId();
  const at = moved?.at ?? Math.max(Date.now(), (queueEntries(key).at(-1)?.at ?? 0) + 1);
  return store(key, id, { ...work, id, at, phase: moved?.phase ?? 'waiting' });
}

export function queueExecuting(id: string) { return active.has(id); }

/** A queued /fork belongs to the first message behind it. When sending or removing
 * that message early, consume the still-waiting command too. */
export function bindQueuedFork(key: string, earlyId?: string, removing = false) {
  const commands: string[] = [];
  for (const row of queueEntries(key)) {
    if (row.kind === 'command') {
      if (row.command.name === 'fork' && row.phase === 'waiting' && !row.foreign && !row.unasked) commands.push(row.id);
      continue;
    }
    if (earlyId && row.id !== earlyId) { commands.length = 0; continue; }
    if (earlyId && (!commands.length || row.phase !== 'waiting')) return false;
    if (!removing && !row.payload.fork && !store(key, row.id, { ...row, payload: { ...row.payload, fork: true, route: undefined } })) return false;
    if (earlyId) for (const id of commands) store(key, id);
    return true;
  }
  return false;
}

async function exclusive(key: string, id: string, run: () => Promise<void>, wait = false) {
  if (navigator.locks) await navigator.locks.request('seeagents/queue/' + key + '/' + id, { ifAvailable: !wait }, lock => lock ? run() : undefined);
  else await run();
}

export async function changeQueued(key: string, id: string, retry = false) {
  const change = () => {
    if (!retry) bindQueuedFork(key, id, true);
    const entry = queueEntries(key).find(row => row.id === id);
    if (!entry || active.has(id)) return;
    if (!retry) return void store(key, id);
    // Trying it again is the user's word for one nobody was asked about.
    store(key, id, { ...entry, phase: 'waiting', unasked: undefined });
  };
  // Waiting items may be cancelled even while an earlier command holds the lock.
  if (queueEntries(key).find(row => row.id === id)?.phase === 'waiting') change();
  else await exclusive(key, id, async () => change());
}

type QueuedMessage = Extract<QueueEntry, { kind: 'message' }>;
/** `wait`: the running turn did not take the message, so it starts the next one. `tasks`:
 * it would end background tasks, so it waits for them. */
export type Dispatched = void | 'wait' | 'tasks';

// The same item lock guards automatic dispatch, an explicit send and recovery edits.
async function dispatchQueued<T extends QueueEntry>(
  key: string, id: string, ready: () => boolean | Promise<boolean>,
  select: (entries: QueueEntry[]) => T | undefined, run: (entry: T) => Promise<Dispatched>, wait = false,
) {
  await exclusive(key, id, async () => {
    if (!await ready()) return;
    if (wait) bindQueuedFork(key, id);
    const entry = select(queueEntries(key));
    if (entry?.id !== id || entry.phase !== 'waiting' || active.has(id)) return;
    active.add(id);
    try {
      if (!store(key, id, { ...entry, phase: 'claimed' })) return;
      const waits = await run(entry);
      store(key, id, waits && entry.kind === 'message'
        ? { ...entry, phase: 'waiting', joinTurn: false, tasks: waits === 'tasks' || undefined } : undefined);
    } finally {
      active.delete(id);
      for (const refresh of listeners.get(key) ?? []) refresh();
    }
  }, wait);
}

export function dispatchHead(key: string, id: string, ready: () => Promise<boolean>, run: (entry: QueueEntry) => Promise<Dispatched>) {
  return dispatchQueued(key, id, ready, entries => entries[0], run);
}

export function sendQueuedNow(key: string, id: string, ready: () => boolean, run: (entry: QueuedMessage) => Promise<Dispatched>) {
  return dispatchQueued(key, id, ready, entries => entries.find((entry): entry is QueuedMessage =>
    entry.id === id && entry.kind === 'message'), run, true);
}

/**
 * A queued item rewritten for the session a conversation was handed to: messages go
 * to the new session in the same folder, without the old agent's model, effort, speed
 * or route (they meant nothing to the new agent). A command only the old agent has is
 * marked: it is shown, not run. So is another `/handoff`: it was agreed to for the session
 * it was typed in. Anything the handoff was not confirmed with (not `asked`: another browser
 * kept it) waits until the user sends it.
 */
export function handedOff(work: QueuedWork, to: { provider: QueuedMessage['payload']['provider']; id: string }, cwd?: string | null, asked = true): QueuedWork {
  if (work.kind === 'command') {
    const { kind, name } = work.command;
    const foreign = kind === 'native' || name === 'handoff' || (name === 'goal' && to.provider !== 'codex')
      || (['compact', 'fork'].includes(name) && to.provider === 'antigravity');
    if (foreign) return { ...work, foreign: true };
    // Handed on again, to an agent that has it.
    const { foreign: _before, unasked: _asked, ...own } = work;
    if (!asked) return { ...own, unasked: true };
    return 'foreign' in work || 'unasked' in work ? own : work;
  }
  const { unasked: _before, tasks: _there, ...message } = work;
  return { ...message, payload: { provider: to.provider, session_id: to.id, cwd: cwd ?? work.payload.cwd, prompt: work.payload.prompt }, ...(asked ? {} : { unasked: true as const }) };
}

type Provider = QueuedMessage['payload']['provider'];
interface Confirmed { to: Provider; ids: string[] }
const confirmed = new Map<string, Confirmed>();

/** A message whose sending broke off: only the user can say whether it arrived. */
const unsettled = (entry: QueueEntry) => entry.kind === 'message' && entry.phase === 'claimed' && !entry.unasked;

/** Still to go along with a handoff: all but a command that was started. */
export const toCarry = (entry: QueueEntry) => entry.phase === 'waiting' || Boolean(entry.unasked) || unsettled(entry);

/** What waits in the queue now: what the question before a handoff names. */
export const waitingIds = (key: string) => queueEntries(key).filter(entry => entry.phase === 'waiting').map(entry => entry.id);

/** The user confirmed a handoff of this session to `to`, with the items `ids` that the
 * question named. Without them: with all that waits now. */
export function confirmQueued(key: string, to: Provider, ids = queueEntries(key).map(entry => entry.id)) {
  const value = { to, ids };
  confirmed.set(key, value);
  saveValue('handed:' + key, value);
}

/** What may go on to `to` without asking again: the conversation can have moved on since. */
export function confirmedQueued(key: string, to: Provider): ReadonlySet<string> {
  const value = confirmed.get(key) ?? savedValue<Confirmed>('handed:' + key);
  return new Set(value?.to === to ? value.ids : []);
}

/**
 * After a handoff: move the items still waiting in one session's queue to another's,
 * in the order they were written, also with what waits there. An item being sent stays where
 * it is, so nothing is sent twice. A message whose sending broke off goes along as such: the
 * old session is out of sight, and there too only the user sends it again. One held back
 * because nobody was asked about it goes along, to be asked about there. A moved item keeps its
 * id, which is also its receipt: closed between the two writes, the app finds it in both
 * queues and only takes it out of the first; sent already, the server knows the receipt.
 */
export async function moveQueued(from: string, to: string, change: (work: QueuedWork, id: string) => QueuedWork) {
  if (demo.has(from) && !demo.has(to)) demo.set(to, new Map());
  const movable = (entry: QueueEntry) => toCarry(entry) && !active.has(entry.id);
  let moved = 0;
  for (const entry of queueEntries(from)) {
    if (!movable(entry)) continue;
    let done = false;
    await exclusive(from, entry.id, async () => {
      const current = queueEntries(from).find(row => row.id === entry.id);
      if (!current || !movable(current)) return;
      const { id, at, phase: _phase, ...work } = current;
      const phase = unsettled(current) ? 'claimed' : 'waiting';
      const there = queueEntries(to).some(row => row.id === id);
      if (there || enqueue(to, change(work as QueuedWork, id), demo.has(to), { id, at, phase })) {
        store(from, id);
        moved++;
        done = true;
      }
    });
    // Later messages must not overtake one that could not be moved.
    if (!done && !unsettled(entry)) break;
  }
  return moved;
}
