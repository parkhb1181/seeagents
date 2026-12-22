import { loadCreds, phoneMode, phoneSnapshotKey, open, seal, unb64, type PhoneCreds, type Envelope } from './phone';
import { sha256 } from '@noble/hashes/sha256';
import type { BoardSnapshot, ChatEvent, PaneRef } from '../types';

// Only the last board and one recent transcript. Never cache approvals, account details,
// pending sends, or responses while redaction is known to be disabled. The box is bound to a pairing.
const TTL = 24 * 60 * 60 * 1000;
const MAX_BYTES = 512 * 1024;
type Slot = 'board' | 'chat';
type StorageLike = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
interface Saved<T> { at: number; slot: Slot; value: T }
export interface CachedConversation {
  ref: PaneRef;
  events: ChatEvent[];
  cursor?: number;
  activeRun: boolean;
  partial: boolean;
}

export function snapshotKey(creds: PhoneCreds, slot: Slot) { return phoneSnapshotKey(creds, slot); }
export { clearPhoneSnapshots } from './phone';

// Separate the cache encryption key from the transport key.
function snapshotSecret(creds: PhoneCreds) {
  const key = unb64(creds.key);
  const tag = new TextEncoder().encode(`seeagents-phone-snapshot-v1/${creds.desktop}/${creds.device}/`);
  const input = new Uint8Array(tag.length + key.length);
  input.set(tag); input.set(key, tag.length);
  return sha256(input);
}

export function readSnapshot<T>(creds: PhoneCreds, slot: Slot, storage: StorageLike, now = Date.now()): T | undefined {
  const key = snapshotKey(creds, slot);
  try {
    const raw = storage.getItem(key);
    if (!raw) return;
    const saved = open<Saved<T>>(snapshotSecret(creds), JSON.parse(raw) as Envelope);
    if (saved?.slot === slot && Number.isFinite(saved.at) && now >= saved.at && now - saved.at <= TTL) return saved.value;
    storage.removeItem(key);
  } catch { /* No cache is necessary for the app to work. */ }
}

export function writeSnapshot<T>(creds: PhoneCreds, slot: Slot, value: T, storage: StorageLike, now = Date.now()) {
  const key = snapshotKey(creds, slot);
  try {
    const saved = { at: now, slot, value };
    if (new TextEncoder().encode(JSON.stringify(saved)).length > MAX_BYTES) {
      storage.removeItem(key);
      return;
    }
    storage.setItem(key, JSON.stringify(seal(snapshotSecret(creds), saved)));
  } catch { /* Storage full, disabled, or unavailable. */ }
}

function read<T>(slot: Slot): T | undefined {
  if (!phoneMode()) return;
  const creds = loadCreds();
  if (creds) return readSnapshot<T>(creds, slot, localStorage);
}
function write<T>(slot: Slot, value: T) {
  if (!phoneMode()) return;
  const creds = loadCreds();
  if (creds) writeSnapshot(creds, slot, value, localStorage);
}

export function readPhoneBoard() {
  const board = read<BoardSnapshot>('board');
  return board && ['needs', 'running', 'failed', 'stopped', 'done'].every(status =>
    Array.isArray(board.groups?.[status as keyof BoardSnapshot['groups']])) ? board : undefined;
}
export const cachePhoneBoard = (board: BoardSnapshot) => {
  // The list needs session metadata, not the board's recent tool/event excerpts.
  // Keep the disk snapshot small and avoid storing those excerpts twice.
  const groups = { ...board.groups };
  for (const status of Object.keys(groups) as (keyof typeof groups)[]) {
    groups[status] = groups[status].map(session => ({ ...session, events: [] }));
  }
  write('board', { ...board, groups });
};
export const readPhoneConversation = (ref: PaneRef) => {
  const chat = read<CachedConversation>('chat');
  return chat?.ref.provider === ref.provider && chat.ref.id === ref.id ? chat : undefined;
};
/** The desktop no longer shares this conversation: its copy here goes too. */
export function forgetPhoneConversation(ref: PaneRef) {
  const creds = loadCreds();
  if (creds && readPhoneConversation(ref)) try { localStorage.removeItem(snapshotKey(creds, 'chat')); } catch { /* Not available: nothing kept either. */ }
}
export function cachePhoneConversation(chat: CachedConversation) {
  // Keep the newest contiguous records, not the entire history. Preserve the
  // paging cursor so a cached window can still load the older records.
  let start = chat.events.length;
  let bytes = 0;
  const encoder = new TextEncoder();
  while (start > 0 && chat.events.length - start < 160) {
    let from = start - 1;
    const offset = chat.events[from].offset;
    while (from > 0 && chat.events[from - 1].offset === offset) from--;
    const size = encoder.encode(JSON.stringify(chat.events.slice(from, start))).length;
    if (bytes + size > MAX_BYTES - 4096) break;
    bytes += size;
    start = from;
  }
  const events = chat.events.slice(start);
  write('chat', { ...chat, events, cursor: start ? events[0]?.offset ?? chat.cursor : chat.cursor });
}
