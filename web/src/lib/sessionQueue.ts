import type { api } from '../api';
import type { SlashCommand } from '../types';
import { newReceiptId, readRecoveryRows, recoveryRowPrefix, writeRecoveryRow } from './recoveryStorage';

export type QueuedWork =
  | { kind: 'message'; text: string; joinTurn?: boolean; payload: Parameters<typeof api.sendPrompt>[0] }
  | { kind: 'command'; text: string; command: SlashCommand; args: string };
/** Only the managed Codex and Claude transports accept input during a turn.
 * Existing persisted queue entries and explicit "add to queue" keep waiting. */
export function canJoinRunningTurn(work: QueuedWork): boolean {
  return work.kind === 'message' && work.joinTurn === true
    && (work.payload.provider === 'codex' || work.payload.provider === 'claude')
    && !work.payload.route && !work.payload.fork && !work.text.trimStart().startsWith('/');
}

export type QueueEntry = QueuedWork & { id: string; at: number; phase: 'waiting' | 'claimed' };

const listeners = new Map<string, Set<() => void>>();
const active = new Set<string>();
// Demo mode has no authenticated desktop recovery key.
const demo = new Map<string, Map<string, QueueEntry>>();

export function queueEntries(key: string): QueueEntry[] {
  const rows = demo.get(key);
  const entries = rows ? [...rows.values()] : readRecoveryRows<QueueEntry>('queue:' + key);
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
  return () => {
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
    writeRecoveryRow(slot, id, entry);
    if (readRecoveryRows<QueueEntry>(slot).find(row => row.id === id)?.phase !== entry?.phase) return false;
  }
  for (const refresh of listeners.get(key) ?? []) refresh();
  return true;
}

export function enqueue(key: string, work: QueuedWork, demoMode = false) {
  if (demoMode && !demo.has(key)) demo.set(key, new Map());
  const id = newReceiptId();
  const at = Math.max(Date.now(), (queueEntries(key).at(-1)?.at ?? 0) + 1);
  return store(key, id, { ...work, id, at, phase: 'waiting' });
}

export function queueExecuting(id: string) { return active.has(id); }

async function exclusive(key: string, id: string, run: () => Promise<void>, wait = false) {
  if (navigator.locks) await navigator.locks.request('seeagents/queue/' + key + '/' + id, { ifAvailable: !wait }, lock => lock ? run() : undefined);
  else await run();
}

export async function changeQueued(key: string, id: string, retry = false) {
  const change = () => {
    const entry = queueEntries(key).find(row => row.id === id);
    if (!entry || active.has(id)) return;
    store(key, id, retry ? { ...entry, phase: 'waiting' } : undefined);
  };
  // Waiting items may be cancelled even while an earlier command holds the lock.
  if (queueEntries(key).find(row => row.id === id)?.phase === 'waiting') change();
  else await exclusive(key, id, async () => change());
}

type QueuedMessage = Extract<QueueEntry, { kind: 'message' }>;

// The same item lock guards automatic dispatch, an explicit send and recovery edits.
async function dispatchQueued<T extends QueueEntry>(
  key: string, id: string, ready: () => boolean | Promise<boolean>,
  select: (entries: QueueEntry[]) => T | undefined, run: (entry: T) => Promise<void>, wait = false,
) {
  await exclusive(key, id, async () => {
    if (!await ready()) return;
    const entry = select(queueEntries(key));
    if (entry?.id !== id || entry.phase !== 'waiting' || active.has(id)) return;
    active.add(id);
    try {
      if (!store(key, id, { ...entry, phase: 'claimed' })) return;
      await run(entry);
      store(key, id);
    } finally {
      active.delete(id);
      for (const refresh of listeners.get(key) ?? []) refresh();
    }
  }, wait);
}

export function dispatchHead(key: string, id: string, ready: () => Promise<boolean>, run: (entry: QueueEntry) => Promise<void>) {
  return dispatchQueued(key, id, ready, entries => entries[0], run);
}

export function sendQueuedNow(key: string, id: string, ready: () => boolean, run: (entry: QueuedMessage) => Promise<void>) {
  return dispatchQueued(key, id, ready, entries => entries.find((entry): entry is QueuedMessage =>
    entry.id === id && entry.kind === 'message'), run, true);
}
